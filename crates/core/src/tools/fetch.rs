//! Downloads, by dsync.

use crate::error::{Context, Result, bail};
use crate::event::Ctx;
use crate::place::block_on;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long an index is used before it is fetched again.
const FRESH: Duration = Duration::from_secs(6 * 3600);

/// Fetches a file into `dir`, and compares its SHA-256 if one is given.
pub fn file(url: &str, dir: &Path, sha256: Option<&str>, ctx: &Ctx) -> Result<PathBuf> {
    fs::create_dir_all(dir).context(dir.display())?;
    let name = url.rsplit('/').next().unwrap_or_default();
    if name.is_empty() || !name.is_ascii() {
        bail!(Other, "{url} names no file");
    }
    // Names in repositories contain characters that not all systems allow.
    let safe = |c| {
        if crate::catalog::valid_char(c) {
            c
        } else {
            '_'
        }
    };
    let path = dir.join(name.chars().map(safe).collect::<String>());
    let mut cfg = dsync::Config::default();
    cfg.retries = 3;
    cfg.set("header", "User-Agent: drain")?;
    if let Some(sum) = sha256 {
        cfg.set("digest", &format!("sha256:{sum}"))?;
    }
    let to = path.to_string_lossy();
    let report = block_on(ctx, &cfg.cancel, dsync::sync_async(url, &to, &cfg)).context(url)?;
    if report.errors() > 0 || !path.is_file() {
        bail!(Other, "{url} could not be downloaded");
    }
    Ok(path)
}

/// Fetches a text, or takes it from `cache` if it is not old.
pub fn text(url: &str, cache: &Path, ctx: &Ctx) -> Result<String> {
    let dir = cache.join(&blake3::hash(url.as_bytes()).to_hex()[..16]);
    let path = file_in(&dir);
    let fresh = |path: &PathBuf| {
        let age = fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()?
            .elapsed()
            .ok()?;
        (age < FRESH).then_some(())
    };
    if let Some(path) = path.as_ref().filter(|path| fresh(path).is_some()) {
        return Ok(fs::read_to_string(path)?);
    }
    let _ = fs::remove_dir_all(&dir);
    // Listings of directories have no name of their own.
    let (url, name) = match url.strip_suffix('/') {
        Some(_) => (url, "index.html"),
        None => (url, url.rsplit('/').next().unwrap_or_default()),
    };
    if name == "index.html" {
        fs::create_dir_all(&dir)?;
        let mut cfg = dsync::Config::default();
        cfg.set("header", "User-Agent: drain")?;
        let to = dir.join(name);
        let to_text = to.to_string_lossy();
        block_on(ctx, &cfg.cancel, dsync::sync_async(url, &to_text, &cfg)).context(url)?;
        return Ok(fs::read_to_string(to)?);
    }
    let path = file(url, &dir, None, ctx)?;
    Ok(fs::read_to_string(path)?)
}

fn file_in(dir: &Path) -> Option<PathBuf> {
    Some(fs::read_dir(dir).ok()?.flatten().next()?.path())
}
