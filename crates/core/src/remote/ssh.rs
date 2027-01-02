//! Files on another computer, through `ssh` and what every Unix has: `dd`, `head` and `mv`.
//! If there is no such shell, [`Session::new`] fails, and dsync has to do it.

use super::{Limit, PATIENCE, Upload, partial, pause};
use crate::ErrorKind;
use crate::archive::read::ReadAt;
use crate::error::{Error, Result, bail, err};
use crate::event::Ctx;
use crate::sys;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const BLOCK: u64 = 4096;
/// Written and confirmed at once.
const CHUNK: usize = 8 << 20;

/// Gets four lines for each thing to do. It waits for the answer before it sends more, so
/// that no program reads what is for the next one. Without single quotes and `!`, as any
/// shell may be the one that starts it.
const SCRIPT: &str = "exec sh -c 'IFS=; echo; echo drain-ready; \
while read -r what && read -r file && read -r a && read -r b; do case $what in \
size) if [ -f \"$file\" ] && [ -r \"$file\" ]; then echo ok $(wc -c <\"$file\"); else echo no such file; fi;; \
get) echo ok; dd if=\"$file\" bs=4096 skip=$a count=$b 2>/dev/null || exit 1;; \
dir) if e=$(mkdir -p \"$file\" 2>&1); then echo ok; else echo no $e; exit 1; fi;; \
put) if e=$(umask 077; head -c $b | dd of=\"$file\" ibs=65536 obs=8388608 seek=$a conv=notrunc 2>&1); then echo ok; else echo no $e; exit 1; fi;; \
move) { sync \"$file\" || sync; } 2>/dev/null; if e=$(mv -f \"$file\" \"$a\" 2>&1); then { sync \"$b\" || sync; } 2>/dev/null; echo ok; else echo no $e; exit 1; fi;; \
drop) rm -f \"$file\"; echo ok;; \
esac; done'";

/// Where a file is.
#[derive(Clone)]
pub struct Host {
    pub command: Vec<String>,
    pub target: String,
    pub retries: u32,
    pub limit: Arc<Limit>,
}

/// A shell on the other computer.
pub struct Session {
    child: Child,
    to: Option<SyncSender<Vec<u8>>>,
    from: Receiver<Vec<u8>>,
    /// What came with the last answer, but was not asked for yet.
    left: Vec<u8>,
    /// Bytes that `ssh` has taken.
    taken: Arc<AtomicU64>,
    limit: Arc<Limit>,
    ctx: Ctx,
}

fn closed() -> Error {
    err!(Connection, "the connection through ssh broke")
}

impl Session {
    pub fn new(host: &Host, ctx: &Ctx) -> Result<Self> {
        let Some((program, args)) = host.command.split_first() else {
            bail!(Usage, "there is no command for ssh");
        };
        if host.target.starts_with('-') {
            bail!(Usage, "{} is no computer", host.target);
        }
        let mut child = Command::new(program)
            .args(args)
            .arg(&host.target)
            .arg(SCRIPT)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // dsync was there before and has told what there is to tell.
            .stderr(Stdio::null())
            .spawn()?;
        let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
            bail!(Other, "ssh has no input or output");
        };
        let (to, pieces) = sync_channel::<Vec<u8>>(2);
        let taken = Arc::new(AtomicU64::new(0));
        let count = taken.clone();
        // These end together with the connection.
        sys::thread("ssh input", move || {
            for piece in pieces {
                for piece in piece.chunks(32 << 10) {
                    stdin.write_all(piece)?;
                    count.fetch_add(piece.len() as u64, Relaxed);
                }
                stdin.flush()?;
            }
            Ok::<_, Error>(())
        })?;
        let (pieces, from) = sync_channel(4);
        sys::thread("ssh output", move || {
            loop {
                let mut piece = vec![0; 128 << 10];
                let n = stdout.read(&mut piece)?;
                piece.truncate(n);
                if n == 0 || pieces.send(piece).is_err() {
                    return Ok::<_, Error>(());
                }
            }
        })?;
        let mut session = Self {
            child,
            to: Some(to),
            from,
            left: Vec::new(),
            taken,
            limit: host.limit.clone(),
            ctx: ctx.clone(),
        };
        // There may be a greeting before it.
        for _ in 0..1000 {
            if session.line()? == "drain-ready" {
                return Ok(session);
            }
        }
        bail!(Other, "there is no shell")
    }

    fn send(&self, mut data: Vec<u8>) -> Result<()> {
        let (mut taken, mut since) = (self.taken.load(Relaxed), Instant::now());
        loop {
            self.ctx.check()?;
            let to = self.to.as_ref().ok_or_else(closed)?;
            match to.try_send(data) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Disconnected(_)) => return Err(closed()),
                Err(TrySendError::Full(same)) => data = same,
            }
            if self.taken.load(Relaxed) != taken {
                (taken, since) = (self.taken.load(Relaxed), Instant::now());
            } else if since.elapsed() > PATIENCE {
                return Err(closed());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for more from the other side.
    fn more(&self) -> Result<Vec<u8>> {
        let (mut taken, mut since) = (self.taken.load(Relaxed), Instant::now());
        loop {
            match self.from.recv_timeout(Duration::from_millis(200)) {
                Ok(piece) => return Ok(piece),
                Err(RecvTimeoutError::Disconnected) => return Err(closed()),
                Err(RecvTimeoutError::Timeout) => self.ctx.check()?,
            }
            // It may still be sending.
            if self.taken.load(Relaxed) != taken {
                (taken, since) = (self.taken.load(Relaxed), Instant::now());
            } else if since.elapsed() > PATIENCE {
                return Err(closed());
            }
        }
    }

    fn line(&mut self) -> Result<String> {
        loop {
            if let Some(end) = self.left.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.left.drain(..=end).collect();
                return Ok(String::from_utf8_lossy(&line).trim().to_string());
            }
            if self.left.len() > 1 << 20 {
                bail!(Other, "there is no shell");
            }
            let more = self.more()?;
            self.left.extend(more);
        }
    }

    /// Asks for something, and returns what is behind `ok`.
    fn ask(&mut self, what: &str, file: &str, a: &str, b: &str, data: &[u8]) -> Result<String> {
        self.send(format!("{what}\n{file}\n{a}\n{b}\n").into_bytes())?;
        for piece in data.chunks(256 << 10) {
            self.limit.take(piece.len(), &self.ctx)?;
            self.send(piece.to_vec())?;
        }
        let answer = self.line()?;
        match answer.strip_prefix("ok") {
            Some(rest) => Ok(rest.trim().into()),
            None => {
                let why = answer.strip_prefix("no ").unwrap_or(&answer);
                let e = err!(Other, "{file}: {why}");
                let kind = [
                    ("No space", ErrorKind::DiskFull),
                    ("quota", ErrorKind::DiskFull),
                    ("ermission denied", ErrorKind::PermissionDenied),
                    ("such file", ErrorKind::NotFound),
                ];
                let kind = kind.iter().find(|(text, _)| why.contains(text));
                Err(e.of(kind.map_or(ErrorKind::Other, |(_, kind)| *kind)))
            }
        }
    }

    fn read(&mut self, file: &str, size: u64, offset: u64, buf: &mut [u8]) -> Result<()> {
        let (first, end) = (offset / BLOCK, offset + buf.len() as u64);
        let blocks = end.div_ceil(BLOCK) - first;
        self.ask("get", file, &first.to_string(), &blocks.to_string(), &[])?;
        let (mut skip, mut at) = ((offset - first * BLOCK) as usize, 0);
        let mut rest = (((first + blocks) * BLOCK).min(size) - first * BLOCK) as usize;
        while rest > 0 {
            let piece = match self.left.is_empty() {
                true => self.more()?,
                false => std::mem::take(&mut self.left),
            };
            if piece.len() > rest {
                bail!(Other, "{file} has changed");
            }
            self.limit.take(piece.len(), &self.ctx)?;
            rest -= piece.len();
            let part = &piece[skip.min(piece.len())..];
            skip -= piece.len() - part.len();
            let n = part.len().min(buf.len() - at);
            buf[at..at + n].copy_from_slice(&part[..n]);
            at += n;
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.to = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A session that is made again if it breaks.
struct Again {
    host: Host,
    session: Option<Session>,
    ctx: Ctx,
}

impl Again {
    fn with<T>(&mut self, mut work: impl FnMut(&mut Session) -> Result<T>) -> Result<T> {
        let mut failures = 0;
        loop {
            let result = match self.session.take() {
                Some(session) => Ok(session),
                None => Session::new(&self.host, &self.ctx),
            };
            let result = result.and_then(|mut session| {
                let result = work(&mut session)?;
                // After an error, nobody knows what comes next.
                self.session = Some(session);
                Ok(result)
            });
            match result {
                Err(e) if e.kind() == ErrorKind::Connection && failures < self.host.retries => {
                    pause(failures, &self.ctx)?;
                    failures += 1;
                }
                result => return result,
            }
        }
    }
}

/// Where a file is, if its name can be sent as a line. Names are relative to the home.
fn place_of(dir: &str, name: &str) -> Result<String> {
    let dir = match dir {
        "~" => "",
        dir => dir.strip_prefix("~/").unwrap_or(dir),
    };
    let path = match dir.trim_end_matches('/') {
        "" if dir.starts_with('/') => format!("/{name}"),
        "" => format!("./{name}"),
        dir if dir.starts_with('/') => format!("{dir}/{name}"),
        dir => format!("./{dir}/{name}"),
    };
    if path.contains(['\n', '\r', '\\']) || path.starts_with("./~") {
        bail!(Usage, "{path} is no usual name");
    }
    Ok(path)
}

/// A file, read in parts.
pub struct FarFile {
    again: Mutex<Again>,
    path: String,
    size: u64,
}

impl FarFile {
    pub fn new(host: Host, dir: &str, name: &str, ctx: &Ctx) -> Result<Self> {
        let path = place_of(dir, name)?;
        let mut session = Session::new(&host, ctx)?;
        let size = session.ask("size", &path, "", "", &[])?;
        let size = size
            .parse()
            .map_err(|_| err!(Other, "{path} has no size"))?;
        let again = Again {
            host,
            session: Some(session),
            ctx: ctx.clone(),
        };
        Ok(Self {
            again: Mutex::new(again),
            path,
            size,
        })
    }
}

impl ReadAt for FarFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let mut again = self.again.lock().unwrap_or_else(PoisonError::into_inner);
        again.with(|session| session.read(&self.path, self.size, offset, buf))
    }
}

/// A file that is written in chunks, each of which can be sent again.
pub struct FarUpload {
    again: Again,
    partial: String,
    path: String,
    buf: Vec<u8>,
    chunks: u64,
    size: u64,
    done: bool,
}

impl FarUpload {
    pub fn new(host: Host, dir: &str, name: &str, ctx: &Ctx) -> Result<Self> {
        let (path, partial) = (place_of(dir, name)?, place_of(dir, &partial(name))?);
        let mut session = Session::new(&host, ctx)?;
        session.ask("dir", parent(&path), "", "", &[])?;
        session.ask("drop", &partial, "", "", &[])?;
        // Whether it can be written there, and with these programs.
        session.ask("put", &partial, "0", "0", &[])?;
        Ok(Self {
            again: Again {
                host,
                session: Some(session),
                ctx: ctx.clone(),
            },
            partial,
            path,
            buf: Vec::with_capacity(CHUNK),
            chunks: 0,
            size: 0,
            done: false,
        })
    }

    fn send(&mut self) -> Result<()> {
        let (at, len) = (self.chunks.to_string(), self.buf.len().to_string());
        let (partial, buf) = (&self.partial, &self.buf);
        self.again
            .with(|session| session.ask("put", partial, &at, &len, buf))?;
        self.chunks += 1;
        self.buf.clear();
        Ok(())
    }
}

fn parent(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some(("", _)) | None => "/",
        Some((dir, _)) => dir,
    }
}

impl Write for FarUpload {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = data.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        self.size += n as u64;
        if self.buf.len() == CHUNK {
            self.send().map_err(Error::into_io)?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Upload for FarUpload {
    fn finish(&mut self) -> Result<()> {
        if !self.buf.is_empty() {
            self.send()?;
        }
        let (partial, path, size) = (&self.partial, &self.path, self.size.to_string());
        self.again.with(|session| {
            // If the connection broke after it, it has the name already.
            let there = session.ask("size", path, "", "", &[]);
            if there.is_ok_and(|there| there == size) {
                return Ok(());
            }
            let there = session.ask("size", partial, "", "", &[])?;
            if there != size {
                bail!(Other, "{path} has {there} bytes instead of {size}");
            }
            session.ask("move", partial, path, parent(path), &[])?;
            Ok(())
        })?;
        self.done = true;
        Ok(())
    }
}

impl Drop for FarUpload {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        // Also if the job was stopped. What stays is removed some days later.
        self.again.session = None;
        let ctx = Ctx::new(
            Default::default(),
            Default::default(),
            Some(Duration::from_secs(20)),
        );
        if let Ok(mut session) = Session::new(&self.again.host, &ctx) {
            let _ = session.ask("drop", &self.partial, "", "", &[]);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A "computer" that is this one: `sh -c 'eval "$2"' sh TARGET SCRIPT`.
    fn host() -> Host {
        let command = ["sh", "-c", "eval \"$2\"", "sh"];
        Host {
            command: command.map(str::to_string).to_vec(),
            target: "far".into(),
            retries: 1,
            limit: Arc::new(Limit::new(None)),
        }
    }

    #[test]
    fn writes_and_reads_parts() {
        let dir = sys::TempDir::new(None).unwrap();
        let (at, ctx) = (
            dir.path().join("a b/$x\"").to_str().unwrap().to_string(),
            Ctx::new(Default::default(), Default::default(), None),
        );
        let data: Vec<u8> = (0..20_000_123u32)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8)
            .collect();
        let mut upload = FarUpload::new(host(), &at, "x.drain", &ctx).unwrap();
        for piece in data.chunks(777_777) {
            upload.write_all(piece).unwrap();
        }
        // What was confirmed does not get lost with the connection.
        upload.again.session.as_mut().unwrap().child.kill().unwrap();
        upload.finish().unwrap();
        drop(upload);
        let path = std::path::Path::new(&at).join("x.drain");
        assert!(std::fs::read(&path).unwrap() == data);
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 1);

        let file = FarFile::new(host(), &at, "x.drain", &ctx).unwrap();
        assert_eq!(file.size(), data.len() as u64);
        for (start, len) in [
            (0, 1),
            (4095, 2),
            (5_000_001, 9_000_000),
            (20_000_122, 1),
            (20_000_000, 123),
        ] {
            let mut buf = vec![0; len];
            file.read_at(start as u64, &mut buf).unwrap();
            assert!(buf == data[start..start + len], "{start} {len}");
        }

        let mut upload = FarUpload::new(host(), &at, "y.drain", &ctx).unwrap();
        upload.write_all(&data).unwrap();
        drop(upload);
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 1);
        let none = FarFile::new(host(), &at, "z.drain", &ctx);
        assert_eq!(none.err().unwrap().kind(), ErrorKind::NotFound);
        let no_shell = Host {
            command: vec!["false".into()],
            ..host()
        };
        assert!(FarFile::new(no_shell, &at, "x.drain", &ctx).is_err());
    }

    #[test]
    fn names() {
        for (dir, path) in [
            ("/b/", "/b/x"),
            ("/", "/x"),
            ("", "./x"),
            ("b", "./b/x"),
            ("~/b", "./b/x"),
            ("-b", "./-b/x"),
        ] {
            assert_eq!(place_of(dir, "x").unwrap(), path);
        }
        assert!(place_of("~other/b", "x").is_err() && place_of("a\nb", "x").is_err());
        assert_eq!((parent("/x"), parent("./b/x")), ("/", "./b"));
    }
}
