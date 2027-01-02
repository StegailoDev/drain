//! The place where backups are kept: a directory, another computer or S3. All of it
//! goes through dsync, and nothing there is ever changed, only added and removed.

use crate::archive::read::{Local, ReadAt};
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::remote::s3::{self, S3};
use crate::remote::{Limit, LocalUpload, Upload, ssh};
use crate::settings::Settings;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

/// Paths below the place, and sizes.
pub type Listing = HashMap<String, u64>;

/// How long dsync may take to clean up after itself.
const STOPPING: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Place {
    url: String,
    cfg: dsync::Config,
    keys: s3::Keys,
    limit: Arc<Limit>,
    ctx: Ctx,
}

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(32)
            .thread_name("drain-net")
            .enable_all()
            .build()
    });
    runtime
        .as_ref()
        .map_err(|e| err!(Other, "cannot start threads: {e}"))
}

/// Does something with dsync. If the job has to stop, `cancel` stops that as well, and
/// this waits until nothing of it goes on.
pub fn block_on<T>(
    ctx: &Ctx,
    cancel: &dsync::Cancel,
    work: impl Future<Output = dsync::Result<T>>,
) -> Result<T> {
    ctx.check()?;
    let stopped = async {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if let Err(e) = ctx.check() {
                return e;
            }
        }
    };
    runtime()?.block_on(async {
        let mut work = std::pin::pin!(work);
        tokio::select! {
            result = &mut work => Ok(result?),
            e = stopped => {
                cancel.cancel();
                let _ = tokio::time::timeout(STOPPING, work).await;
                Err(e)
            }
        }
    })
}

impl Place {
    pub fn new(url: &str, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        use dsync::Location::{Local, Web};
        let url = match url.trim_end_matches(['/', '\\']) {
            "" => bail!(Usage, "{url:?} is no place for backups"),
            url => url.to_string(),
        };
        match dsync::Location::parse(&url)? {
            Web(_) => bail!(Usage, "backups cannot be stored on a web server: {url}"),
            Local(path) if Path::new(&path).is_file() => {
                bail!(Usage, "{path} is a file, not a directory with backups")
            }
            _ => {}
        }
        let mut cfg = settings.place.clone();
        // A backup that is reported as done has to survive a power failure.
        cfg.options.fsync = true;
        cfg.options.dry_run = false;
        // It is compressed already.
        cfg.options.compress_level = 0;
        // Every file has a new name, so nobody would go on with what is left of one.
        cfg.options.resume = false;
        cfg.cancel = dsync::Cancel::new();
        Ok(Self {
            url,
            limit: Arc::new(Limit::new(cfg.options.bwlimit)),
            cfg,
            keys: settings.s3_keys.clone(),
            ctx: ctx.clone(),
        })
    }

    /// For cleaning up after a job that was stopped.
    pub fn unlimited(&self) -> Self {
        let mut place = self.clone();
        place.ctx = Ctx::new(Default::default(), Default::default(), None);
        place.cfg.cancel = dsync::Cancel::new();
        place
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    /// Names the place in the cache.
    pub fn id(&self) -> String {
        let url = match dsync::Location::parse(&self.url) {
            Ok(dsync::Location::Local(path)) => {
                std::path::absolute(&path).map_or(path, |path| path.to_string_lossy().into_owned())
            }
            _ => self.url.clone(),
        };
        let endpoint = self.cfg.s3_endpoint.as_deref().unwrap_or_default();
        let hash = blake3::hash(format!("{url}\0{endpoint}").as_bytes());
        hash.to_hex()[..16].to_string()
    }

    fn run<T>(&self, work: impl Future<Output = dsync::Result<T>>) -> Result<T> {
        block_on(&self.ctx, &self.cfg.cancel, work)
    }

    /// All files there. A place that does not exist yet has none; but a bucket is not
    /// made by storing something in it.
    pub fn list(&self) -> Result<Listing> {
        match self.run(dsync::list_async(&self.url, &self.cfg)) {
            Ok(entries) => Ok(entries.into_iter().map(|e| (e.path, e.size)).collect()),
            Err(e) if e.kind() == crate::ErrorKind::NotFound && !self.url.starts_with("s3://") => {
                Ok(Listing::new())
            }
            Err(e) => Err(e.context(&self.url)),
        }
    }

    /// Runs dsync, and makes errors about single files errors of the whole.
    fn sync(&self, src: &str, dst: &str, mut cfg: dsync::Config) -> Result<()> {
        let warnings = Arc::new(Mutex::new(Vec::new()));
        cfg.events = dsync::Events::new({
            let warnings = warnings.clone();
            move |event| {
                if let dsync::Event::Warning(text) = event
                    && let Ok(mut all) = warnings.lock()
                {
                    all.push(text.to_string());
                }
            }
        });
        let report = self
            .run(dsync::sync_async(src, dst, &cfg))
            .context(&self.url)?;
        self.check(&report)?;
        if let Ok(all) = warnings.lock()
            && !all.is_empty()
        {
            self.ctx.info(format!("{}: {}", self.url, all.join("; ")));
        }
        Ok(())
    }

    /// Fails with the first reason if there are errors about single files.
    fn check(&self, report: &dsync::Report) -> Result<()> {
        let n = report.errors();
        if n == 0 {
            return Ok(());
        }
        let Some(first) = report.failed.first() else {
            bail!(Other, "{}: {n} files failed", self.url);
        };
        let more = match n {
            1 => String::new(),
            _ => format!(", and {} more", n - 1),
        };
        let (path, why) = (&first.path, &first.message);
        let e = err!(Other, "{}/{path}: {why}{more}", self.url);
        Err(e.of(first.kind.into()))
    }

    /// Stores what is in the local directory `dir`.
    pub fn put(&self, dir: &Path) -> Result<()> {
        self.ctx.check()?;
        if let dsync::Location::Local(path) = dsync::Location::parse(&self.url)? {
            std::fs::create_dir_all(&path).context(&path)?;
        }
        let src = format!("{}/", dir.to_string_lossy());
        self.sync(&src, &format!("{}/", self.url), self.cfg.clone())
    }

    /// The same for large files: if the connection breaks, dsync goes on with what has
    /// arrived. If that fails for good, [`clean`](Self::clean) has to remove it.
    pub fn put_large(&self, dir: &Path) -> Result<()> {
        let mut place = self.clone();
        place.cfg.options.resume = true;
        place.put(dir)
    }

    /// Fetches files, given with their sizes, into the local directory `dir`, where
    /// they have the same paths. `all` is what [`list`](Self::list) has found.
    pub fn get(&self, paths: &[&str], all: &Listing, dir: &Path) -> Result<()> {
        if let Some(path) = paths.iter().find(|path| !all.contains_key(**path)) {
            bail!(Corrupt, "{}/{path} is missing", self.url);
        }
        std::fs::create_dir_all(dir).context(dir.display())?;
        let mut cfg = self.cfg.clone();
        cfg.options.files = Some(paths.iter().map(|path| path.to_string()).collect());
        let to = format!("{}/", dir.to_string_lossy());
        self.sync(&format!("{}/", self.url), &to, cfg)?;
        for path in paths {
            let size = std::fs::metadata(dir.join(path)).map(|m| m.len()).ok();
            if size != all.get(*path).copied() {
                bail!(Corrupt, "{}/{path} could not be fetched", self.url);
            }
        }
        Ok(())
    }

    fn s3(&self, bucket: &str) -> Result<Arc<S3>> {
        Ok(Arc::new(S3::new(
            bucket,
            &self.cfg,
            &self.keys,
            self.limit.clone(),
        )?))
    }

    fn host(&self, target: String) -> ssh::Host {
        ssh::Host {
            command: self.cfg.ssh.clone(),
            target,
            retries: self.cfg.retries,
            limit: self.limit.clone(),
        }
    }

    /// `None` if it does not work like this, and the job has not been stopped: dsync may
    /// know better, or has a better error.
    fn or_dsync<T>(&self, what: &str, result: Result<T>) -> Result<Option<T>> {
        match result {
            Ok(result) => Ok(Some(result)),
            Err(e) => {
                self.ctx.check()?;
                self.ctx.info(format!("{}: {what}, as {e}", self.url));
                Ok(None)
            }
        }
    }

    /// Stores a file while it is made, if that is possible. `expected` is about how large
    /// it will be.
    pub fn upload(&self, path: &str, expected: u64) -> Result<Option<Box<dyn Upload>>> {
        use dsync::Location::{Local, S3, Ssh};
        let ctx = &self.ctx;
        let upload = match dsync::Location::parse(&self.url)? {
            Local(dir) => return Ok(Some(Box::new(LocalUpload::new(&dir, path)?))),
            S3(place) => self.s3(&place.bucket).and_then(|s3| {
                let key = key_of(&place.key, path);
                Ok(Box::new(s3::ObjectUpload::new(s3, key, expected, ctx.clone())?) as _)
            }),
            Ssh { target, path: dir } => {
                let upload = ssh::FarUpload::new(self.host(target), &dir, path, ctx);
                upload.map(|upload| Box::new(upload) as _)
            }
            _ => return Ok(None),
        };
        self.or_dsync("needs a temporary copy", upload)
    }

    /// Reads parts of a file without fetching it, where that is possible.
    pub fn read_at(&self, path: &str, all: &Listing) -> Result<Option<Arc<dyn ReadAt>>> {
        if !all.contains_key(path) {
            bail!(Corrupt, "{}/{path} is missing", self.url);
        }
        let (size, ctx) = (all[path], &self.ctx);
        let file = match dsync::Location::parse(&self.url)? {
            dsync::Location::Local(dir) => {
                let path = Path::new(&dir).join(path);
                let file = std::fs::File::open(&path).context(path.display())?;
                return Ok(Some(Arc::new(Local::new(file)?)));
            }
            dsync::Location::S3(place) => self.s3(&place.bucket).and_then(|s3| {
                let object = s3::Object::new(s3, key_of(&place.key, path), size, ctx.clone());
                // Whether it can be read like this.
                object.read_at(0, &mut [0; 1][..size.min(1) as usize])?;
                Ok(Arc::new(object) as _)
            }),
            dsync::Location::Ssh { target, path: dir } => {
                let file = ssh::FarFile::new(self.host(target), &dir, path, ctx);
                file.map(|file| Arc::new(file) as _)
            }
            _ => return Ok(None),
        };
        self.or_dsync("has to be fetched as a whole", file)
    }

    /// Makes the local directory `to` the same as the directory `dir` there, except
    /// for files that `exclude` matches.
    pub fn mirror(&self, dir: &str, exclude: &str, to: &Path) -> Result<()> {
        std::fs::create_dir_all(to).context(to.display())?;
        let mut cfg = self.cfg.clone();
        cfg.options.delete = true;
        cfg.options.fsync = false;
        cfg.options.excludes.push(exclude.into());
        let to = format!("{}/", to.to_string_lossy());
        self.sync(&format!("{}/{dir}/", self.url), &to, cfg)
    }

    pub fn remove(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let work = dsync::remove_async(&self.url, paths, &self.cfg);
        self.check(&self.run(work).context(&self.url)?)
    }

    /// Removes what interrupted transfers have left of files that are `ours`, if nothing
    /// was written to it for the time `age`. Returns how many bytes that are.
    pub fn clean(&self, age: Duration, dry_run: bool, ours: &dyn Fn(&str) -> bool) -> Result<u64> {
        let mut cfg = self.cfg.clone();
        cfg.options.dry_run = true;
        // First only look: there may be unfinished files of other programs.
        for _ in 0..3 {
            let found = match self.run(dsync::clean_async(&self.url, age, &cfg)) {
                Err(e) if e.kind() == crate::ErrorKind::NotFound => return Ok(0),
                found => found.context(&self.url)?,
            };
            if let Some(e) = found.failed.first() {
                let e = err!(Other, "{}/{}: {}", self.url, e.path, e.message).of(e.kind.into());
                return Err(e);
            }
            let targets = found.removed.iter().map(|l| target(&l.path));
            let others: Vec<_> = targets.filter(|path| !ours(path)).collect();
            if !others.is_empty() {
                let exactly = |path: &String| format!("^{}$", escape(path));
                cfg.options
                    .exclude_regexes
                    .extend(others.iter().map(exactly));
            } else if cfg.options.dry_run && !dry_run && !found.removed.is_empty() {
                cfg.options.dry_run = false;
            } else {
                return Ok(found.bytes());
            }
        }
        Ok(0)
    }
}

fn key_of(dir: &str, name: &str) -> String {
    match dir.trim_end_matches('/') {
        "" => name.into(),
        dir => format!("{dir}/{name}"),
    }
}

/// What dsync was writing when it left the hidden file `path`. In S3, leftovers have
/// that name already.
fn target(path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    let hidden = || {
        let (name, ending) = name.strip_prefix('.')?.rsplit_once('.')?;
        match ending {
            "dsync-part" | "dsync-log" => Some(name),
            // There is a number before it.
            "dsync-tmp" => Some(name.rsplit_once('.')?.0),
            _ => None,
        }
    };
    match (hidden(), dir) {
        (None, _) => path.into(),
        (Some(name), "") => name.into(),
        (Some(name), dir) => format!("{dir}/{name}"),
    }
}

/// For a regular expression.
fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_only_what_is_ours() {
        let dir = crate::sys::TempDir::new(None).unwrap();
        let ours = "packs/a-20270101T000000Z/.00002.dsync-part";
        let other = ".holiday [1].mp4.dsync-part";
        std::fs::create_dir_all(dir.join("packs/a-20270101T000000Z")).unwrap();
        for name in [ours, other, "a-20270101T000000Z.db"] {
            std::fs::write(dir.join(name), [7; 5000]).unwrap();
        }
        let url = dir.path().to_str().unwrap();
        let ctx = Ctx::new(Default::default(), Default::default(), None);
        let place = Place::new(url, &Settings::default(), &ctx).unwrap();
        let clean = |age, dry_run| {
            let ours = |path: &str| crate::prune::owner(path).is_some();
            place.clean(Duration::from_secs(age), dry_run, &ours)
        };
        assert_eq!(clean(3600, false).unwrap(), 0);
        assert!(clean(0, true).unwrap() > 0 && dir.join(ours).exists());
        assert!(clean(0, false).unwrap() > 0 && !dir.join(ours).exists());
        assert_eq!(clean(0, false).unwrap(), 0);
        assert!(dir.join(other).exists() && dir.join("a-20270101T000000Z.db").exists());
    }

    #[test]
    fn names_of_leftovers() {
        for (left, of) in [
            (".a-1.db.dsync-part", "a-1.db"),
            ("packs/x/.00002.dsync-log", "packs/x/00002"),
            ("runs/.x.idx.12-3.dsync-tmp", "runs/x.idx"),
            ("packs/x/00002", "packs/x/00002"),
            (".hidden", ".hidden"),
        ] {
            assert_eq!(target(left), of);
        }
        assert_eq!(escape("a-1.[x] y"), r"a\-1\.\[x\] y");
    }
}
