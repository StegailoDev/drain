//! Writes incremental backups, and reads them.
//!
//! A dump is cut into pieces. Those that the last backup has at the same place are
//! only named in the index, the others go into *packs*, which are sent while the dump
//! is still running. Every backup has an index with all of its pieces, so none
//! depends on another one, only on the packs.

use crate::catalog::{Catalog, PACKS, Run, StoredFile};
use crate::chunk::Chunker;
use crate::codec::{Hashed, broken, hash_file};
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::index::{Id, Index, Piece, audience};
use crate::place::{Listing, Place};
use crate::seal::{self, Keys, Sealed, Sealer};
use crate::settings::{Compress, Settings};
use crate::sys::{self, TempDir};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::JoinHandle;

/// Packs that are sent together, and that may wait meanwhile. Both limit the space
/// needed in the temporary directory.
const BATCH: usize = 4;
const WAITING: usize = 4;

/// Opens the index of `run`; with a password, every backup has a key of its own.
fn load_index(
    run: &Run,
    place: &Place,
    files: &Listing,
    ring: &KeyRing,
    temp: &Path,
) -> Result<Index> {
    let file = run
        .index()
        .ok_or_else(|| err!(Corrupt, "{} has no index", run.label()))?;
    place.get(&[&file.path], files, temp)?;
    let data = fs::read(temp.join(&file.path))?;
    if blake3::hash(&data).to_hex().as_str() != file.hash {
        bail!(Corrupt, "{}/{} is damaged", place.url(), file.path);
    }
    let keys = ring.of(&run.label(), place, files, temp)?;
    Index::parse(&seal::open_bytes(&data, &keys)?)
}

/// The keys to open packs with, by the backup that has stored them.
struct KeyRing {
    given: Keys,
    of: std::cell::RefCell<HashMap<String, Keys>>,
}

impl KeyRing {
    fn new(given: Keys) -> Self {
        Self {
            given,
            of: Default::default(),
        }
    }

    fn of(&self, label: &str, place: &Place, files: &Listing, temp: &Path) -> Result<Keys> {
        if let Some(keys) = self.of.borrow().get(label) {
            return Ok(keys.clone());
        }
        let path = format!("{PACKS}/{label}/key.age");
        let keys = if files.contains_key(&path) {
            place.get(&[&path], files, temp)?;
            let key = seal::open_bytes(&fs::read(temp.join(&path))?, &self.given)?;
            self.given.with(&String::from_utf8_lossy(&key))?
        } else {
            self.given.clone()
        };
        self.of.borrow_mut().insert(label.into(), keys.clone());
        Ok(keys)
    }
}

/// Sends packs on a thread of its own.
struct Uploader {
    queue: SyncSender<String>,
    thread: JoinHandle<Result<()>>,
}

impl Uploader {
    fn start(place: Place, stage: Arc<TempDir>) -> Result<Self> {
        let (queue, packs) = sync_channel(WAITING);
        let thread = sys::thread("drain-send", move || send(&place, &stage, &packs))?;
        Ok(Self { queue, thread })
    }
}

fn send(place: &Place, stage: &TempDir, packs: &Receiver<String>) -> Result<()> {
    while let Ok(first) = packs.recv() {
        let mut batch = vec![first];
        while batch.len() < BATCH {
            let Ok(next) = packs.try_recv() else { break };
            batch.push(next);
        }
        let dir = stage.join("sending");
        for path in &batch {
            let to = dir.join(path);
            fs::create_dir_all(to.parent().unwrap_or(&dir))?;
            fs::rename(stage.join(path), to)?;
        }
        place.put(&dir)?;
        fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

struct Pack {
    out: Sealed<Hashed>,
    path: String,
    /// Bytes before encryption.
    len: usize,
}

/// Stores dumps at one place.
pub struct Writer {
    place: Place,
    label: String,
    sealer: Option<Sealer>,
    index: Index,
    known: HashMap<Id, Piece>,
    chunker: Chunker,
    /// Beginning of a piece whose end has not come yet.
    open: Vec<u8>,
    compressor: Option<zstd::bulk::Compressor<'static>>,
    compressed: Vec<u8>,
    pack: Option<Pack>,
    pack_size: usize,
    /// What has been stored by this backup.
    new: Vec<StoredFile>,
    uploader: Option<Uploader>,
    // After the uploader, which works in it.
    stage: Arc<TempDir>,
}

impl Writer {
    pub fn new(
        place: &Place,
        catalog: &Catalog,
        name: &str,
        label: &str,
        settings: &Settings,
        cache: &Path,
        ctx: &Ctx,
    ) -> Result<Self> {
        let stage = Arc::new(TempDir::new(settings.temp_dir.as_deref())?);
        let audience = audience(&settings.encrypt_to, settings.password.is_some());
        let base = base(
            place, catalog, name, &audience, settings, cache, &stage, ctx,
        )?;
        let known = base.as_ref().map(Index::known).unwrap_or_default();
        let mut sealer = Sealer::from(settings)?;
        let uploader = Uploader::start(place.clone(), stage.clone())?;
        let mut new = Vec::new();
        #[cfg(feature = "crypto")]
        if settings.password.is_some() {
            // Passwords are slow on purpose. So one opens a key, and that the packs.
            let pair = seal::keygen();
            let key = seal::seal_bytes(pair.private_key().as_bytes(), sealer.as_ref())?;
            let path = format!("{PACKS}/{label}/key.age");
            let file = stage.join(&path);
            fs::create_dir_all(file.parent().unwrap_or(stage.path()))?;
            sys::private_file(&file)?.write_all(&key)?;
            new.push(StoredFile {
                size: key.len() as u64,
                hash: blake3::hash(&key).to_hex().to_string(),
                path: path.clone(),
            });
            let _ = uploader.queue.send(path);
            sealer = Some(Sealer::to_key(&pair.public)?);
        }
        let compressor = match settings.compression() {
            Compress::Zstd(level) => Some(zstd::bulk::Compressor::new(level)?),
            _ => None,
        };
        Ok(Self {
            place: place.clone(),
            label: label.into(),
            sealer,
            index: Index {
                audience,
                packs: base.map(|b| b.packs).unwrap_or_default(),
                parts: Vec::new(),
            },
            known,
            chunker: Chunker::new(settings.chunk_size.ilog2()),
            open: Vec::new(),
            compressor,
            compressed: Vec::new(),
            pack: None,
            pack_size: settings.pack_size,
            new,
            uploader: Some(uploader),
            stage,
        })
    }

    /// What is written next belongs to the next part.
    pub fn begin_part(&mut self) {
        self.index.parts.push(Vec::new());
    }

    pub fn end_part(&mut self) -> Result<()> {
        let open = std::mem::take(&mut self.open);
        if !open.is_empty() {
            self.add(&open)?;
        }
        self.chunker.reset();
        Ok(())
    }

    pub fn write(&mut self, mut data: &[u8]) -> Result<()> {
        while let Some(n) = self.chunker.next_cut(data) {
            if self.open.is_empty() {
                self.add(&data[..n])?;
            } else {
                let mut open = std::mem::take(&mut self.open);
                open.extend_from_slice(&data[..n]);
                self.add(&open)?;
                open.clear();
                self.open = open;
            }
            data = &data[n..];
        }
        self.open.extend_from_slice(data);
        Ok(())
    }

    fn add(&mut self, data: &[u8]) -> Result<()> {
        let id = *blake3::hash(data).as_bytes();
        let piece = match self.known.get(&id) {
            Some(piece) => *piece,
            None => {
                let piece = self.store(id, data)?;
                self.known.insert(id, piece);
                piece
            }
        };
        match self.index.parts.last_mut() {
            Some(pieces) => pieces.push(piece),
            None => bail!(Other, "internal error: no part"),
        }
        Ok(())
    }

    fn store(&mut self, id: Id, data: &[u8]) -> Result<Piece> {
        let mut stored = data;
        if let Some(compressor) = &mut self.compressor {
            self.compressed.clear();
            self.compressed
                .reserve(zstd::zstd_safe::compress_bound(data.len()));
            compressor.compress_to_buffer(data, &mut self.compressed)?;
            // Otherwise it is stored as it is, which its size tells.
            if self.compressed.len() < data.len() {
                stored = &self.compressed;
            }
        }
        let pack = match &mut self.pack {
            Some(pack) => pack,
            None => {
                let ending = if self.sealer.is_some() {
                    seal::SUFFIX
                } else {
                    ""
                };
                let n = self.new.len() + 1;
                let path = format!("{PACKS}/{}/{n:05}{ending}", self.label);
                let file = self.stage.join(&path);
                fs::create_dir_all(file.parent().unwrap_or(self.stage.path()))?;
                let out = Sealed::new(Hashed::create(&file)?, self.sealer.as_ref())?;
                self.pack.insert(Pack { out, path, len: 0 })
            }
        };
        let piece = Piece {
            id,
            pack: self.index.packs.len() as u32,
            offset: pack.len as u32,
            stored: stored.len() as u32,
            size: data.len() as u32,
        };
        pack.out.write_all(stored)?;
        pack.len += stored.len();
        if pack.len >= self.pack_size {
            self.close_pack()?;
        }
        Ok(piece)
    }

    fn close_pack(&mut self) -> Result<()> {
        let Some(pack) = self.pack.take() else {
            return Ok(());
        };
        let written = pack.out.finish()?.finish()?;
        let file = StoredFile {
            path: pack.path.clone(),
            size: written.size,
            hash: written.hash.to_hex().to_string(),
        };
        self.index.packs.push(file.clone());
        self.new.push(file);
        let sent = self.uploader.as_ref().map(|u| u.queue.send(pack.path));
        match sent {
            Some(Ok(())) => Ok(()),
            // The thread is gone, and knows why.
            _ => self.finish_sending(),
        }
    }

    fn finish_sending(&mut self) -> Result<()> {
        match self.uploader.take() {
            Some(uploader) => {
                drop(uploader.queue);
                sys::join(uploader.thread)
            }
            None => bail!(Other, "{}: packs are not sent any more", self.place.url()),
        }
    }

    /// Completes the packs, and stores the index. Returns the files of the backup, and
    /// how many bytes are new.
    pub fn finish(&mut self, cache: &Path) -> Result<(Vec<StoredFile>, u64)> {
        self.close_pack()?;
        self.finish_sending()?;
        self.index.compact();
        let plain = self.index.to_bytes()?;
        let sealed = seal::seal_bytes(&plain, self.sealer.as_ref())?;
        let ending = if self.sealer.is_some() {
            seal::SUFFIX
        } else {
            ""
        };
        let index = StoredFile {
            path: format!("runs/{}.idx{ending}", self.label),
            size: sealed.len() as u64,
            hash: blake3::hash(&sealed).to_hex().to_string(),
        };
        let dir = self.stage.join("index");
        fs::create_dir_all(dir.join("runs"))?;
        sys::private_file(&dir.join(&index.path))?.write_all(&sealed)?;
        self.place.put(&dir)?;
        self.new.push(index.clone());

        let stored = self.new.iter().map(|f| f.size).sum();
        let mut files = vec![index];
        files.append(&mut self.index.packs);
        // Somebody else may have removed old packs meanwhile.
        let there = self.place.list()?;
        for file in &files {
            if there.get(&file.path) != Some(&file.size) {
                bail!(
                    Conflict,
                    "{}/{} was removed while the backup was made",
                    self.place.url(),
                    file.path
                );
            }
        }
        // Only a help for the next time.
        let _ = remember(cache, &self.label, &plain);
        Ok((files, stored))
    }

    /// Files that are of no use if the backup is not completed.
    pub fn abandon(mut self) -> Vec<String> {
        if let Some(uploader) = self.uploader.take() {
            drop(uploader.queue);
            let _ = sys::join(uploader.thread);
        }
        self.new.into_iter().map(|f| f.path).collect()
    }
}

/// Keeps the index of the newest backup of each name in the cache.
fn remember(cache: &Path, label: &str, index: &[u8]) -> Result<()> {
    let dir = cache.join("index");
    fs::create_dir_all(&dir)?;
    let name = &label[..label.len() - 17];
    for entry in fs::read_dir(&dir)?.flatten() {
        let file = entry.file_name();
        let old = file.to_str().and_then(|f| f.strip_suffix(".idx"));
        if old.is_some_and(|old| old.len() == label.len() && old.starts_with(name)) {
            fs::remove_file(entry.path())?;
        }
    }
    sys::private_file(&dir.join(format!("{label}.idx")))?.write_all(index)?;
    Ok(())
}

/// The index of the last backup, if its packs can be used.
#[allow(clippy::too_many_arguments)]
fn base(
    place: &Place,
    catalog: &Catalog,
    name: &str,
    audience: &str,
    settings: &Settings,
    cache: &Path,
    stage: &TempDir,
    ctx: &Ctx,
) -> Result<Option<Index>> {
    let runs: Vec<&Run> = catalog
        .runs
        .iter()
        .filter(|r| r.series() == (name, true))
        .collect();
    let Some(newest) = runs.first() else {
        ctx.info(format!(
            "{}: the first incremental backup of {name}, all is stored",
            place.url()
        ));
        return Ok(None);
    };
    let ring = KeyRing::new(Keys::from(settings)?);
    let temp = stage.join("base");
    let cached = |run: &Run| {
        let data = fs::read(cache.join("index").join(format!("{}.idx", run.label()))).ok()?;
        Index::parse(&data).ok()
    };
    let found = match runs.iter().find_map(|run| Some((*run, cached(run)?))) {
        Some(found) => Ok(found),
        None => {
            load_index(newest, place, &catalog.files, &ring, &temp).map(|index| (*newest, index))
        }
    };
    let useless = |why: &str| {
        ctx.warn(format!(
            "{}: {why}, so all of it is stored again",
            place.url()
        ));
        Ok(None)
    };
    let (run, mut index) = match found {
        Ok(found) => found,
        Err(e) if e.kind() == crate::ErrorKind::Cancelled => return Err(e),
        Err(e) if e.kind() == crate::ErrorKind::Authentication => {
            return useless(
                "the index of the last backup is encrypted, and not in the cache of this computer",
            );
        }
        Err(e) => {
            return useless(&format!(
                "the index of the last backup cannot be used ({e})"
            ));
        }
    };
    if index.audience != audience {
        return useless("the last backup was encrypted for others");
    }
    if settings.password.is_some()
        && let Err(e) = ring.of(&run.label(), place, &catalog.files, &temp)
    {
        return match e.kind() {
            crate::ErrorKind::Authentication => useless("the last backup has another password"),
            _ => Err(e),
        };
    }
    // Pieces in packs that are gone are stored again.
    let there = |pack: &StoredFile| catalog.files.get(&pack.path) == Some(&pack.size);
    let missing: Vec<bool> = index.packs.iter().map(|pack| !there(pack)).collect();
    if missing.contains(&true) {
        ctx.warn(format!(
            "{}: some packs of the last backup are gone",
            place.url()
        ));
        for pieces in &mut index.parts {
            pieces.retain(|p| !missing[p.pack as usize]);
        }
        index.compact();
    }
    ctx.info(format!(
        "{}: only what {} does not have is stored",
        place.url(),
        run.label()
    ));
    Ok(Some(index))
}

trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

/// How much is fetched ahead.
const AHEAD: u64 = 256 << 20;
/// Packs that are open at the same time.
const OPEN: usize = 8;

/// Reads the dumps of an incremental backup.
pub struct Reader<'a> {
    place: &'a Place,
    files: &'a Listing,
    ring: KeyRing,
    index: Index,
    temp: TempDir,
    fetched: Vec<bool>,
    /// How many pieces still need each pack. It is deleted when none does.
    needed: Vec<u32>,
    open: Vec<(u32, Box<dyn ReadSeek>)>,
    decompressor: zstd::bulk::Decompressor<'static>,
}

impl<'a> Reader<'a> {
    pub fn new(
        run: &Run,
        place: &'a Place,
        files: &'a Listing,
        settings: &Settings,
    ) -> Result<Self> {
        let temp = TempDir::new(settings.temp_dir.as_deref())?;
        let ring = KeyRing::new(Keys::from(settings)?);
        let index = load_index(run, place, files, &ring, temp.path())?;
        if index.parts.len() != run.parts.len() {
            bail!(
                Corrupt,
                "the index does not fit to the backup {}",
                run.label()
            );
        }
        let mut needed = vec![0; index.packs.len()];
        for piece in index.parts.iter().flatten() {
            needed[piece.pack as usize] += 1;
        }
        Ok(Self {
            place,
            files,
            ring,
            fetched: vec![false; index.packs.len()],
            needed,
            index,
            temp,
            open: Vec::new(),
            decompressor: zstd::bulk::Decompressor::new()?,
        })
    }

    pub fn part(&mut self, part: usize) -> PartReader<'_, 'a> {
        PartReader {
            reader: self,
            part,
            next: 0,
            piece: Vec::new(),
            pos: 0,
        }
    }

    /// Fetches the pack of a piece, together with some that are needed after it.
    fn fetch(&mut self, part: usize, from: usize) -> Result<()> {
        let mut wanted = Vec::new();
        let mut bytes = 0;
        for piece in &self.index.parts[part][from..] {
            let pack = piece.pack as usize;
            if !self.fetched[pack] {
                self.fetched[pack] = true;
                bytes += self.index.packs[pack].size;
                wanted.push(pack);
                if bytes >= AHEAD {
                    break;
                }
            }
        }
        sys::ensure_space(self.temp.path(), bytes)?;
        let packs: Vec<&StoredFile> = wanted.iter().map(|p| &self.index.packs[*p]).collect();
        let paths: Vec<&str> = packs.iter().map(|p| p.path.as_str()).collect();
        self.place.get(&paths, self.files, self.temp.path())?;
        for pack in packs {
            let found = hash_file(&self.temp.join(&pack.path))?;
            if found.hash.to_hex().as_str() != pack.hash {
                bail!(Corrupt, "{}/{} is damaged", self.place.url(), pack.path);
            }
        }
        Ok(())
    }

    fn open(&mut self, pack: u32) -> Result<&mut Box<dyn ReadSeek>> {
        if let Some(at) = self.open.iter().position(|(p, _)| *p == pack) {
            // The last ones used are at the end.
            let entry = self.open.remove(at);
            self.open.push(entry);
        } else {
            if self.open.len() >= OPEN {
                self.open.remove(0);
            }
            let path = &self.index.packs[pack as usize].path;
            let file = io::BufReader::with_capacity(128 << 10, File::open(self.temp.join(path))?);
            let reader: Box<dyn ReadSeek> = if path.ends_with(seal::SUFFIX) {
                let label = path.split('/').nth(1).unwrap_or_default();
                let keys = self
                    .ring
                    .of(label, self.place, self.files, self.temp.path())?;
                Box::new(keys.open(file)?)
            } else {
                Box::new(file)
            };
            self.open.push((pack, reader));
        }
        match self.open.last_mut() {
            Some((_, reader)) => Ok(reader),
            None => bail!(Other, "internal error: no pack"),
        }
    }

    fn piece(&mut self, part: usize, n: usize, out: &mut Vec<u8>) -> Result<()> {
        let piece = self.index.parts[part][n];
        let pack = piece.pack as usize;
        if !self.fetched[pack] {
            self.fetch(part, n)?;
        }
        let reader = self.open(piece.pack)?;
        let mut stored = vec![0; piece.stored as usize];
        reader
            .seek(SeekFrom::Start(piece.offset.into()))
            .map_err(broken)?;
        reader.read_exact(&mut stored).map_err(broken)?;
        if piece.stored == piece.size {
            *out = stored;
        } else {
            out.clear();
            out.reserve(piece.size as usize);
            let damaged = |e| err!(Corrupt, "a piece of the backup is damaged: {e}");
            self.decompressor
                .decompress_to_buffer(&stored, out)
                .map_err(damaged)?;
        }
        if blake3::hash(out) != piece.id {
            bail!(Corrupt, "a piece of the backup is damaged");
        }
        self.needed[pack] -= 1;
        if self.needed[pack] == 0 {
            self.open.retain(|(p, _)| *p != piece.pack);
            let _ = fs::remove_file(self.temp.join(&self.index.packs[pack].path));
        }
        Ok(())
    }
}

pub struct PartReader<'r, 'a> {
    reader: &'r mut Reader<'a>,
    part: usize,
    next: usize,
    piece: Vec<u8>,
    pos: usize,
}

impl Read for PartReader<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.piece.len() {
            if self.next == self.reader.index.parts[self.part].len() {
                return Ok(0);
            }
            self.reader
                .piece(self.part, self.next, &mut self.piece)
                .context("cannot read the backup")
                .map_err(crate::Error::into_io)?;
            self.next += 1;
            self.pos = 0;
        }
        let n = buf.len().min(self.piece.len() - self.pos);
        buf[..n].copy_from_slice(&self.piece[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}
