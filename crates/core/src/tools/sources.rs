//! Where the makers of the databases publish their programs.

use super::deb::{Package, Repo, arch, closure, index, install, newest, upstream};
use super::{Version, Wanted, fetch};
use crate::error::{Result, bail, err};
use crate::event::Ctx;
use crate::source::Kind;
use crate::sys::TempDir;
use std::path::{Path, PathBuf};

/// The release whose libraries all programs get.
const DEBIAN: &str = "trixie";

fn repo(base: impl Into<String>, suite: &'static str, component: impl Into<String>) -> Repo {
    Repo {
        base: base.into(),
        suite,
        component: component.into(),
    }
}

/// Gets the programs that fit best into a directory of their own below `store`.
pub fn download(
    wanted: &Wanted,
    pinned: Option<&Version>,
    store: &Path,
    kind: &str,
    ctx: &Ctx,
) -> Result<PathBuf> {
    if !cfg!(target_os = "linux") {
        bail!(ToolMissing, "drain downloads programs only on Linux");
    }
    arch()?;
    std::fs::create_dir_all(store)?;
    let temp = TempDir::new(Some(store))?;
    let cache = store.join("index");
    let version = pinned.or(wanted.server.as_ref());
    ctx.info(format!("downloading {}", wanted.programs[0]));
    let get = |repo: &Repo| index(repo, temp.path(), &cache, ctx);

    let mut archive = None;
    let (roots, mut all) = match wanted.kind {
        Kind::Postgres => {
            let base = "https://apt.postgresql.org/pub/repos/apt";
            let all = get(&repo(base, "trixie-pgdg", "main"))?;
            let major = |p: &Package| {
                p.name
                    .strip_prefix("postgresql-client-")?
                    .parse::<u32>()
                    .ok()
            };
            // Those that are not out yet have a `~`.
            let ready = all.iter().filter(|p| !p.version.contains('~'));
            let majors = ready.filter_map(major);
            let best = match (pinned, version) {
                (Some(v), _) => majors.filter(|m| *m == v.major()).max(),
                (None, Some(v)) => majors.filter(|m| *m >= v.major()).min(),
                _ => majors.max(),
            };
            let Some(best) = best else {
                bail!(ToolMissing, "apt.postgresql.org has no version that fits");
            };
            (vec![format!("postgresql-client-{best}")], all)
        }
        Kind::Mysql => {
            let component = match version.map(Version::series) {
                Some(v) if v <= (8, 4) => "mysql-8.4-lts",
                Some(v) if v <= (9, 7) => "mysql-9.7-lts",
                Some(_) => "mysql-innovation",
                None => "mysql-8.4-lts",
            };
            let all = get(&repo(
                "https://repo.mysql.com/apt/debian",
                DEBIAN,
                component,
            ))?;
            let roots = ["mysql-community-client", "mysql-community-client-core"];
            (roots.map(String::from).to_vec(), all)
        }
        Kind::Mariadb => {
            // A series of long-term support serves all that are older.
            const LONG_TERM: (u32, u32) = (11, 8);
            let from = |(a, b): (u32, u32)| {
                get(&repo(
                    format!("https://deb.mariadb.org/{a}.{b}/debian"),
                    DEBIAN,
                    "main",
                ))
            };
            let series = version.map_or(LONG_TERM, Version::series);
            let all = match from(series) {
                Err(_) if series < LONG_TERM && pinned.is_none() => from(LONG_TERM)?,
                found => found?,
            };
            let roots = ["mariadb-client", "mariadb-client-core"];
            (roots.map(String::from).to_vec(), all)
        }
        Kind::Mongodb => {
            let url = "https://downloads.mongodb.org/tools/db/full.json";
            archive = Some(mongo(&fetch::text(url, &cache, ctx)?, wanted, pinned)?);
            let roots = ["libc6", "libgssapi-krb5-2", "libssl3t64", "zlib1g"];
            (roots.map(String::from).to_vec(), Vec::new())
        }
        kind => bail!(ToolMissing, "{kind} needs no programs"),
    };
    all.extend(get(&repo("https://deb.debian.org/debian", DEBIAN, "main"))?);
    let mut packages = Vec::new();
    for name in &roots {
        let package =
            newest(&all, name).ok_or_else(|| err!(ToolMissing, "there is no package {name}"))?;
        packages.push(package.clone());
    }
    let version = match &archive {
        Some((_, _, version)) => version.clone(),
        None => upstream(&packages[0].version).into(),
    };
    let packages = closure(packages, &all)?;
    drop(all);
    let archive = archive
        .as_ref()
        .map(|(url, sum, _)| (url.as_str(), sum.as_str()));
    // `1:11.8.10+maria~deb13`
    let safe = version.replace(|c| !crate::catalog::valid_char(c), "_");
    install(&packages, archive, store, &format!("{kind}{safe}"), ctx)
}

/// Address, SHA-256 and version of the newest Database Tools.
fn mongo(
    feed: &str,
    wanted: &Wanted,
    pinned: Option<&Version>,
) -> Result<(String, String, String)> {
    let feed: serde_json::Value =
        serde_json::from_str(feed).map_err(|e| err!(Corrupt, "the list of MongoDB: {e}"))?;
    // They run with newer libraries too.
    let builds: &[(&str, &str)] = match std::env::consts::ARCH {
        "aarch64" => &[("ubuntu2404", "arm64"), ("ubuntu2204", "arm64")],
        _ => &[("debian13", "x86_64"), ("debian12", "x86_64")],
    };
    let mut best: Option<(Version, String, String)> = None;
    for entry in feed["versions"].as_array().into_iter().flatten() {
        let text = entry["version"].as_str().unwrap_or_default();
        let Some(version) = Version::find(text) else {
            continue;
        };
        // Trial versions have letters.
        if text.contains(|c: char| c.is_ascii_alphabetic())
            || match pinned {
                Some(pinned) => !version.starts_with(pinned),
                None => wanted.rank(&version).is_none(),
            }
        {
            continue;
        }
        let downloads = || entry["downloads"].as_array().into_iter().flatten();
        let build = builds.iter().find_map(|(name, arch)| {
            downloads().find(|d| d["name"] == *name && d["arch"] == *arch)
        });
        let archive = build.map(|d| &d["archive"]);
        let Some(archive) = archive else { continue };
        if let (Some(url), Some(sum)) = (archive["url"].as_str(), archive["sha256"].as_str())
            && best.as_ref().is_none_or(|(v, ..)| version > *v)
        {
            best = Some((version, url.to_string(), sum.to_string()));
        }
    }
    let (version, url, sum) =
        best.ok_or_else(|| err!(ToolMissing, "mongodb.org has no version that fits"))?;
    if !url.starts_with("https://fastdl.mongodb.org/") {
        bail!(Corrupt, "the list of MongoDB names the address {url}");
    }
    Ok((url, sum, version.to_string()))
}
