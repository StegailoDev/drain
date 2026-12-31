//! Small things of the operating system: time, temporary directories, free space,
//! and threads for the work.

use crate::error::{Context, Result, bail, err};
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since 1970.
pub fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_secs() as i64)
}

/// Days since 1970, see <https://howardhinnant.github.io/date_algorithms.html>.
pub fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// The other way round.
pub fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, doy - (153 * mp + 2) / 5 + 1)
}

/// A directory that is removed when it is dropped. Only its owner can read it.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(parent: Option<&Path>) -> Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let parent = parent.map_or_else(std::env::temp_dir, Path::to_path_buf);
        fs::create_dir_all(&parent).context(parent.display())?;
        loop {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let n = COUNT.fetch_add(1, Relaxed);
            let name = format!(
                ".drain-{}-{n}-{:x}",
                std::process::id(),
                nanos.subsec_nanos()
            );
            let path = parent.join(name);
            match private_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).context(format_args!("cannot use {}", parent.display())),
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn private_dir(path: &Path) -> std::io::Result<()> {
    #[allow(unused_mut, reason = "only Unix has modes")]
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Creates a file that only its owner can read.
pub fn private_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).context(path.display())
}

/// Where drain keeps what it can get again.
pub fn cache_dir() -> PathBuf {
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = var("DRAIN_CACHE") {
        return dir;
    }
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|home| home.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("drain")
}

/// Bytes that can still be written there, if the system tells.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: a zeroed `statvfs` is valid, and `path` ends with a zero.
    let stat = unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        (libc::statvfs(path.as_ptr(), &mut stat) == 0).then_some(stat)?
    };
    #[allow(clippy::unnecessary_cast, reason = "the types differ between systems")]
    Some(stat.f_bavail as u64 * stat.f_frsize as u64)
}

#[cfg(windows)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetDiskFreeSpaceExW(dir: *const u16, free: *mut u64, a: *mut u64, b: *mut u64) -> i32;
    }
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let null = std::ptr::null_mut();
    // SAFETY: `path` ends with a zero, and the last two may be null.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, null, null) };
    (ok != 0).then_some(free)
}

/// Fails if `need` bytes certainly do not fit.
pub fn ensure_space(path: &Path, need: u64) -> Result<()> {
    match free_space(path) {
        Some(free) if free < need => Err(err!(
            DiskFull,
            "{} has {} free, but about {} are needed",
            path.display(),
            human(free),
            human(need)
        )
        .with_hint("temp-dir chooses another directory")),
        _ => Ok(()),
    }
}

/// "1.5 GiB"
pub fn human(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if n < 1000.0 || unit == "TiB" {
            return match unit {
                "B" => format!("{bytes} B"),
                _ if n < 10.0 => format!("{n:.1} {unit}"),
                _ => format!("{n:.0} {unit}"),
            };
        }
        n /= 1024.0;
    }
    unreachable!()
}

/// Enough for all that dsync polls on one thread; the main thread of a program
/// has only 1 MiB on Windows.
const STACK: usize = 8 << 20;

pub fn thread<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<std::thread::JoinHandle<T>> {
    let builder = std::thread::Builder::new()
        .name(name.into())
        .stack_size(STACK);
    Ok(builder.spawn(work)?)
}

/// The result of a thread, also if it has panicked.
pub fn join<T>(thread: std::thread::JoinHandle<Result<T>>) -> Result<T> {
    match thread.join() {
        Ok(result) => result,
        Err(_) => bail!(Other, "internal error"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for (date, n) in [
            ((1970, 1, 1), 0),
            ((2000, 2, 29), 11_016),
            ((2026, 12, 31), 20_818),
        ] {
            assert_eq!(days(date.0, date.1, date.2), n);
            assert_eq!(civil(n), date);
        }
    }

    #[test]
    fn temporary() {
        let dir = TempDir::new(None).unwrap();
        let path = dir.path().to_path_buf();
        drop(private_file(&dir.join("x")).unwrap());
        assert!(free_space(&path).unwrap() > 0);
        assert!(ensure_space(&path, u64::MAX).is_err());
        drop(dir);
        assert!(!path.exists());
        assert_eq!(human(1536), "1.5 KiB");
    }
}
