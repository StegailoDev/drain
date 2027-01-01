//! `drain update`: replaces this program with another release of it.
//!
//! A release has the file SHA256SUMS, and SHA256SUMS.sig with a signature of it
//! (Ed25519), made by ci/sign.sh. The public key is part of this program, so nobody
//! who can only change the website, the release or the way there can pass off
//! something else as drain. The names in SHA256SUMS contain the version.

use crate::{Failure, Result, usage};
use drain::{Cancel, ErrorKind};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const SITE: &str = "https://drain.stegailo.com";
const NOTES: &str = "https://github.com/StegailoDev/drain/releases/tag";

/// Public keys in hexadecimal, one on each line. Any of them may have signed. Those who
/// build their own releases can set another one, but only while they compile.
const KEYS: &str = match option_env!("DRAIN_RELEASE_KEYS") {
    Some(keys) => keys,
    None => include_str!("../release-keys.txt"),
};

/// Which of the released programs runs here, see release.yml.
const TARGET: Option<&str> = if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    Some("x86_64-unknown-linux-musl")
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    Some("aarch64-unknown-linux-musl")
} else {
    None
};
/// How the names of our temporary directories begin.
const WORK: &str = ".drain-update-";
/// Far more than a list of checksums needs.
const MOST_TEXT: u64 = 1 << 20;
/// No release comes near. The program is unpacked in memory.
const MOST_PROGRAM: u64 = 256 << 20;

pub struct Update {
    pub from: &'static str,
    pub to: String,
    pub path: PathBuf,
    /// Otherwise it is the same version, or this was a dry run.
    pub updated: bool,
}

impl Update {
    pub fn available(&self) -> bool {
        self.from != self.to
    }

    /// Where to read what is new.
    pub fn notes(&self) -> String {
        format!("{NOTES}/v{}", self.to)
    }
}

/// Installs the version that is wanted, or else the latest one if it is newer. Until
/// the last step, nothing has changed.
pub fn update(wanted: Option<&str>, dry_run: bool, cancel: &Cancel) -> Result<Update> {
    let Some(target) = TARGET else {
        return Err(failure(
            ErrorKind::Other,
            "there are releases for Linux on x86-64 and ARM64 only",
            "cargo install drain-cli --locked",
        ));
    };
    let site = std::env::var("DRAIN_BASE_URL").unwrap_or_else(|_| SITE.into());
    let site = site.trim_end_matches('/');
    let path = this_program()?;
    let to = match wanted {
        Some(text) => {
            let version = text.strip_prefix('v').unwrap_or(text);
            if order(version).is_none() {
                let text = format!("{text} is not a version");
                return Err(usage(text, "the form is drain update [X.Y.Z]"));
            }
            version.to_string()
        }
        None => {
            let work = Work::new(&std::env::temp_dir())?;
            let text = fetch_text(&format!("{site}/dl/latest"), &work, cancel)?;
            let text = String::from_utf8_lossy(&text);
            let version = text.trim().trim_start_matches('v').to_string();
            if order(&version).is_none() {
                let text = format!("{site}/dl/latest does not name a version");
                return Err(failure(ErrorKind::Other, &text, ""));
            }
            // Never an older one: that could be a trick, to bring back old errors.
            match order(&version) > order(CURRENT) {
                true => version,
                false => CURRENT.into(),
            }
        }
    };
    let mut update = Update {
        from: CURRENT,
        to,
        path,
        updated: false,
    };
    let dir = update.path.parent().unwrap_or(Path::new("."));
    if !dry_run {
        remove_old(dir);
    }
    if dry_run || !update.available() {
        return Ok(update);
    }

    // In the same directory, so that the last step is only a change of names. If that is
    // not allowed, it is known before the download.
    let work = Work::new(dir)?;
    let name = format!("drain-{}-{target}", update.to);
    let release = format!("{site}/dl/v{}", update.to);
    let sums = match fetch_text(&format!("{release}/SHA256SUMS"), &work, cancel) {
        Err(e) if e.kind == ErrorKind::NotFound => {
            let text = format!("there is no drain {}", update.to);
            let hint = format!("{SITE}/releases/ lists all versions");
            return Err(failure(ErrorKind::NotFound, &text, &hint));
        }
        sums => sums?,
    };
    let signature = match fetch_text(&format!("{release}/SHA256SUMS.sig"), &work, cancel) {
        Err(e) if e.kind == ErrorKind::NotFound => Vec::new(),
        signature => signature?,
    };
    check_signature(KEYS, &sums, &signature, &release)?;
    let archive = format!("{name}.tar.gz");
    let Some(sum) = sum_of(&sums, &archive) else {
        let text = format!("drain {} has no program for {target}", update.to);
        return Err(failure(ErrorKind::NotFound, &text, ""));
    };
    let packed = work.0.join("archive");
    let url = format!("{release}/{archive}");
    fetch(&url, &packed, Some(&sum), cancel)?;

    let new = work.0.join("drain");
    unpack(&packed, &format!("{name}/drain"), &new).map_err(|e| because(e, Path::new(&url)))?;
    copy_mode(&update.path, &new).map_err(|e| because(e, &new))?;
    try_it(&new, &update.to)?;
    if cancel.is_cancelled() {
        return Err(failure(ErrorKind::Cancelled, "stopped", ""));
    }
    // In one step: there is a whole program at any time, also after a power failure.
    fs::rename(&new, &update.path).map_err(|e| because(e, &update.path))?;
    let _ = fs::File::open(dir).and_then(|dir| dir.sync_all());
    update.updated = true;
    Ok(update)
}

/// Where this program is, and not only a link to it.
fn this_program() -> Result<PathBuf> {
    let path = std::env::current_exe().map_err(|e| because(e, Path::new("drain")))?;
    fs::canonicalize(&path).map_err(|e| because(e, &path))
}

/// A directory of our own, which is deleted at the end.
struct Work(PathBuf);

impl Work {
    fn new(parent: &Path) -> Result<Self> {
        let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let nanos = now.map_or(0, |t| t.subsec_nanos());
        let path = parent.join(format!("{WORK}{}-{nanos:x}", std::process::id()));
        #[allow(unused_mut)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails if somebody else has made it.
        builder.create(&path).map_err(|e| because(e, parent))?;
        Ok(Self(path))
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Deletes what updates have left that were killed.
fn remove_old(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let ours = entry.file_name().to_string_lossy().starts_with(WORK);
        let age = || entry.metadata().ok()?.modified().ok()?.elapsed().ok();
        if ours && age().is_some_and(|age| age > Duration::from_secs(3600)) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Downloads a file. With `sum`, it has to have this SHA-256.
fn fetch(url: &str, to: &Path, sum: Option<&str>, cancel: &Cancel) -> Result<()> {
    let mut cfg = dsync::Config::default();
    cfg.retries = 3;
    cfg.options.resume = false;
    if let Some(sum) = sum {
        cfg.set("digest", &format!("sha256:{sum}"))
            .map_err(of_dsync)?;
    }
    let stop = cfg.cancel.clone();
    let result = std::thread::scope(|scope| {
        let work = scope.spawn(|| dsync::sync(url, &to.to_string_lossy(), &cfg));
        while !work.is_finished() {
            if cancel.is_cancelled() {
                stop.cancel();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        work.join()
    });
    let report = result.map_err(|_| failure(ErrorKind::Other, "the download has failed", ""))?;
    match report.map_err(of_dsync)?.failed.first() {
        Some(f) => {
            let text = format!("{url}: {}", f.message);
            Err(failure(f.kind.into(), &text, ""))
        }
        None => Ok(()),
    }
}

fn of_dsync(e: dsync::Error) -> Failure {
    failure(
        e.kind().into(),
        &e.to_string(),
        e.hint().unwrap_or_default(),
    )
}

fn fetch_text(url: &str, work: &Work, cancel: &Cancel) -> Result<Vec<u8>> {
    let path = work.0.join("text");
    fetch(url, &path, None, cancel)?;
    let read = fs::File::open(&path).and_then(|file| {
        let mut data = Vec::new();
        file.take(MOST_TEXT).read_to_end(&mut data)?;
        fs::remove_file(&path)?;
        Ok(data)
    });
    read.map_err(|e| because(e, &path))
}

/// Whether one of `keys` has signed `data`.
fn check_signature(keys: &str, data: &[u8], signature: &[u8], release: &str) -> Result<()> {
    let keys: Vec<_> = keys.lines().filter_map(|line| unhex(line.trim())).collect();
    if keys.is_empty() {
        return Err(failure(
            ErrorKind::Other,
            "this drain was built without a key to check releases with",
            "install it again: https://drain.stegailo.com/docs/getting-started/",
        ));
    }
    let signed = keys.iter().any(|key| {
        let key = ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key);
        key.verify(data, signature).is_ok()
    });
    if signed {
        return Ok(());
    }
    let text = match signature {
        [] => format!("{release} is not signed"),
        _ => format!("{release} has a wrong signature"),
    };
    let hint =
        "nothing was installed; please report this: https://github.com/StegailoDev/drain/issues";
    Err(failure(ErrorKind::Corrupt, &text, hint))
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let mut out = [0; 32];
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// The checksum of the file `name`, from the output of `sha256sum`.
fn sum_of(sums: &[u8], name: &str) -> Option<String> {
    let sums = std::str::from_utf8(sums).ok()?;
    let mut lines = sums.lines().filter_map(|line| line.split_once(' '));
    let (sum, _) = lines.find(|(_, file)| file.trim_start_matches([' ', '*']) == name)?;
    unhex(sum).map(|_| sum.to_string())
}

/// Takes one file out of a .tar.gz.
fn unpack(archive: &Path, name: &str, to: &Path) -> io::Result<()> {
    let file = io::BufReader::new(fs::File::open(archive)?);
    let mut archive = tar::Archive::new(flate2::bufread::GzDecoder::new(file));
    for entry in archive.entries()? {
        let entry = entry?;
        if entry.path()? == Path::new(name) && entry.header().entry_type().is_file() {
            let size = entry.size();
            let mut out = fs::File::create_new(to)?;
            if io::copy(&mut entry.take(MOST_PROGRAM), &mut out)? == size {
                return out.sync_all();
            }
            break;
        }
    }
    let kind = io::ErrorKind::InvalidData;
    Err(io::Error::new(kind, "the archive is not as expected"))
}

/// Runs it, which also shows that it is the right one for this computer.
fn try_it(program: &Path, version: &str) -> Result<()> {
    let run = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .output();
    let works = run.is_ok_and(|run| {
        let text = String::from_utf8_lossy(&run.stdout);
        run.status.success() && text.trim() == format!("drain {version}")
    });
    if !works {
        let text = format!("the downloaded drain {version} does not work here");
        return Err(failure(ErrorKind::Other, &text, "nothing was installed"));
    }
    Ok(())
}

#[cfg(unix)]
fn copy_mode(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = fs::metadata(from)?.permissions().mode() & 0o777;
    fs::set_permissions(to, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn copy_mode(_: &Path, _: &Path) -> io::Result<()> {
    Ok(())
}

/// X.Y.Z, and whether it is a release and not X.Y.Z-rc.1, in the order of time.
fn order(version: &str) -> Option<([u64; 3], bool)> {
    let (numbers, pre) = match version.split_once('-') {
        Some((numbers, pre)) => (numbers, Some(pre)),
        None => (version, None),
    };
    // It becomes a part of addresses and names.
    let allowed = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
    if pre.is_some_and(|pre| pre.is_empty() || !pre.chars().all(allowed)) {
        return None;
    }
    let mut parts = numbers.split('.').map(|n| {
        let digits = n.bytes().all(|b| b.is_ascii_digit());
        n.parse().ok().filter(|_| digits)
    });
    let numbers = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some((numbers, pre.is_none()))
}

fn failure(kind: ErrorKind, message: &str, hint: &str) -> Failure {
    Failure {
        kind,
        ..usage(message, hint)
    }
}

fn because(e: io::Error, path: &Path) -> Failure {
    let (kind, hint) = match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            (ErrorKind::PermissionDenied, "try sudo drain update")
        }
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => (ErrorKind::DiskFull, ""),
        io::ErrorKind::InvalidData => (ErrorKind::Corrupt, ""),
        _ => (ErrorKind::Other, ""),
    };
    failure(kind, &format!("{}: {e}", path.display()), hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn compares_versions() {
        let sorted = ["0.6.0", "0.6.1-rc.1", "0.6.1", "0.6.10", "0.10.0", "1.0.0"];
        assert!(sorted.is_sorted_by_key(|v| order(v).unwrap()));
        assert!(order(CURRENT).is_some());
        for wrong in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "+1.2.3",
            "1.2.3-",
            "1.2.3-../x",
        ] {
            assert_eq!(order(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn believes_only_signatures() {
        let pair = |seed| Ed25519KeyPair::from_seed_unchecked(&[seed; 32]).unwrap();
        let hex = |pair: &Ed25519KeyPair| -> String {
            let key = pair.public_key().as_ref().iter();
            key.map(|b| format!("{b:02x}")).collect()
        };
        let (ours, older, other) = (pair(1), pair(2), pair(3));
        let keys = format!("# comment\n{}\n{}\n", hex(&ours), hex(&older));
        let check = |keys: &str, data: &[u8], signature: &[u8]| {
            let result = check_signature(keys, data, signature, "release");
            result.map_err(|e| e.kind)
        };
        for pair in [&ours, &older] {
            let signature = pair.sign(b"sums");
            assert_eq!(check(&keys, b"sums", signature.as_ref()), Ok(()));
            let changed = check(&keys, b"Sums", signature.as_ref());
            assert_eq!(changed, Err(ErrorKind::Corrupt));
        }
        for wrong in [other.sign(b"sums").as_ref(), b"", b"short"] {
            assert_eq!(check(&keys, b"sums", wrong), Err(ErrorKind::Corrupt));
        }
        let signature = ours.sign(b"sums");
        let without = check("# none", b"sums", signature.as_ref());
        assert_eq!(without, Err(ErrorKind::Other));
    }

    #[test]
    fn finds_checksums() {
        let sum = "0123456789abcdef".repeat(4);
        let sums = format!("{sum}  a.tar.gz\n{sum} *b.tar.gz\nshort  c.tar.gz\n");
        assert_eq!(sum_of(sums.as_bytes(), "a.tar.gz"), Some(sum.clone()));
        assert_eq!(sum_of(sums.as_bytes(), "b.tar.gz"), Some(sum));
        for wrong in ["c.tar.gz", "tar.gz", "a.tar.gz.sha256"] {
            assert_eq!(sum_of(sums.as_bytes(), wrong), None);
        }
    }
}
