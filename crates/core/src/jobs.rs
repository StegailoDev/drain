//! The jobs from beginning to end: what `lib.rs` offers, step by step.

use crate::archive::read::{Counted as CountedAt, Local, ReadAt};
use crate::archive::{self, Archive};
use crate::catalog::{Catalog, Part, Run, StoredFile, cache_of, id_of};
use crate::codec::{self, Encoder, Hashed, broken, decode, hash_file};
use crate::engine::{self, Engine, Info};
use crate::error::{Context, Error, Result, bail, err};
use crate::event::{Ctx, Event};
use crate::incremental::{Reader, Writer};
use crate::place::{Listing, Place};
use crate::prune::{self, Plan};
use crate::remote::Upload;
use crate::seal::{self, Keys, Sealer};
use crate::settings::{Compress, Settings};
use crate::source::{Kind, Source};
use crate::sys::{self, TempDir};
use std::fs::{self, File};
use std::io::{self, BufRead, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// What [`backup`](crate::backup) has done.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Backup {
    /// The backup. `stored` and `files` are those at the first place that has it.
    pub run: Run,
    pub places: Vec<Stored>,
    pub elapsed: Duration,
}

impl Backup {
    /// Some of the places do not have the backup.
    pub fn is_partial(&self) -> bool {
        self.places.iter().any(|p| p.error.is_some())
    }
}

/// What has become of a backup at one of its places.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Stored {
    pub place: String,
    /// Why it is not there.
    pub error: Option<Error>,
    /// Bytes that were added.
    pub stored: u64,
    /// Old backups that were removed.
    pub removed: Vec<Run>,
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Restored {
    pub parts: Vec<Part>,
    /// Bytes of the dumps.
    pub bytes: u64,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Verified {
    pub run: Run,
    /// The contents were read too. Otherwise the backup is encrypted, no key was
    /// given, and only the checksums of its files have been compared.
    pub contents: bool,
    pub elapsed: Duration,
}

#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Pruned {
    pub place: String,
    /// The backups that were removed or, in a dry run, would be.
    pub runs: Vec<Run>,
    pub bytes: u64,
}

/// What [`check`](crate::check) has found.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Check {
    /// `postgres`, `mysql` and so on.
    pub engine: String,
    pub source: String,
    pub version: String,
    /// How the connection is protected, if there is one.
    pub tls: Option<String>,
    /// Bytes that the data takes in the database.
    pub size: Option<u64>,
    /// The program that makes the dumps, if one is needed.
    pub tool: Option<String>,
    pub parts: Vec<Part>,
    /// The places, and how many backups each has.
    pub places: Vec<(String, usize)>,
}

fn source_of(settings: &Settings) -> Result<Source> {
    let Some(from) = &settings.from else {
        bail!(Usage, "say which database: from");
    };
    Source::parse(from.expose())?.ok_or_else(|| {
        err!(Usage, "from is no database").with_hint(
            "it is a URL such as postgres://user@host/db, mysql://…, mongodb://…, redis://…, or an SQLite file",
        )
    })
}

/// A place that can be worked with.
struct Open {
    place: Place,
    cache: PathBuf,
    catalog: Catalog,
    _lock: Option<File>,
}

impl Open {
    /// With `lock`, nobody else on this computer may change the place meanwhile.
    fn new(url: &str, lock: bool, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        let place = Place::new(url, settings, ctx)?;
        let cache = cache_of(&place)?;
        let lock = match lock {
            false => None,
            true => {
                let path = cache.join("lock");
                let file = File::options()
                    .create(true)
                    .truncate(false)
                    .write(true)
                    .open(&path)?;
                match file.try_lock() {
                    Ok(()) => Some(file),
                    Err(fs::TryLockError::WouldBlock) => {
                        bail!(Busy, "another drain is working at {url}")
                    }
                    Err(fs::TryLockError::Error(e)) => return Err(e).context(path.display()),
                }
            }
        };
        let catalog = Catalog::load(&place, &cache, ctx)?;
        Ok(Self {
            place,
            cache,
            catalog,
            _lock: lock,
        })
    }
}

/// One of the places of a backup that is being made.
struct Target {
    url: String,
    open: Option<Open>,
    writer: Option<Writer>,
    upload: Option<Box<dyn Upload>>,
    error: Option<Error>,
    /// Paths of what is there already, and useless unless all goes well.
    unfinished: Vec<String>,
    stored: u64,
    removed: Vec<Run>,
    run: Option<Run>,
}

impl Target {
    /// Does a step, unless one has failed before.
    fn step(&mut self, work: impl FnOnce(&mut Self, &mut Open) -> Result<()>) {
        let Some(mut open) = self.open.take() else {
            return;
        };
        match work(self, &mut open) {
            Ok(()) => self.open = Some(open),
            Err(e) => self.fail(e, open),
        }
    }

    fn fail(&mut self, e: Error, open: Open) {
        // Removes what it has stored.
        self.upload = None;
        let mut useless = std::mem::take(&mut self.unfinished);
        if let Some(writer) = self.writer.take() {
            useless.extend(writer.abandon());
        }
        // Also if the job was stopped. What stays is removed some days later.
        let place = open.place.unlimited();
        if !useless.is_empty() && place.remove(&useless).is_ok() {
            let labels: Vec<_> = useless
                .iter()
                .filter_map(|path| prune::owner(path))
                .collect();
            let ours = |path: &str| prune::owner(path).is_some_and(|l| labels.contains(&l));
            let _ = place.clean(Duration::ZERO, false, &ours);
        }
        self.error = Some(e);
    }
}

fn all_failed(targets: &[Target]) -> Option<Error> {
    if targets.iter().any(|t| t.open.is_some()) {
        return None;
    }
    targets.iter().find_map(|t| t.error.clone())
}

/// Passes an incremental dump on to all places.
struct Tee<'a> {
    targets: &'a mut [Target],
    ctx: &'a Ctx,
    size: u64,
}

impl Write for Tee<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        for target in &mut *self.targets {
            target.step(|target, _| match &mut target.writer {
                Some(writer) => writer.write(data),
                None => Ok(()),
            });
        }
        if let Some(e) = all_failed(self.targets) {
            return Err(e.into_io());
        }
        self.size += data.len() as u64;
        self.ctx.advance(data.len()).map_err(Error::into_io)?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Passes a file on to all places while it is made.
struct Uploads<'a>(&'a mut [Target]);

impl Uploads<'_> {
    /// Not if one of the places can only take files that are complete.
    fn begin(targets: &mut [Target], path: &str, expected: u64) -> Result<bool> {
        let mut all = true;
        for target in &mut *targets {
            target.step(|target, open| {
                target.upload = match all {
                    true => open.place.upload(path, expected)?,
                    false => None,
                };
                all &= target.upload.is_some();
                Ok(())
            });
        }
        if let Some(e) = all_failed(targets) {
            return Err(e);
        }
        if !all {
            targets.iter_mut().for_each(|t| t.upload = None);
        }
        Ok(all)
    }
}

impl Write for Uploads<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        for target in &mut *self.0 {
            target.step(|target, _| match &mut target.upload {
                Some(upload) => Ok(upload.write_all(data)?),
                None => Ok(()),
            });
        }
        match all_failed(self.0) {
            Some(e) => Err(e.into_io()),
            None => Ok(data.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Counted<'a, T> {
    inner: T,
    ctx: &'a Ctx,
    size: u64,
}

impl<T: Write> Write for Counted<'_, T> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(data)?;
        self.size += n as u64;
        self.ctx.advance(n).map_err(Error::into_io)?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<T: Read> Read for Counted<'_, T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.size += n as u64;
        self.ctx.advance(n).map_err(Error::into_io)?;
        Ok(n)
    }
}

pub fn backup(settings: &Settings, ctx: &Ctx) -> Result<Backup> {
    settings.agree()?;
    if settings.dry_run {
        bail!(
            Usage,
            "dry-run is for prune; check tells what a backup would do"
        );
    }
    if settings.to.is_empty() {
        bail!(Usage, "say where the backup goes: to");
    }
    let source = source_of(settings)?;
    let engine = engine::open(&source, settings, settings.incremental, ctx)?;
    backup_of(&*engine, &source, settings, ctx)
}

/// Stores what an engine says that a backup consists of.
pub fn backup_of(
    engine: &dyn Engine,
    source: &Source,
    settings: &Settings,
    ctx: &Ctx,
) -> Result<Backup> {
    let sealer = Sealer::from(settings)?;
    let info = engine.info()?;
    let kind = info.kind.unwrap_or(source.kind);
    let mut parts = engine.parts()?;
    if parts.is_empty() {
        bail!(NotFound, "{source} has no databases to back up");
    }
    let name = settings
        .name
        .clone()
        .unwrap_or_else(|| source.default_name());

    let mut targets = Vec::new();
    for url in &settings.to {
        let url = url.expose();
        let (open, error) = match Open::new(url, true, settings, ctx) {
            Ok(open) => (Some(open), None),
            Err(e) => (None, Some(e)),
        };
        targets.push(Target {
            url: url.into(),
            open,
            writer: None,
            upload: None,
            error,
            unfinished: Vec::new(),
            stored: 0,
            removed: Vec::new(),
            run: None,
        });
    }
    let runs = |t: &Target| {
        t.open
            .as_ref()
            .map(|o| o.catalog.runs.clone())
            .unwrap_or_default()
    };
    let last = targets
        .iter()
        .flat_map(runs)
        .filter(|r| r.name == name)
        .max_by_key(|r| r.time());
    if let Some(last) = &last {
        if !Kind::from_name(&last.engine).is_some_and(|k| k.fits(kind)) {
            let e = err!(
                Conflict,
                "the backups {name} there are of {}, not of {}",
                last.engine,
                source.kind
            );
            return Err(e.with_hint("give these another name with --name"));
        }
        if last.source != source.to_string() {
            ctx.warn(format!(
                "the last backup {name} was of {}, this one is of {source}",
                last.source
            ));
        }
    }
    // Two within a second would have the same ID.
    let time = last.map_or(0, |last| last.time() + 1).max(sys::now());
    let mut run = Run {
        name,
        id: id_of(time),
        incremental: settings.incremental,
        engine: kind.to_string(),
        version: info.version,
        source: source.to_string(),
        parts: Vec::new(),
        files: Vec::new(),
        stored: 0,
        encrypted: sealer.is_some(),
        step: settings.step.clone(),
    };
    if let Some(e) = all_failed(&targets) {
        return Err(e);
    }
    let made = match settings.incremental {
        true => dump_pieces(engine, &mut parts, &run, &mut targets, settings, ctx),
        false => dump_files(
            engine,
            &mut parts,
            &run,
            &mut targets,
            settings,
            (sealer, info.size.unwrap_or(0)),
            ctx,
        ),
    };
    if let Err(e) = made.and_then(|()| ctx.check()) {
        // The dump itself has failed: no place gets a backup.
        for target in &mut targets {
            target.step(|_, _| Err(e.clone()));
        }
        return Err(e);
    }
    run.parts = parts;
    for target in &mut targets {
        target.step(|target, open| finish(target, open, &run, settings, ctx));
    }
    if let Some(e) = all_failed(&targets) {
        return Err(e);
    }
    let places = targets.iter_mut().map(|t| Stored {
        place: t.url.clone(),
        error: t.error.take(),
        stored: t.stored,
        removed: std::mem::take(&mut t.removed),
    });
    let places = places.collect();
    let run = targets.iter_mut().find_map(|t| t.run.take()).unwrap_or(run);
    Ok(Backup {
        run,
        places,
        elapsed: ctx.elapsed(),
    })
}

fn dump_pieces(
    engine: &dyn Engine,
    parts: &mut [Part],
    run: &Run,
    targets: &mut [Target],
    settings: &Settings,
    ctx: &Ctx,
) -> Result<()> {
    for target in &mut *targets {
        target.step(|target, open| {
            let (place, catalog) = (&open.place, &open.catalog);
            let label = run.label();
            let writer = Writer::new(
                place,
                catalog,
                &run.name,
                &label,
                settings,
                &open.cache,
                ctx,
            )?;
            target.writer = Some(writer);
            Ok(())
        });
    }
    let writers = |targets: &mut [Target], work: fn(&mut Writer) -> Result<()>| {
        for target in targets {
            target.step(|target, _| target.writer.as_mut().map_or(Ok(()), work));
        }
    };
    for part in parts {
        writers(targets, |writer| {
            writer.begin_part();
            Ok(())
        });
        if let Some(e) = all_failed(targets) {
            return Err(e);
        }
        let mut tee = Tee {
            targets,
            ctx,
            size: 0,
        };
        engine.dump(part, &mut tee)?;
        part.size = tee.size;
        writers(targets, Writer::end_part);
    }
    Ok(())
}

/// `NAME-ID.sql.zst`, or `NAME-ID-DATABASE.sql.zst` if there are several.
fn file_name(run: &Run, parts: &[Part], n: usize, ending: &str) -> String {
    let part = &parts[n];
    let mut name = run.label();
    if parts.len() > 1 {
        let text = part.database.as_deref().unwrap_or(&part.format);
        let safe = |c| {
            if crate::catalog::valid_char(c) {
                c
            } else {
                '_'
            }
        };
        let text: String = text.chars().map(safe).collect();
        name += &format!("-{text}");
        // Different ones may look the same now.
        let same = |p: &&Part| {
            let other = p.database.as_deref().unwrap_or(&p.format);
            other
                .chars()
                .map(safe)
                .collect::<String>()
                .eq_ignore_ascii_case(&text)
        };
        if parts[..n].iter().any(|p| same(&p)) {
            name += &format!("-{}", n + 1);
        }
    }
    format!("{name}.{}{ending}", part.ext)
}

/// How a dump of this format is compressed as a whole. Some do that by themselves.
fn around(format: &str, compress: Compress) -> Compress {
    match format {
        "drain" => Compress::None,
        _ => compress,
    }
}

fn dump_files(
    engine: &dyn Engine,
    parts: &mut [Part],
    run: &Run,
    targets: &mut [Target],
    settings: &Settings,
    (sealer, size): (Option<Sealer>, u64),
    ctx: &Ctx,
) -> Result<()> {
    let stage = TempDir::new(settings.temp_dir.as_deref())?;
    let earlier = targets
        .iter()
        .filter_map(|t| t.open.as_ref())
        .flat_map(|o| &o.catalog.runs);
    let earlier = earlier
        .filter(|r| r.series() == run.series())
        .max_by_key(|r| r.time());
    let earlier = earlier.map_or(0, |r| r.stored);
    let mut files = Vec::new();
    let mut staged = false;
    for n in 0..parts.len() {
        let compress = around(&parts[n].format, settings.compression());
        let sealed = if sealer.is_some() { seal::SUFFIX } else { "" };
        let ending = codec::suffix(compress).to_string() + sealed;
        let path = file_name(run, parts, n, &ending);
        let (threads, long) = (settings.compress_threads, settings.compress_long);
        // An archive goes straight to where it stays, as its index is at its end. But
        // whoever names a directory for temporary files wants to have them.
        if parts[n].format == "drain" && settings.temp_dir.is_none() {
            let expected = size.max(earlier.saturating_mul(2));
            if Uploads::begin(targets, &path, expected)? {
                let written = {
                    let out = Hashed::new(Uploads(targets));
                    let inner = Encoder::new(out, sealer.as_ref(), compress, threads, long)?;
                    let mut out = Counted {
                        inner,
                        ctx,
                        size: 0,
                    };
                    engine.dump(&parts[n], &mut out)?;
                    parts[n].size = out.size;
                    out.inner.finish()?
                };
                for target in &mut *targets {
                    target.step(|target, _| {
                        if let Some(mut upload) = target.upload.take() {
                            upload.finish()?;
                        }
                        target.unfinished.push(path.clone());
                        Ok(())
                    });
                }
                if let Some(e) = all_failed(targets) {
                    return Err(e);
                }
                files.push(StoredFile {
                    path,
                    size: written.size,
                    hash: written.hash.to_hex().to_string(),
                });
                continue;
            }
        }
        if !staged {
            sys::ensure_space(stage.path(), earlier)?;
            staged = true;
        }
        let file = stage.join(&path);
        let inner = Encoder::create(&file, sealer.as_ref(), compress, threads, long)?;
        let mut out = Counted {
            inner,
            ctx,
            size: 0,
        };
        engine.dump(&parts[n], &mut out)?;
        parts[n].size = out.size;
        let written = out.inner.finish()?;
        files.push(StoredFile {
            path,
            size: written.size,
            hash: written.hash.to_hex().to_string(),
        });
    }
    for target in &mut *targets {
        target.step(|target, open| {
            target.unfinished = files.iter().map(|f| f.path.clone()).collect();
            if staged {
                open.place.put_large(stage.path())?;
            }
            target.stored = files.iter().map(|f| f.size).sum();
            target.run = Some(Run {
                files: files.clone(),
                ..run.clone()
            });
            Ok(())
        });
    }
    all_failed(targets).map_or(Ok(()), Err)
}

/// Writes the description, which makes it a backup. Then the old ones can go.
fn finish(
    target: &mut Target,
    open: &mut Open,
    run: &Run,
    settings: &Settings,
    ctx: &Ctx,
) -> Result<()> {
    let mut run = Run {
        files: target.run.take().map(|r| r.files).unwrap_or_default(),
        ..run.clone()
    };
    if let Some(writer) = target.writer.as_mut() {
        (run.files, target.stored) = writer.finish(&open.cache)?;
    }
    run.stored = target.stored;
    let dir = TempDir::new(settings.temp_dir.as_deref())?;
    let path = run.description();
    fs::create_dir(dir.join(crate::catalog::RUNS))?;
    fs::write(dir.join(&path), run.to_json())?;
    target.unfinished.insert(0, path);
    open.place.put(dir.path())?;
    target.unfinished.clear();
    target.writer = None;

    let files = run.files.iter().map(|f| (f.path.clone(), f.size));
    open.catalog.files.extend(files);
    open.catalog.runs.insert(0, run.clone());
    let same = |name: &str, incremental| (name, incremental) == run.series();
    let plan = Plan::new(&open.catalog, &settings.keep, &same, sys::now());
    let remove = || {
        plan.apply(&open.place)?;
        if !settings.keep.everything() {
            prune::clean(&open.place, &same, false)?;
        }
        Ok::<_, Error>(())
    };
    match remove() {
        Ok(()) => {
            tell_removed(&plan, ctx);
            target.removed = plan.runs;
        }
        // The backup is there, which is what matters.
        Err(e) => ctx.warn(format!("old backups could not be removed: {e}")),
    }
    target.run = Some(run);
    Ok(())
}

fn tell_removed(plan: &Plan, ctx: &Ctx) {
    for run in &plan.runs {
        ctx.events.emit(Event::Removed(&run.label()));
    }
}

/// Only those with the name in the settings, if there is one.
pub fn list(settings: &Settings, ctx: &Ctx) -> Result<Vec<Run>> {
    let (url, wanted) = one_place(settings)?;
    let open = Open::new(&url, false, settings, ctx)?;
    if let Some(wanted) = wanted {
        return Ok(vec![open.catalog.find(Some(&wanted), &url)?.clone()]);
    }
    let mut runs = open.catalog.runs;
    if let Some(name) = &settings.name {
        runs.retain(|r| r.name == *name);
    }
    Ok(runs)
}

fn one_place(settings: &Settings) -> Result<(String, Option<String>)> {
    match &settings.to[..] {
        [place] => Ok(split_wanted(place.expose())),
        [] => bail!(Usage, "say where the backups are: to"),
        _ => bail!(Usage, "only one place at a time"),
    }
}

/// `s3://bucket/shop#20261231T030000Z`
fn split_wanted(place: &str) -> (String, Option<String>) {
    match place.rsplit_once('#') {
        Some((url, wanted)) if !Path::new(place).exists() => (
            url.into(),
            Some(wanted.into()).filter(|w: &String| !w.is_empty()),
        ),
        _ => (place.into(), None),
    }
}

pub fn prune(settings: &Settings, ctx: &Ctx) -> Result<Vec<Pruned>> {
    if settings.keep.everything() {
        let e = err!(Usage, "say what stays, so that the rest can go");
        return Err(e.with_hint("keep, daily, weekly, monthly, yearly or keep-for"));
    }
    if settings.to.is_empty() {
        bail!(Usage, "say where the backups are: to");
    }
    let mut pruned = Vec::new();
    for place in &settings.to {
        let place = place.expose();
        let open = Open::new(place, true, settings, ctx)?;
        let wanted = |name: &str, _| settings.name.as_ref().is_none_or(|n| n == name);
        let plan = Plan::new(&open.catalog, &settings.keep, &wanted, sys::now());
        if !settings.dry_run {
            plan.apply(&open.place)?;
        }
        let left = prune::clean(&open.place, &wanted, settings.dry_run)?;
        tell_removed(&plan, ctx);
        pruned.push(Pruned {
            place: place.into(),
            bytes: plan.bytes + left,
            runs: plan.runs,
        });
    }
    Ok(pruned)
}

/// Fetches a file of a full backup, and compares its checksum.
fn fetch(place: &Place, all: &Listing, file: &StoredFile, temp: &TempDir) -> Result<PathBuf> {
    sys::ensure_space(temp.path(), file.size)?;
    place.get(&[&file.path], all, temp.path())?;
    let path = temp.join(&file.path);
    if hash_file(&path)?.hash.to_hex().as_str() != file.hash {
        bail!(Corrupt, "{}/{} is damaged", place.url(), file.path);
    }
    Ok(path)
}

/// Calls `work` for every chosen dump of a backup, with its contents.
fn read_parts(
    run: &Run,
    chosen: &[usize],
    open: &Open,
    settings: &Settings,
    mut work: impl FnMut(&Part, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let (place, files) = (&open.place, &open.catalog.files);
    if run.incremental {
        let mut reader = Reader::new(run, place, files, settings)?;
        for n in chosen {
            work(&run.parts[*n], &mut reader.part(*n))?;
        }
        return Ok(());
    }
    let keys = Keys::from(settings)?;
    for n in chosen {
        let temp = TempDir::new(settings.temp_dir.as_deref())?;
        let path = fetch(place, files, &run.files[*n], &temp)?;
        let mut input = decode(File::open(path)?, &keys)?;
        work(&run.parts[*n], &mut input)?;
    }
    Ok(())
}

/// An archive of the format `drain`, of which only parts are read.
pub struct Opened {
    pub archive: Archive,
    /// How many bytes of the file were read.
    read: Arc<AtomicU64>,
    /// Where it is, if it had to be fetched.
    _temp: Option<TempDir>,
}

impl Opened {
    fn new(source: Arc<dyn ReadAt>, keys: &Keys, temp: Option<TempDir>) -> Result<Self> {
        let read = Arc::new(AtomicU64::new(0));
        let counted = CountedAt {
            inner: source,
            bytes: read.clone(),
        };
        Ok(Self {
            archive: Archive::open(Arc::new(counted), keys)?,
            read,
            _temp: temp,
        })
    }

    /// The dump `n` of a backup, without fetching it if that is possible.
    fn of(run: &Run, n: usize, open: &Open, settings: &Settings) -> Result<Self> {
        let (place, file) = (&open.place, &run.files[n]);
        let all = &open.catalog.files;
        let keys = Keys::from(settings)?;
        let (source, temp) = match place.read_at(&file.path, all)? {
            Some(source) => (source, None),
            None => {
                let temp = TempDir::new(settings.temp_dir.as_deref())?;
                let path = fetch(place, all, file, &temp)?;
                (Arc::new(Local::new(File::open(path)?)?) as _, Some(temp))
            }
        };
        let of = format!("{}/{}", place.url(), file.path);
        if source.size() != file.size {
            bail!(
                Corrupt,
                "{of} has {} bytes instead of {}",
                source.size(),
                file.size
            );
        }
        Self::new(source, &keys, temp).map_err(|e| e.context(of))
    }
}

fn is_archive(run: &Run, n: usize) -> bool {
    !run.incremental && run.parts[n].format == "drain"
}

/// The archives of a place, for work that needs more than one of them.
pub struct Shelf(Open);

impl Shelf {
    /// `#ID` at the end of the URL is of no importance here.
    pub fn new(url: &str, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        let (url, _) = split_wanted(url);
        Open::new(&url, false, settings, ctx).map(Self)
    }

    /// Those of a database that were made for something that begins with this, the newest
    /// first: their names, and what comes then.
    pub fn of_step(&self, source: &str, begin: &str) -> Vec<(String, String)> {
        let runs = self.0.catalog.runs.iter().filter(|r| r.source == source);
        let rest = |r: &Run| Some(r.step.as_deref()?.strip_prefix(begin)?.to_string());
        runs.filter_map(|r| Some((r.label(), rest(r)?))).collect()
    }

    pub fn open(&self, label: &str, settings: &Settings) -> Result<Opened> {
        let url = self.0.place.url();
        let run = self.0.catalog.find(Some(label), url)?;
        match (0..run.parts.len()).find(|n| is_archive(run, *n)) {
            Some(n) => Opened::of(run, n, &self.0, settings),
            None => bail!(
                Conflict,
                "{label} at {url} is no archive of the format drain"
            ),
        }
    }
}

/// Reads what is left, and compares the size of all of it.
fn read_to_end(input: &mut Counted<&mut dyn Read>, part: &Part) -> Result<()> {
    io::copy(input, &mut io::sink()).map_err(broken)?;
    if input.size != part.size {
        bail!(
            Corrupt,
            "a dump has {} bytes instead of {}",
            input.size,
            part.size
        );
    }
    Ok(())
}

pub fn verify(settings: &Settings, ctx: &Ctx) -> Result<Verified> {
    let (url, wanted) = one_place(settings)?;
    let open = Open::new(&url, false, settings, ctx)?;
    let run = open
        .catalog
        .find(wanted.as_deref().or(settings.name.as_deref()), &url)?;
    let contents = !run.encrypted || !Keys::from(settings)?.is_empty();
    if contents {
        let (archives, all): (Vec<usize>, Vec<usize>) =
            (0..run.parts.len()).partition(|n| is_archive(run, *n));
        for n in archives {
            let temp = TempDir::new(settings.temp_dir.as_deref())?;
            let (place, file) = (&open.place, &run.files[n]);
            let path = fetch(place, &open.catalog.files, file, &temp)?;
            let local = Arc::new(Local::new(File::open(path)?)?);
            let opened = Opened::new(local, &Keys::from(settings)?, None);
            let checked = opened.and_then(|o| {
                let threads = settings.compress_threads;
                o.archive.check_all(threads, |n| ctx.advance(n))
            });
            checked.map_err(|e| e.context(format!("{}/{}", place.url(), file.path)))?;
        }
        read_parts(run, &all, &open, settings, |part, input| {
            let mut input = Counted {
                inner: input,
                ctx,
                size: 0,
            };
            read_to_end(&mut input, part)
        })?;
    } else {
        for file in &run.files {
            let temp = TempDir::new(settings.temp_dir.as_deref())?;
            fetch(&open.place, &open.catalog.files, file, &temp)?;
            ctx.advance(file.size as usize)?;
        }
    }
    Ok(Verified {
        run: run.clone(),
        contents,
        elapsed: ctx.elapsed(),
    })
}

/// Where restored dumps go.
enum Destination {
    Database(Box<dyn Engine>, Source),
    /// A file, or a directory for several.
    Files(PathBuf),
}

impl Destination {
    fn new(settings: &Settings, engine: Option<&str>, ctx: &Ctx) -> Result<Self> {
        let to = match &settings.to[..] {
            [to] => to.expose(),
            _ => bail!(
                Usage,
                "say where to restore to: one database, file or directory"
            ),
        };
        let Some(source) = Source::parse(to)? else {
            if to.contains("://") {
                bail!(
                    Usage,
                    "restore writes into a database, a file or a directory of this computer"
                );
            }
            return Ok(Self::Files(to.into()));
        };
        if let Some(kind) = engine.and_then(Kind::from_name)
            && !kind.fits(source.kind)
        {
            bail!(
                Incompatible,
                "a backup of {kind} does not fit into {}",
                source.kind
            );
        }
        // The format is that of the backup.
        let settings = Settings {
            format: None,
            ..settings.clone()
        };
        let engine = engine::open(&source, &settings, false, ctx)?;
        Ok(Self::Database(engine, source))
    }

    /// Nothing is written over unless `replace` says so.
    fn check(&self, parts: &[(&Part, Option<Opened>)], settings: &Settings) -> Result<()> {
        let s = settings;
        for (part, opened) in parts {
            // Some of it can only be taken out of an archive that says where it is.
            let refused = match (self, opened) {
                (Self::Database(..), None) => [
                    (!s.columns.is_empty(), "column"),
                    (!s.exclude_tables.is_empty(), "exclude-table"),
                ],
                (Self::Files(_), _) if part.format == "drain" => [
                    (!s.columns.is_empty(), "column"),
                    (
                        !s.tables.is_empty() || !s.exclude_tables.is_empty(),
                        "table",
                    ),
                ],
                _ => [(false, ""); 2],
            };
            if let Some((_, name)) = refused.iter().find(|(given, _)| *given) {
                let e = err!(
                    Usage,
                    "{name} does not work with a dump of the format {} here",
                    part.format
                );
                return Err(match self {
                    Self::Files(_) => e.with_hint("drain export writes some tables as SQL"),
                    _ => e.with_hint("it needs a backup that was made with --format drain"),
                });
            }
        }
        if s.replace {
            return Ok(());
        }
        for (part, opened) in parts {
            let occupied = match self {
                Self::Database(engine, _) => match opened {
                    Some(opened) => engine.occupied_by(part, &opened.archive)?,
                    None => engine.occupied(part)?,
                },
                Self::Files(path) => {
                    let path = file_for(path, part, parts.len());
                    path.is_file().then(|| format!("{} exists", path.display()))
                }
            };
            if let Some(why) = occupied {
                let e = err!(Conflict, "{why}");
                return Err(e.with_hint("--replace restores over it"));
            }
        }
        Ok(())
    }

    fn write(&self, part: &Part, count: usize, input: &mut dyn Read) -> Result<()> {
        match self {
            Self::Database(engine, _) => engine.restore(part, input),
            Self::Files(path) => {
                let path = file_for(path, part, count);
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir)?;
                }
                let mut file = sys::private_file(&path)?;
                let written = io::copy(input, &mut file).map_err(broken);
                if let Err(e) = written.and_then(|_| Ok(file.sync_all()?)) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(e);
                }
                Ok(())
            }
        }
    }
}

fn file_for(path: &Path, part: &Part, count: usize) -> PathBuf {
    let ends_open = path.as_os_str().to_string_lossy().ends_with(['/', '\\']);
    if count == 1 && !path.is_dir() && !ends_open {
        return path.into();
    }
    let safe = |c| {
        if crate::catalog::valid_char(c) {
            c
        } else {
            '_'
        }
    };
    let name = part
        .database
        .as_deref()
        .unwrap_or(match part.format.as_str() {
            "globals" => "globals",
            _ => "backup",
        });
    let name: String = name.chars().map(safe).collect();
    path.join(format!("{name}.{}", part.ext))
}

pub fn restore(settings: &Settings, ctx: &Ctx) -> Result<Restored> {
    let Some(from) = &settings.from else {
        bail!(Usage, "say where the backup is: from");
    };
    let from = from.expose();
    if Path::new(from).is_file() {
        return restore_file(Path::new(from), settings, ctx);
    }
    let (url, wanted) = split_wanted(from);
    let open = Open::new(&url, false, settings, ctx)?;
    let run = open
        .catalog
        .find(wanted.as_deref().or(settings.name.as_deref()), &url)?;
    ctx.info(format!(
        "restoring {} of {} {}",
        run.label(),
        run.engine,
        run.version
    ));
    let chosen = |p: &Part| match &p.database {
        Some(db) => settings.databases.is_empty() || settings.databases.contains(db),
        None => settings.databases.is_empty(),
    };
    let chosen: Vec<usize> = (0..run.parts.len())
        .filter(|n| chosen(&run.parts[*n]))
        .collect();
    let parts: Vec<&Part> = chosen.iter().map(|n| &run.parts[*n]).collect();
    if parts.is_empty() {
        let all: Vec<_> = run
            .parts
            .iter()
            .filter_map(|p| p.database.as_deref())
            .collect();
        bail!(
            NotFound,
            "{} has the databases {}",
            run.label(),
            all.join(", ")
        );
    }
    // It has chosen the dumps already.
    let settings = &Settings {
        databases: Vec::new(),
        ..settings.clone()
    };
    let to = Destination::new(settings, Some(&run.engine), ctx)?;
    let databases = parts.iter().filter(|p| p.database.is_some()).count();
    if let Destination::Database(_, source) = &to
        && let Some(db) = &source.database
        && databases > 1
    {
        let e = err!(
            Usage,
            "the backup has {databases} databases, which cannot all go into {db}"
        );
        return Err(e.with_hint("choose one with --database, or give the URL without a database"));
    }
    let into_files = matches!(to, Destination::Files(_));
    let mut opened = Vec::new();
    for (part, n) in parts.iter().zip(&chosen) {
        let archive = match !into_files && is_archive(run, *n) {
            true => Some(Opened::of(run, *n, &open, settings)?),
            false => None,
        };
        opened.push((*part, archive));
    }
    to.check(&opened, settings)?;
    let mut bytes = 0;
    let mut others = Vec::new();
    for ((part, archive), n) in opened.iter().zip(&chosen) {
        match (archive, &to) {
            (Some(o), Destination::Database(engine, _)) => {
                engine.load(part, &o.archive)?;
                bytes += o.read.load(Relaxed);
            }
            _ => others.push(*n),
        }
    }
    read_parts(run, &others, &open, settings, |part, input| {
        let mut input = Counted {
            inner: input,
            ctx,
            size: 0,
        };
        to.write(part, chosen.len(), &mut input)?;
        // Some tools do not read the last bytes, and these are checked too.
        read_to_end(&mut input, part)?;
        bytes += input.size;
        Ok(())
    })?;
    Ok(Restored {
        parts: parts.into_iter().cloned().collect(),
        bytes,
        elapsed: ctx.elapsed(),
    })
}

/// Restores a dump that need not have been made by drain.
fn restore_file(path: &Path, settings: &Settings, ctx: &Ctx) -> Result<Restored> {
    let file = File::open(path).context(path.display())?;
    let keys = Keys::from(settings)?;
    let mut input = decode(file, &keys)?;
    let start = input.fill_buf().map_err(broken)?;
    if archive::is_archive(start) {
        drop(input);
        return restore_archive(path, &keys, settings, ctx);
    }
    let (engine, format, ext) = match sniff(start) {
        Some(found) => found,
        None => (None, "sql", "sql"),
    };
    let to = Destination::new(settings, engine, ctx)?;
    let mut part = Part::new(None, format, ext);
    to.check(&[(&part, None)], settings)?;
    let mut input = Counted {
        inner: input,
        ctx,
        size: 0,
    };
    to.write(&part, 1, &mut input)?;
    io::copy(&mut input, &mut io::sink()).map_err(broken)?;
    part.size = input.size;
    Ok(Restored {
        bytes: input.size,
        parts: vec![part],
        elapsed: ctx.elapsed(),
    })
}

/// Opens an archive in a local file.
fn open_archive(path: &Path, keys: &Keys, settings: &Settings) -> Result<Opened> {
    let file = File::open(path).context(path.display())?;
    let mut start = [0; 4];
    let outer = (&file).read_exact(&mut start).is_ok()
        && (start == *b"\x28\xb5\x2f\xfd" || start[..2] == [0x1f, 0x8b]);
    let opened = match outer {
        false => Opened::new(Arc::new(Local::new(file)?), keys, None),
        // Somebody has compressed it once more.
        true => {
            let temp = TempDir::new(settings.temp_dir.as_deref())?;
            let inside = temp.join("archive");
            let mut input = decode(File::open(path)?, keys)?;
            io::copy(&mut input, &mut sys::private_file(&inside)?).map_err(broken)?;
            let local = Local::new(File::open(inside)?)?;
            Opened::new(Arc::new(local), keys, Some(temp))
        }
    };
    opened.map_err(|e| e.context(path.display()))
}

/// The schema in an archive, and what that does not have. `None` if the file is something
/// else.
pub fn schema_of_archive(
    path: &Path,
    settings: &Settings,
) -> Result<Option<(String, Vec<String>)>> {
    let keys = Keys::from(settings)?;
    let mut input = decode(File::open(path).context(path.display())?, &keys)?;
    if !archive::is_archive(input.fill_buf().map_err(broken)?) {
        return Ok(None);
    }
    let opened = open_archive(path, &keys, settings)?;
    let schema = opened.archive.schema().context(path.display())?;
    Ok(Some((schema, opened.archive.index().missing.clone())))
}

fn restore_archive(path: &Path, keys: &Keys, settings: &Settings, ctx: &Ctx) -> Result<Restored> {
    let to = Destination::new(settings, Some("postgres"), ctx)?;
    let Destination::Database(engine, _) = &to else {
        let e = err!(Usage, "{} is an archive in a file already", path.display());
        return Err(e.with_hint("drain export writes it as SQL"));
    };
    let mut part = Part::new(None, "drain", "drain");
    let opened = open_archive(path, keys, settings)?;
    let read = opened.read.clone();
    let parts = [(&part, Some(opened))];
    to.check(&parts, settings)?;
    if let (_, Some(opened)) = &parts[0] {
        engine.load(&part, &opened.archive)?;
    }
    part.size = fs::metadata(path)?.len();
    Ok(Restored {
        bytes: read.load(Relaxed),
        parts: vec![part],
        elapsed: ctx.elapsed(),
    })
}

/// Engine, format and ending of a dump, by how it begins.
fn sniff(start: &[u8]) -> Option<(Option<&'static str>, &'static str, &'static str)> {
    if start.starts_with(b"PGDMP") {
        return Some((Some("postgres"), "custom", "dump"));
    }
    if start.starts_with(b"SQLite format 3\0") {
        return Some((Some("sqlite"), "db", "db"));
    }
    if start.starts_with(b"REDIS") || start.starts_with(b"VALKEY") {
        return Some((Some("redis"), "rdb", "rdb"));
    }
    if start.starts_with(b"*4\r\n$7\r\nRESTORE") || start.starts_with(b"*2\r\n$6\r\nSELECT") {
        return Some((Some("redis"), "resp", "resp"));
    }
    if start.starts_with(&[0x6d, 0xe2, 0x99, 0x81]) {
        return Some((Some("mongodb"), "archive", "archive"));
    }
    // Both kinds have a table of contents, but only that of pg_dump is called so.
    if start.get(257..262) == Some(b"ustar") {
        return Some(match start.starts_with(b"toc.dat") {
            true => (Some("postgres"), "tar", "tar"),
            false => (None, "directory", "tar"),
        });
    }
    None
}

/// Writes a single dump to `out`, compressed and encrypted as asked for.
pub fn dump(settings: &Settings, out: &mut dyn Write, ctx: &Ctx) -> Result<u64> {
    settings.agree()?;
    let source = source_of(settings)?;
    let engine = engine::open(&source, settings, false, ctx)?;
    let parts = engine.parts()?;
    let [part] = &parts[..] else {
        let e = err!(
            Usage,
            "{source} has {} dumps, and only one fits into a file",
            parts.len()
        );
        return Err(e.with_hint("name the database in the URL"));
    };
    let sealer = Sealer::from(settings)?;
    let compress = around(&part.format, settings.compress.unwrap_or(Compress::None));
    let (threads, long) = (settings.compress_threads, settings.compress_long);
    let inner = Encoder::new(out, sealer.as_ref(), compress, threads, long)?;
    let mut counted = Counted {
        inner,
        ctx,
        size: 0,
    };
    engine.dump(part, &mut counted)?;
    counted.inner.into_inner()?.flush()?;
    Ok(counted.size)
}

/// Like [`dump`], but the ending of the file tells format and compression, unless the
/// settings do.
pub fn dump_file(settings: &Settings, path: &Path, ctx: &Ctx) -> Result<u64> {
    let mut settings = settings.clone();
    let (name, by_name) = by_name(path);
    if settings.format.is_none() {
        for format in ["sql", "drain"] {
            if name.ends_with(&format!(".{format}")) {
                settings.format = Some(format.into());
            }
        }
    }
    if settings.format.as_deref() == Some("drain") {
        if by_name != Compress::None {
            let e = err!(
                Usage,
                "an archive of the format drain is compressed by itself"
            );
            return Err(e.with_hint("end the name of the file with .drain"));
        }
    } else {
        settings.compress.get_or_insert(by_name);
    }
    write_file(path, settings.replace, |file| dump(&settings, file, ctx))
}

/// How a file with this name is compressed, and the name without that.
fn by_name(path: &Path) -> (String, Compress) {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(seal::SUFFIX).unwrap_or(&name);
    let (name, compress) = match name.rsplit_once('.') {
        Some((name, "zst")) => (name, Compress::Zstd(3)),
        Some((name, "gz")) => (name, Compress::Gzip(6)),
        _ => (name, Compress::None),
    };
    (name.into(), compress)
}

fn write_file<T>(
    path: &Path,
    replace: bool,
    work: impl FnOnce(&mut File) -> Result<T>,
) -> Result<T> {
    if path.exists() && !replace {
        let e = err!(Conflict, "{} exists", path.display());
        return Err(e.with_hint("--replace writes over it"));
    }
    // Next to it first, so that there is never half a dump with that name.
    let (name, _) = by_name(path);
    let partial = path.with_file_name(format!(".{name}.{}.partial", std::process::id()));
    let result = sys::private_file(&partial).and_then(|mut file| {
        let result = work(&mut file)?;
        file.sync_all()?;
        Ok(result)
    });
    match result.and_then(|result| Ok(fs::rename(&partial, path).map(|()| result)?)) {
        Ok(result) => Ok(result),
        Err(e) => {
            let _ = fs::remove_file(&partial);
            Err(e)
        }
    }
}

/// What [`export`](crate::export) has done.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Exported {
    /// The file. `None` if it went elsewhere.
    pub file: Option<PathBuf>,
    pub tables: usize,
    pub rows: u64,
    /// Bytes of the SQL.
    pub bytes: u64,
    /// Bytes of the archive that were read for it.
    pub read: u64,
    pub elapsed: Duration,
}

/// The archive `from`: a file, or a backup at a place.
fn archive_of(settings: &Settings, ctx: &Ctx) -> Result<Opened> {
    let Some(from) = &settings.from else {
        bail!(Usage, "say which archive: from");
    };
    let from = from.expose();
    let none = || {
        let e = err!(Usage, "{from} is no archive of the format drain");
        e.with_hint("drain backup … --format drain makes one")
    };
    let path = Path::new(from);
    if path.is_file() {
        let keys = Keys::from(settings)?;
        let mut input = decode(File::open(path).context(from)?, &keys).context(from)?;
        if !archive::is_archive(input.fill_buf().map_err(broken)?) {
            return Err(none());
        }
        return open_archive(path, &keys, settings);
    }
    if Source::parse(from)?.is_some() {
        return Err(none());
    }
    let (url, wanted) = split_wanted(from);
    let open = Open::new(&url, false, settings, ctx)?;
    let wanted = wanted.as_deref().or(settings.name.as_deref());
    let run = open.catalog.find(wanted, &url)?;
    let fits = |n: &usize| {
        let of = run.parts[*n].database.as_ref();
        let all = settings.databases.is_empty();
        is_archive(run, *n) && (all || of.is_some_and(|db| settings.databases.contains(db)))
    };
    let parts: Vec<usize> = (0..run.parts.len()).filter(fits).collect();
    match parts[..] {
        [n] => Opened::of(run, n, &open, settings),
        [] => Err(none()),
        _ => {
            let names = parts
                .iter()
                .filter_map(|n| run.parts[*n].database.as_deref());
            let names: Vec<&str> = names.collect();
            let e = err!(
                Usage,
                "{} has the databases {}",
                run.label(),
                names.join(", ")
            );
            Err(e.with_hint("choose one with --database"))
        }
    }
}

/// Writes an archive as SQL to `out`.
pub fn export(settings: &Settings, out: &mut dyn Write, ctx: &Ctx) -> Result<Exported> {
    if settings.schema_only && settings.data_only {
        bail!(Usage, "schema-only and data-only together are nothing");
    }
    let opened = archive_of(settings, ctx)?;
    let quiet = Ctx::new(Default::default(), Default::default(), None);
    let mut out = Counted {
        inner: BufWriter::with_capacity(256 << 10, out),
        // The rows are counted already.
        ctx: &quiet,
        size: 0,
    };
    let written = archive::export::write(&opened.archive, settings, &mut out, ctx)?;
    out.flush()?;
    Ok(Exported {
        file: None,
        tables: written.tables,
        rows: written.rows,
        bytes: out.size,
        read: opened.read.load(Relaxed),
        elapsed: ctx.elapsed(),
    })
}

pub fn export_file(settings: &Settings, path: &Path, ctx: &Ctx) -> Result<Exported> {
    let (_, by_name) = by_name(path);
    let compress = settings.compress.unwrap_or(by_name);
    let sealer = Sealer::from(settings)?;
    // A password may only be for the archive.
    let sealer = sealer.filter(|_| path.to_string_lossy().ends_with(seal::SUFFIX));
    let (threads, long) = (settings.compress_threads, settings.compress_long);
    let exported = write_file(path, settings.replace, |file| {
        let mut out = Encoder::new(file, sealer.as_ref(), compress, threads, long)?;
        let exported = export(settings, &mut out, ctx)?;
        out.into_inner()?.flush()?;
        Ok(exported)
    })?;
    Ok(Exported {
        file: Some(path.into()),
        ..exported
    })
}

pub fn check(settings: &Settings, ctx: &Ctx) -> Result<Check> {
    settings.agree()?;
    Sealer::from(settings)?;
    let source = source_of(settings)?;
    let engine = engine::open(&source, settings, settings.incremental, ctx)?;
    let Info {
        kind,
        version,
        tls,
        size,
        tool,
    } = engine.info()?;
    let mut places = Vec::new();
    for url in &settings.to {
        let open = Open::new(url.expose(), false, settings, ctx)?;
        places.push((url.expose().to_string(), open.catalog.runs.len()));
    }
    Ok(Check {
        engine: kind.unwrap_or(source.kind).to_string(),
        source: source.to_string(),
        version,
        tls,
        size,
        tool,
        parts: engine.parts()?,
        places,
    })
}
