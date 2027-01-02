//! Parts of files in S3 and on other computers, and files that are stored there while they
//! are made. dsync works with entire files only.

pub mod http;
pub mod s3;
pub mod ssh;

use crate::error::{Context, Result};
use crate::event::Ctx;
use crate::sys;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How long the other side may do nothing at all.
pub const PATIENCE: Duration = Duration::from_secs(120);

/// A file that is being stored. Nobody sees it before `finish`, and without that nothing
/// stays of it.
pub trait Upload: Write + Send {
    fn finish(&mut self) -> Result<()>;
}

/// Name of a file while it is written, which is also what dsync calls it and cleans up.
fn partial(path: &str) -> String {
    let (dir, name) = path.rsplit_once('/').map_or(("", path), |(d, n)| (d, n));
    match path.contains('/') {
        true => format!("{dir}/.{name}.dsync-part"),
        false => format!(".{name}.dsync-part"),
    }
}

/// Holds back what goes through it, so that it is no faster than `bwlimit`.
pub struct Limit {
    /// Bytes per second.
    rate: Option<u64>,
    free: Mutex<Instant>,
}

impl Limit {
    pub fn new(rate: Option<u64>) -> Self {
        Self {
            rate: rate.filter(|rate| *rate > 0),
            free: Mutex::new(Instant::now()),
        }
    }

    pub fn take(&self, bytes: usize, ctx: &Ctx) -> Result<()> {
        ctx.check()?;
        let Some(rate) = self.rate else {
            return Ok(());
        };
        let start = {
            let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
            let start = (*free).max(Instant::now());
            *free = start + Duration::from_secs_f64(bytes as f64 / rate as f64);
            start
        };
        loop {
            let left = start.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            std::thread::sleep(left.min(Duration::from_millis(200)));
            ctx.check()?;
        }
    }
}

/// Waits before the next of some attempts.
fn pause(failures: u32, ctx: &Ctx) -> Result<()> {
    let end = Instant::now() + Duration::from_millis(100 << failures.min(6));
    while Instant::now() < end {
        ctx.check()?;
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// Into a directory of this computer.
pub struct LocalUpload {
    file: Option<File>,
    partial: PathBuf,
    path: PathBuf,
}

impl LocalUpload {
    pub fn new(dir: &str, name: &str) -> Result<Self> {
        let path = Path::new(dir).join(name);
        let partial = Path::new(dir).join(partial(name));
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).context(dir.display())?;
        }
        let file = sys::private_file(&partial).context(partial.display())?;
        Ok(Self {
            file: Some(file),
            partial,
            path,
        })
    }
}

impl Write for LocalUpload {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match &mut self.file {
            Some(file) => file.write(data),
            None => Ok(0),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Upload for LocalUpload {
    fn finish(&mut self) -> Result<()> {
        if let Some(file) = &self.file {
            file.sync_all().context(self.path.display())?;
        }
        self.file = None;
        fs::rename(&self.partial, &self.path).context(self.path.display())?;
        // So that the name also survives a power failure. Windows cannot do that.
        #[cfg(unix)]
        if let Some(dir) = self.path.parent() {
            File::open(dir)?.sync_all()?;
        }
        Ok(())
    }
}

impl Drop for LocalUpload {
    fn drop(&mut self) {
        // After `finish` it has another name.
        self.file = None;
        let _ = fs::remove_file(&self.partial);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_files_appear_when_they_are_complete() {
        let dir = sys::TempDir::new(None).unwrap();
        let at = dir.path().to_str().unwrap();
        let names = || {
            let all = fs::read_dir(dir.path()).unwrap();
            let all = all.map(|e| e.unwrap().file_name().into_string().unwrap());
            all.collect::<Vec<_>>()
        };
        let mut upload = LocalUpload::new(at, "a.drain").unwrap();
        upload.write_all(b"abc").unwrap();
        assert_eq!(names(), [".a.drain.dsync-part"]);
        upload.finish().unwrap();
        drop(upload);
        assert_eq!(names(), ["a.drain"]);
        let mut upload = LocalUpload::new(at, "b.drain").unwrap();
        upload.write_all(b"abc").unwrap();
        drop(upload);
        assert_eq!(names(), ["a.drain"]);
        assert_eq!(partial("x/y"), "x/.y.dsync-part");
    }

    #[test]
    fn keeps_to_the_limit() {
        let ctx = Ctx::new(Default::default(), Default::default(), None);
        let (limit, start) = (Limit::new(Some(1000)), Instant::now());
        for _ in 0..4 {
            limit.take(100, &ctx).unwrap();
        }
        assert!(start.elapsed() >= Duration::from_millis(290));
    }
}
