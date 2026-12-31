//! Compiles the client programs from source.

use super::{Version, Wanted, fetch, run};
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::source::Kind;
use crate::sys::TempDir;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn build(
    wanted: &Wanted,
    pinned: Option<&Version>,
    store: &Path,
    kind: &str,
    ctx: &Ctx,
) -> Result<PathBuf> {
    if cfg!(windows) {
        bail!(
            ToolMissing,
            "drain compiles programs only on Linux and macOS"
        );
    }
    match wanted.kind {
        Kind::Postgres | Kind::Mariadb => {}
        kind => bail!(ToolMissing, "{kind} is not compiled by drain"),
    }
    run::exists("make")?;
    if ["cc", "gcc", "clang"]
        .iter()
        .all(|cc| run::exists(cc).is_err())
    {
        bail!(ToolMissing, "there is no C compiler");
    }
    fs::create_dir_all(store).context(store.display())?;
    let temp = TempDir::new(Some(store))?;
    let cache = store.join("index");
    let version = pinned.or(wanted.server.as_ref());
    let (version, url, sum) = match wanted.kind {
        Kind::Postgres => postgres_source(version, pinned.is_some(), &cache, ctx)?,
        _ => {
            run::exists("cmake")?;
            mariadb_source(version, &cache, ctx)?
        }
    };
    ctx.warn(format!(
        "compiling the programs of {} {version}, which takes some minutes",
        wanted.kind
    ));
    let file = fetch::file(&url, temp.path(), Some(&sum), ctx)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(&file)?));
    archive.unpack(temp.join("src")).context(&url)?;
    let source = fs::read_dir(temp.join("src"))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .ok_or_else(|| err!(Corrupt, "{url} is empty"))?;

    // Programs know where their libraries are, so they cannot be moved later.
    let target = store.join(format!("{kind}{version}"));
    let done = match wanted.kind {
        Kind::Postgres => build_postgres(&source, &target, ctx),
        _ => build_mariadb(&source, &target, ctx),
    };
    if done.is_err() {
        let _ = fs::remove_dir_all(&target);
    }
    done.map(|()| target)
}

fn jobs() -> String {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    format!("-j{threads}")
}

fn postgres_source(
    version: Option<&Version>,
    exact: bool,
    cache: &Path,
    ctx: &Ctx,
) -> Result<(Version, String, String)> {
    let base = "https://ftp.postgresql.org/pub/source/";
    let list = fetch::text(base, cache, ctx)?;
    let versions = list.split("href=\"v").skip(1).filter_map(|rest| {
        let name = rest.split(['/', '"']).next()?;
        let numbers = name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
        numbers.then(|| Version::find(name)).flatten()
    });
    let fits = |v: &Version| match version {
        Some(wanted) if exact => v.starts_with(wanted),
        Some(wanted) => v.major() >= wanted.major(),
        None => true,
    };
    let mut versions: Vec<Version> = versions.filter(fits).collect();
    versions.sort();
    // Of the lowest version that fits, the newest release.
    let lowest = match version {
        Some(_) => versions.first().map(Version::major),
        None => versions.last().map(Version::major),
    };
    let best = versions.into_iter().rfind(|v| Some(v.major()) == lowest);
    let v = best.ok_or_else(|| err!(ToolMissing, "postgresql.org has no version that fits"))?;
    let url = format!("{base}v{v}/postgresql-{v}.tar.gz");
    let sum = fetch::text(&format!("{url}.sha256"), cache, ctx)?;
    let sum = sum
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_string();
    if sum.len() != 64 {
        bail!(Corrupt, "{url}.sha256 has no checksum");
    }
    Ok((v, url, sum))
}

fn build_postgres(source: &Path, target: &Path, ctx: &Ctx) -> Result<()> {
    let configure = |more: &[&str]| {
        let mut c = Command::new("./configure");
        c.arg(format!("--prefix={}", target.display()));
        c.args(["--without-readline", "--without-zlib"]).args(more);
        // Only newer versions know it.
        if fs::read_to_string(source.join("configure")).is_ok_and(|s| s.contains("--without-icu")) {
            c.arg("--without-icu");
        }
        run::run(c.current_dir(source).env("CFLAGS", "-O2"), ctx)
    };
    if configure(&["--with-openssl"]).is_err() {
        ctx.check()?;
        configure(&[])?;
        ctx.warn("compiling without TLS, as the headers of OpenSSL are missing");
    }
    for dir in [
        "src/interfaces/libpq",
        "src/bin/pg_dump",
        "src/bin/psql",
        "src/bin/pg_basebackup",
    ] {
        let mut make = Command::new("make");
        make.args([&jobs(), "-C", dir, "install"]);
        run::run(make.current_dir(source), ctx)?;
    }
    Ok(())
}

fn mariadb_source(
    version: Option<&Version>,
    cache: &Path,
    ctx: &Ctx,
) -> Result<(Version, String, String)> {
    let (a, b) = version.map_or((11, 8), Version::series);
    let api = format!("https://downloads.mariadb.org/rest-api/mariadb/{a}.{b}");
    let releases = fetch::text(&api, cache, ctx)?;
    let releases: serde_json::Value =
        serde_json::from_str(&releases).map_err(|e| err!(Corrupt, "{api}: {e}"))?;
    let all = releases["releases"].as_object().into_iter().flatten();
    let best = all.filter_map(|(name, _)| Version::find(name)).max();
    let v = best.ok_or_else(|| err!(ToolMissing, "mariadb.org has no version {a}.{b}"))?;
    let base = format!("https://archive.mariadb.org/mariadb-{v}/source");
    let name = format!("mariadb-{v}.tar.gz");
    let sums = fetch::text(&format!("{base}/sha256sums.txt"), cache, ctx)?;
    let sum = sums.lines().find(|l| l.ends_with(&name));
    let sum = sum.and_then(|l| l.split_whitespace().next());
    let sum = sum
        .filter(|s| s.len() == 64)
        .ok_or_else(|| err!(Corrupt, "{base} has no checksum"))?;
    Ok((v, format!("{base}/{name}"), sum.into()))
}

fn build_mariadb(source: &Path, target: &Path, ctx: &Ctx) -> Result<()> {
    let mut cmake = Command::new("cmake");
    cmake.args([
        "-S",
        ".",
        "-B",
        "out",
        "-DWITHOUT_SERVER=ON",
        "-DCMAKE_BUILD_TYPE=Release",
    ]);
    cmake.arg("-DWITH_UNIT_TESTS=OFF");
    cmake.arg(format!("-DCMAKE_INSTALL_PREFIX={}", target.display()));
    run::run(cmake.current_dir(source), ctx)?;
    // Only these: some of the other parts need the server.
    let programs = ["mariadb", "mariadb-dump"];
    let logins = ["client_ed25519", "caching_sha2_password", "dialog"];
    let mut make = Command::new("cmake");
    make.args(["--build", "out", &jobs(), "--target"]);
    make.args(programs).args(logins);
    run::run(make.current_dir(source), ctx)?;
    // Where the programs look for them.
    let (bin, plugins) = (target.join("bin"), target.join("lib/plugin"));
    let copy = |from: PathBuf, to: PathBuf| fs::copy(&from, to).context(from.display());
    fs::create_dir_all(&bin).context(bin.display())?;
    fs::create_dir_all(&plugins).context(plugins.display())?;
    for name in programs {
        copy(source.join("out/client").join(name), bin.join(name))?;
    }
    for name in logins.map(|name| format!("{name}.so")) {
        copy(
            source.join("out/libmariadb").join(&name),
            plugins.join(name),
        )?;
    }
    Ok(())
}
