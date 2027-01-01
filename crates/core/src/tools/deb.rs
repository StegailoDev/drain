//! Debian packages without Debian: indexes, checked against the `Release` file of
//! their repository, and packages, checked against the index.
//!
//! A program is unpacked together with every library it needs, up to the C library
//! and its loader, so it runs on any Linux. Nothing is installed into the system.

use super::fetch;
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::sys::TempDir;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};

/// One component of a repository.
pub struct Repo {
    pub base: String,
    pub suite: &'static str,
    pub component: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Package {
    pub name: String,
    pub version: String,
    /// Each entry has alternatives.
    pub depends: Vec<Vec<String>>,
    provides: Vec<Vec<String>>,
    file: String,
    sha256: String,
    base: String,
}

pub fn arch() -> Result<(&'static str, &'static str)> {
    match std::env::consts::ARCH {
        "x86_64" => Ok(("amd64", "x86_64-linux-gnu")),
        "aarch64" => Ok(("arm64", "aarch64-linux-gnu")),
        arch => bail!(ToolMissing, "there are no packages for {arch}"),
    }
}

/// Fetches the index of a repository.
pub fn index(repo: &Repo, temp: &Path, cache: &Path, ctx: &Ctx) -> Result<Vec<Package>> {
    let (arch, _) = arch()?;
    let root = format!("{}/dists/{}", repo.base, repo.suite);
    let release = fetch::text(&format!("{root}/Release"), cache, ctx)?;
    let path = format!("{}/binary-{arch}/Packages.gz", repo.component);
    let sum = release_sum(&release, &path)
        .ok_or_else(|| err!(ToolMissing, "{root} has no packages for {arch}"))?;
    let dir = temp.join(format!("index-{}", &sum[..8]));
    let file = fetch::file(&format!("{root}/{path}"), &dir, Some(&sum), ctx)?;
    let text = BufReader::new(flate2::read::MultiGzDecoder::new(fs::File::open(file)?));
    parse(text, &repo.base).context(root)
}

/// The SHA-256 of `path` in a `Release` file.
fn release_sum(release: &str, path: &str) -> Option<String> {
    let sums = release.split_once("\nSHA256:")?.1;
    let lines = sums.lines().skip(1).take_while(|l| l.starts_with(' '));
    let mut words = lines.map(|l| l.split_whitespace().collect::<Vec<_>>());
    let found = words.find(|w| w.len() == 3 && w[2] == path && w[0].len() == 64)?;
    Some(found[0].to_string())
}

fn parse(text: impl BufRead, base: &str) -> Result<Vec<Package>> {
    let mut all = Vec::new();
    let mut package = Package::default();
    // An empty line ends each one, also the last.
    for line in text.lines().chain([Ok(String::new())]) {
        let line = line?;
        if line.is_empty() {
            let done = std::mem::take(&mut package);
            if !done.name.is_empty() && !done.file.is_empty() && done.sha256.len() == 64 {
                all.push(Package {
                    base: base.into(),
                    ..done
                });
            }
            continue;
        }
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        match key {
            "Package" => package.name = value.into(),
            "Version" => package.version = value.into(),
            "Depends" | "Pre-Depends" => package.depends.extend(names(value)),
            "Provides" => package.provides = names(value),
            "Filename" => package.file = value.into(),
            "SHA256" => package.sha256 = value.into(),
            _ => {}
        }
    }
    Ok(all)
}

/// `a (>= 1), b | c:any` has the names `[[a], [b, c]]`.
fn names(list: &str) -> Vec<Vec<String>> {
    let name = |s: &str| {
        let end = s.find([' ', '(', ':']).unwrap_or(s.len());
        s[..end].to_string()
    };
    let entries = list.split(',').map(str::trim).filter(|e| !e.is_empty());
    entries
        .map(|e| e.split('|').map(|s| name(s.trim())).collect())
        .collect()
}

/// `1:18.7-1.pgdg13+2` is of the version `18.7`.
pub fn upstream(version: &str) -> &str {
    let version = version.split_once(':').map_or(version, |(_, v)| v);
    version.rsplit_once('-').map_or(version, |(v, _)| v)
}

pub fn newest<'a>(all: &'a [Package], name: &str) -> Option<&'a Package> {
    let named = all.iter().filter(|p| p.name == name);
    named.max_by(|a, b| compare(&a.version, &b.version))
}

/// The order of versions in Debian: `~` is before the end, letters are before
/// everything else, and numbers are compared as such.
fn compare(a: &str, b: &str) -> Ordering {
    fn parts(v: &str) -> (u64, &str, &str) {
        let (epoch, rest) = v.split_once(':').unwrap_or(("0", v));
        let (version, revision) = rest.rsplit_once('-').unwrap_or((rest, "0"));
        (epoch.parse().unwrap_or(0), version, revision)
    }
    fn weight(c: Option<&u8>) -> i32 {
        match c {
            None => 0,
            Some(b'~') => -1,
            Some(c) if c.is_ascii_digit() => 0,
            Some(c) if c.is_ascii_alphabetic() => i32::from(*c),
            Some(c) => i32::from(*c) + 256,
        }
    }
    fn number(v: &mut &[u8]) -> u64 {
        let mut n = 0u64;
        while let Some(d) = v.first().filter(|c| c.is_ascii_digit()) {
            n = n.saturating_mul(10).saturating_add(u64::from(d - b'0'));
            *v = &v[1..];
        }
        n
    }
    fn part(a: &str, b: &str) -> Ordering {
        let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
        while !a.is_empty() || !b.is_empty() {
            let word = |v: &[u8]| v.first().is_some_and(|c| !c.is_ascii_digit());
            while word(a) || word(b) {
                match weight(a.first()).cmp(&weight(b.first())) {
                    Ordering::Equal => (a, b) = (&a[1..], &b[1..]),
                    other => return other,
                }
            }
            match number(&mut a).cmp(&number(&mut b)) {
                Ordering::Equal => {}
                other => return other,
            }
        }
        Ordering::Equal
    }
    let (a, b) = (parts(a), parts(b));
    let version = || part(a.1, b.1).then_with(|| part(a.2, b.2));
    a.0.cmp(&b.0).then_with(version)
}

/// `roots`, and all libraries that they need.
pub fn closure(roots: Vec<Package>, all: &[Package]) -> Result<Vec<Package>> {
    let mut by_name: HashMap<&str, &Package> = HashMap::new();
    for package in all {
        let best = by_name.entry(&package.name).or_insert(package);
        if compare(&package.version, &best.version).is_gt() {
            *best = package;
        }
    }
    let mut provided: HashMap<&str, &str> = HashMap::new();
    for package in all {
        for name in package.provides.iter().flatten() {
            provided.entry(name).or_insert(&package.name);
        }
    }
    let library = |name: &str| {
        (name.starts_with("lib") || name.starts_with("zlib")) && !name.ends_with("-perl")
    };
    let mut seen: HashSet<String> = roots.iter().map(|p| p.name.clone()).collect();
    let mut found = roots;
    let mut next = 0;
    while next < found.len() {
        for alternatives in found[next].depends.clone() {
            if !alternatives.iter().any(|a| library(a))
                || alternatives.iter().any(|a| seen.contains(a))
            {
                continue;
            }
            let real = |name: &String| {
                let direct = by_name.get(name.as_str());
                direct
                    .or_else(|| by_name.get(provided.get(name.as_str())?))
                    .copied()
            };
            let Some(package) = alternatives.iter().find_map(real) else {
                bail!(ToolMissing, "there is no package {}", alternatives[0]);
            };
            if seen.insert(package.name.clone()) {
                found.push(package.clone());
            }
        }
        next += 1;
        if found.len() > 150 {
            bail!(ToolMissing, "{} needs too many packages", found[0].name);
        }
    }
    Ok(found)
}

/// Downloads packages, unpacks them into `store/NAME`, and makes their programs
/// usable in `store/NAME/bin`.
pub fn install(
    packages: &[Package],
    archive: Option<(&str, &str)>,
    store: &Path,
    name: &str,
    ctx: &Ctx,
) -> Result<PathBuf> {
    fs::create_dir_all(store).context(store.display())?;
    let temp = TempDir::new(Some(store))?;
    let tree = temp.join("tree");
    for package in packages {
        let url = format!("{}/{}", package.base, package.file);
        let file = fetch::file(&url, &temp.join("deb"), Some(&package.sha256), ctx)?;
        unpack_deb(&fs::read(&file)?, &tree).context(&package.name)?;
        fs::remove_file(file)?;
    }
    if let Some((url, sum)) = archive {
        let file = fetch::file(url, &temp.join("tgz"), Some(sum), ctx)?;
        let data = flate2::read::MultiGzDecoder::new(fs::File::open(file)?);
        // Without its own directory, as if it were a package.
        unpack(data, &tree.join("usr"), 1).context(url)?;
    }
    wrap_programs(&tree)?;
    let dir = store.join(name);
    if let Err(e) = fs::rename(&tree, &dir) {
        // Somebody else was faster.
        if !dir.join("bin").is_dir() {
            return Err(e).context(dir.display());
        }
    }
    Ok(dir)
}

/// The files of a package are in an archive in an archive.
fn unpack_deb(deb: &[u8], tree: &Path) -> Result<()> {
    let damaged = || err!(Corrupt, "it is no Debian package");
    let mut rest = deb.strip_prefix(b"!<arch>\n").ok_or_else(damaged)?;
    while rest.len() >= 60 {
        let field = |range| {
            std::str::from_utf8(&rest[range])
                .map(str::trim)
                .map_err(|_| damaged())
        };
        let name = field(0..16)?.trim_end_matches('/');
        let size: usize = field(48..58)?.parse().map_err(|_| damaged())?;
        let data = rest.get(60..60 + size).ok_or_else(damaged)?;
        match name {
            "data.tar" => return unpack(data, tree, 0),
            "data.tar.gz" => return unpack(flate2::read::GzDecoder::new(data), tree, 0),
            "data.tar.zst" => return unpack(zstd::stream::read::Decoder::new(data)?, tree, 0),
            "data.tar.xz" => {
                let mut out = Vec::new();
                lzma_rs::xz_decompress(&mut &*data, &mut out)
                    .map_err(|e| err!(Corrupt, "{e:?}"))?;
                return unpack(&out[..], tree, 0);
            }
            _ => rest = rest.get(60 + size + size % 2..).unwrap_or_default(),
        }
    }
    Err(damaged())
}

/// Unpacks programs, libraries and their licenses, and leaves out the rest.
fn unpack(data: impl Read, tree: &Path, strip: usize) -> Result<()> {
    let mut archive = tar::Archive::new(data);
    archive.set_preserve_permissions(false);
    archive.set_overwrite(true);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let parts: Vec<_> = path
            .components()
            .filter(|c| *c != Component::CurDir)
            .collect();
        if parts.iter().any(|c| !matches!(c, Component::Normal(_))) {
            bail!(Corrupt, "there is a file with the path {}", path.display());
        }
        let path: PathBuf = parts.into_iter().skip(strip).collect();
        let kind = entry.header().entry_type();
        let needed = ["usr/bin", "usr/lib", "usr/lib64", "lib", "lib64", "bin"];
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let is_license = ["copyright", "LICENSE", "THIRD-PARTY"]
            .iter()
            .any(|start| name.starts_with(start));
        if kind.is_dir()
            || !(is_license || needed.iter().any(|dir| path.starts_with(dir)))
            || path.components().any(|c| c.as_os_str() == "gconv")
        {
            continue;
        }
        let target = tree.join(&path);
        let parent = target.parent().unwrap_or(tree);
        fs::create_dir_all(parent)?;
        if kind.is_symlink() {
            let Some(link) = entry.link_name()? else {
                continue;
            };
            // Only links to a file next to them are needed, `libz.so.1 -> libz.so.1.3`.
            if link.components().count() == 1 {
                #[cfg(unix)]
                {
                    let _ = fs::remove_file(&target);
                    std::os::unix::fs::symlink(link, &target)?;
                }
            }
        } else if kind.is_file() {
            entry.unpack(&target)?;
        }
    }
    Ok(())
}

/// Writes a script for every program, which starts it with its own C library.
fn wrap_programs(tree: &Path) -> Result<()> {
    let mut libraries = BTreeMap::new();
    let mut programs = Vec::new();
    let mut loader = None;
    let mut plugins = None;
    let mut dirs = vec![tree.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            let relative = path
                .strip_prefix(tree)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                if relative.ends_with("libmariadb19/plugin")
                    || relative.ends_with("libmariadb3/plugin")
                {
                    plugins = Some(relative);
                }
                dirs.push(path);
            } else if name.starts_with("ld-linux") && meta.is_file() {
                loader = Some(relative);
            } else if name.contains(".so.") {
                let parent = relative.rsplit_once('/').map_or("", |(dir, _)| dir);
                libraries.insert(parent.to_string(), ());
            } else if dir.ends_with("bin") && meta.is_file() && is_program(&path) {
                programs.push((name, relative));
            }
        }
    }
    let Some(loader) = loader else {
        bail!(ToolMissing, "the packages have no loader");
    };
    let path: Vec<String> = libraries.keys().map(|dir| format!("$d/{dir}")).collect();
    let path = path.join(":");
    let plugins = plugins.map_or(String::new(), |dir| {
        format!("export MARIADB_PLUGIN_DIR=\"$d/{dir}\"\n")
    });
    let bin = tree.join("bin");
    fs::create_dir_all(&bin)?;
    for (name, relative) in programs {
        let script = format!(
            "#!/bin/sh\nd=${{0%/*}}/..\n{plugins}exec \"$d/{loader}\" --library-path \"{path}\" --argv0 \"$0\" \"$d/{relative}\" \"$@\"\n"
        );
        let file = bin.join(name);
        // It may be the program itself, if packages still have a `/bin`.
        if file.exists() {
            continue;
        }
        fs::write(&file, script)?;
        #[cfg(unix)]
        for file in [&file, &tree.join(&loader)] {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(file, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

fn is_program(path: &Path) -> bool {
    let mut magic = [0; 4];
    let file = fs::File::open(path);
    file.is_ok_and(|mut f| f.read_exact(&mut magic).is_ok()) && &magic == b"\x7fELF"
}

#[cfg(test)]
mod tests {
    use super::*;

    const INDEX: &str = "\
Package: postgresql-client-18
Version: 18.7-1.pgdg13+2
Depends: libpq5 (>= 18.7), perl:any, libssl3 | libssl1.1, zlib1g (>= 1:1.1.4)
Filename: pool/a.deb
SHA256: 0123456789012345678901234567890123456789012345678901234567890123

Package: libpq5
Version: 18.6-1
Filename: pool/old.deb
SHA256: 0123456789012345678901234567890123456789012345678901234567890123

Package: libpq5
Version: 18.10-1
Filename: pool/new.deb
SHA256: 0123456789012345678901234567890123456789012345678901234567890123
Description: a library
 with a second line: yes

Package: libssl3t64
Version: 3
Provides: libssl3 (= 3)
Filename: pool/ssl.deb
SHA256: 0123456789012345678901234567890123456789012345678901234567890123

Package: zlib1g
Version: 1
Filename: pool/z.deb
SHA256: 0123456789012345678901234567890123456789012345678901234567890123
";

    #[test]
    fn finds_all_libraries() {
        let all = parse(INDEX.as_bytes(), "https://x").unwrap();
        assert_eq!(all.len(), 5);
        let root = newest(&all, "postgresql-client-18").unwrap().clone();
        assert_eq!(upstream(&root.version), "18.7");
        let found = closure(vec![root], &all).unwrap();
        let files: Vec<_> = found.iter().map(|p| p.file.as_str()).collect();
        assert_eq!(
            files,
            ["pool/a.deb", "pool/new.deb", "pool/ssl.deb", "pool/z.deb"]
        );
    }

    #[test]
    fn order() {
        for (a, b) in [
            ("1.0~rc1-1", "1.0-1"),
            ("1.9-1", "1.10-1"),
            ("9:1", "10:0"),
            ("1.0-1", "1.0-1+b1"),
            ("18.6-1.pgdg13+2", "18.7-1.pgdg13+1"),
            ("1.0a", "1.0+"),
        ] {
            assert_eq!(compare(a, b), Ordering::Less, "{a} {b}");
            assert_eq!(compare(b, a), Ordering::Greater, "{b} {a}");
        }
        assert_eq!(compare("1.0-1", "1.0-1"), Ordering::Equal);
    }

    #[test]
    fn sums() {
        let sum = "ab".repeat(32);
        let text = format!(
            "Suite: x\nMD5Sum:\n 00 1 main/p\nSHA256:\n {sum} 12 main/p\nEnd: 1\n {sum} 1 other\n"
        );
        assert_eq!(release_sum(&text, "main/p"), Some(sum));
        assert_eq!(release_sum(&text, "other"), None);
    }
}
