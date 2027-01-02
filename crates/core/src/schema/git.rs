//! Earlier versions of files, as Git has them. Nothing here changes a repository.

use super::files::{Files, belongs};
use crate::error::{Context, Result, err};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A file or directory in a repository.
pub struct Tracked {
    /// The directory it is in.
    dir: PathBuf,
    name: String,
}

impl Tracked {
    /// `None` if it is in no repository.
    pub fn new(path: &Path) -> Result<Option<Self>> {
        let path = path.canonicalize().context(path.display())?;
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(None);
        };
        let Some(name) = name.to_str() else {
            return Ok(None);
        };
        let tracked = Self {
            dir: plain(dir),
            name: name.into(),
        };
        let inside = tracked.git(&["rev-parse", "--is-inside-work-tree"])?;
        Ok(inside.map(|_| tracked))
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--literal-pathspecs")
            .arg("-C")
            .arg(&self.dir)
            .args(args);
        // A hook would have those of its own repository.
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
            command.env_remove(name);
        }
        command.stdin(Stdio::null()).stderr(Stdio::piped());
        command
    }

    /// What a command prints, or `None` if it fails.
    fn git(&self, args: &[&str]) -> Result<Option<Vec<u8>>> {
        let output = self.command(args).output().map_err(missing)?;
        Ok(output.status.success().then_some(output.stdout))
    }

    /// The commits that have changed it, the newest first, and the newest one of all.
    pub fn commits(&self) -> Result<Vec<String>> {
        let range = ["log", "--full-history", "--format=%H", "HEAD", "--"];
        let args: Vec<&str> = range.into_iter().chain([self.name.as_str()]).collect();
        let list = self.git(&args)?.unwrap_or_default();
        let list = String::from_utf8_lossy(&list);
        let mut commits = vec!["HEAD".to_string()];
        commits.extend(list.lines().map(str::to_string));
        Ok(commits)
    }

    /// Whether a revision has it.
    pub fn is_in(&self, revision: &str) -> Result<bool> {
        let args = ["ls-tree", "--name-only", revision, "--", &self.name];
        Ok(self.git(&args)?.is_some_and(|found| !found.is_empty()))
    }

    /// Whether there is such a revision.
    pub fn knows(&self, revision: &str) -> Result<bool> {
        if revision.starts_with('-') {
            return Ok(false);
        }
        let commit = format!("{revision}^{{commit}}");
        Ok(self
            .git(&["rev-parse", "--verify", "--quiet", &commit])?
            .is_some())
    }

    /// The files of a schema at a revision. `None` if there were none.
    pub fn files(&self, revision: &str) -> Result<Option<Files>> {
        let args = ["ls-tree", "-r", "-z", revision, "--", &self.name];
        let Some(list) = self.git(&args)? else {
            return Ok(None);
        };
        let list = String::from_utf8_lossy(&list).into_owned();
        let mut wanted: Vec<(String, &str)> = Vec::new();
        for entry in list.split('\0') {
            let Some((about, path)) = entry.split_once('\t') else {
                continue;
            };
            let Some(object) = about.split(' ').nth(2).filter(|_| about.contains(" blob ")) else {
                continue;
            };
            if path == self.name {
                wanted.push((String::new(), object));
            } else if let Some(inside) = path
                .strip_prefix(&self.name)
                .and_then(|p| p.strip_prefix('/'))
                .filter(|p| belongs(p))
            {
                wanted.push((inside.into(), object));
            }
        }
        if wanted.is_empty() {
            return Ok(None);
        }
        let objects: Vec<&str> = wanted.iter().map(|(_, object)| *object).collect();
        let texts = self.objects(&objects)?;
        let names = wanted.into_iter().map(|(path, _)| path);
        Ok(Some(names.zip(texts).collect()))
    }

    /// The contents of many objects, from one process.
    fn objects(&self, objects: &[&str]) -> Result<Vec<String>> {
        let mut command = self.command(&["cat-file", "--batch"]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.stderr(Stdio::null()).spawn().map_err(missing)?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let (Some(mut input), Some(mut output)) = (input, output) else {
            return Err(err!(ToolFailed, "git has no input and output"));
        };
        let mut all = Vec::new();
        let asked = objects.join("\n") + "\n";
        std::thread::scope(|scope| {
            scope.spawn(move || input.write_all(asked.as_bytes()));
            output.read_to_end(&mut all)
        })
        .context("git cat-file")?;
        child.wait().context("git cat-file")?;
        let broken = || err!(ToolFailed, "git cat-file has given something else");
        let mut rest = &all[..];
        let mut texts = Vec::with_capacity(objects.len());
        for _ in objects {
            // `ID blob SIZE`, and the contents in the next line.
            let end = rest.iter().position(|b| *b == b'\n').ok_or_else(broken)?;
            let size = String::from_utf8_lossy(&rest[..end]);
            let size = size.rsplit(' ').next().and_then(|n| n.parse().ok());
            let size: usize = size.ok_or_else(broken)?;
            let text = rest.get(end + 1..end + 1 + size).ok_or_else(broken)?;
            texts.push(String::from_utf8_lossy(text).into_owned());
            rest = rest.get(end + size + 2..).ok_or_else(broken)?;
        }
        Ok(texts)
    }
}

/// Git does not know the long form of paths that Windows gives.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(short) if !short.starts_with("UNC") => short.into(),
        _ => path.into(),
    }
}

fn missing(e: std::io::Error) -> crate::Error {
    let e = err!(ToolMissing, "cannot run git: {e}");
    e.with_hint("--from takes the schema before from a file or a database instead")
}
