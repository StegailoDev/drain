//! `drain schema derive-steps`: finds the two states that a step is between, and writes
//! its file.

use super::Schema;
use super::drn::Scope;
use super::files::{self, Files};
use super::git::Tracked;
use super::jobs::{Loaded, load, shown, write};
use super::steps::{self, Step};
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::settings::{Secret, Settings};
use std::fs;
use std::path::{Path, PathBuf};

/// What [`derive_steps`](crate::derive_steps) has done.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Derived {
    /// The step. `None` if the schema is what it was.
    pub file: Option<PathBuf>,
    /// What is in the file, or would be.
    pub text: String,
    /// The first letters of the fingerprints before and after.
    pub from: String,
    pub to: String,
    /// What a person has to answer, each with the table and column it is about.
    pub questions: Vec<String>,
    /// The file was not so before. With [`Settings::check`] and [`Settings::dry_run`], it
    /// still is not.
    pub changed: bool,
}

impl Derived {
    /// There is a step for each change, and no question is open.
    pub fn is_done(&self) -> bool {
        !self.changed && self.questions.is_empty()
    }
}

pub(crate) struct Known {
    pub number: u32,
    pub path: PathBuf,
    pub text: String,
    pub step: Step,
}

/// `schema/` or `schema.drn`, whatever there is.
pub fn default_path() -> Result<PathBuf> {
    let (dir, file) = (Path::new("schema"), Path::new("schema.drn"));
    match (dir.is_dir(), file.is_file()) {
        (true, true) => {
            let e = err!(
                Conflict,
                "there is a directory schema and a file schema.drn"
            );
            Err(e.with_hint("--schema says which of them it is"))
        }
        (true, false) => Ok(dir.into()),
        _ => Ok(file.into()),
    }
}

/// The steps in a directory, in their order.
pub(crate) fn read_steps(dir: &Path, scope: &Scope) -> Result<Vec<Known>> {
    let mut steps: Vec<Known> = Vec::new();
    if !dir.exists() {
        return Ok(steps);
    }
    for entry in fs::read_dir(dir).context(dir.display())? {
        let path = entry.context(dir.display())?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !name.ends_with(".drn") || name.starts_with('.') {
            continue;
        }
        let digits = name.split(|c: char| !c.is_ascii_digit()).next();
        let Some(number) = digits.and_then(|n| n.parse().ok()) else {
            bail!(
                Syntax,
                "{}: the name of a step begins with its number, as in 0001-start.drn",
                path.display()
            );
        };
        let text = fs::read_to_string(&path).context(path.display())?;
        let step = Step::parse(&shown(&path), &text, scope)?;
        steps.push(Known {
            number,
            path,
            text,
            step,
        });
    }
    steps.sort_by(|a, b| (a.number, &a.path).cmp(&(b.number, &b.path)));
    for pair in steps.windows(2) {
        if pair[0].number == pair[1].number {
            let e = err!(
                Conflict,
                "{} and {} have the same number",
                shown(&pair[0].path),
                shown(&pair[1].path)
            );
            return Err(e.with_hint(
                "give the one that comes later the next number, and derive the steps again",
            ));
        }
    }
    // Only the last one can be made anew: databases may have gone through the others.
    for pair in steps.windows(2).rev().skip(1) {
        if pair[0].step.to != pair[1].step.from {
            bail!(
                Conflict,
                "{} begins at {}, but the step before it ends at {}",
                shown(&pair[1].path),
                pair[1].step.from,
                pair[0].step.to
            );
        }
    }
    Ok(steps)
}

fn parse_old(files: &Files) -> Result<Schema> {
    Ok(files::parse(files)?.schema)
}

/// The state with such a fingerprint, from the history of the files.
fn find(mark: &str, tracked: Option<&Tracked>, ctx: &Ctx) -> Result<Schema> {
    let is = |s: &Schema| steps::mark(&s.fingerprint()) == mark;
    let empty = Schema::default();
    if is(&empty) {
        return Ok(empty);
    }
    if let Some(tracked) = tracked {
        for commit in tracked.commits()? {
            ctx.check()?;
            // What cannot be read any more is not what is looked for.
            if let Some(files) = tracked.files(&commit)?
                && let Ok(schema) = parse_old(&files)
                && is(&schema)
            {
                return Ok(schema);
            }
        }
    }
    let e = err!(
        NotFound,
        "the last step is about the schema {mark}, and Git has none such"
    );
    Err(e.with_hint("--from says where it is: a revision, a file, an archive or a database"))
}

/// What somebody has said the schema was: a revision, or anything else that has one.
fn given(from: &Secret, tracked: Option<&Tracked>, s: &Settings, ctx: &Ctx) -> Result<Schema> {
    let text = from.expose();
    if let Some(tracked) = tracked
        && !Path::new(text).exists()
        && tracked.knows(text)?
    {
        let files = tracked.files(text)?;
        let files = files.ok_or_else(|| err!(NotFound, "{text} has no such schema"))?;
        return parse_old(&files).context(text);
    }
    let Loaded { schema, .. } = load(from, s, ctx)?;
    Ok(schema)
}

pub fn derive_steps(settings: &Settings, ctx: &Ctx) -> Result<Derived> {
    let path = match &settings.schema {
        Some(path) => path.clone(),
        None => default_path()?,
    };
    if !path.exists() {
        let e = err!(NotFound, "{}: there is no such schema", path.display());
        return Err(e.with_hint("drain init writes the one of a database"));
    }
    let now = files::parse_at(&path, &files::from_disk(&path)?)?;
    let new = now.schema;
    let scope = Scope::of(&new, &now.scopes[0].aliases);
    let dir = match &settings.steps {
        Some(dir) => dir.clone(),
        None => path.with_file_name("steps"),
    };
    let mut known = read_steps(&dir, &scope)?;
    let to = new.fingerprint();
    let to = steps::mark(&to);
    let tracked = Tracked::new(&path)?;
    let committed = match known.last() {
        Some(last) => match Tracked::new(&last.path)? {
            Some(file) => file.is_in("HEAD")?,
            None => false,
        },
        None => false,
    };
    let before = known.len().checked_sub(2).map(|i| known[i].step.to.clone());
    let named = settings.name.as_ref();
    // The step that is made again, and the state it begins at.
    let (again, old) = match known.last() {
        None => {
            let old = match &settings.from {
                Some(from) => given(from, tracked.as_ref(), settings, ctx)?,
                None => first(&path, tracked.as_ref())?,
            };
            (false, old)
        }
        Some(last) => {
            let (from, end) = (&last.step.from, &last.step.to);
            let more = named.is_some_and(|name| *name != last.step.name);
            let moved = before.as_ref().is_some_and(|b| b != from);
            let again = moved
                || if end == to {
                    !(committed && more)
                } else {
                    !committed
                };
            let wanted = match &before {
                Some(before) if moved => before,
                _ if again => from,
                _ => end,
            };
            match &settings.from {
                None => (again, find(wanted, tracked.as_ref(), ctx)?),
                Some(given_from) => {
                    let old = given(given_from, tracked.as_ref(), settings, ctx)?;
                    let fingerprint = old.fingerprint();
                    let mark = steps::mark(&fingerprint);
                    if mark != end && mark != from && mark != wanted {
                        let e = err!(
                            Conflict,
                            "{} leads from {from} to {end}, but --from is {mark}",
                            shown(&last.path)
                        );
                        return Err(e.with_hint("a step begins where the one before it ends"));
                    }
                    (mark == wanted && again || mark != end, old)
                }
            }
        }
    };
    let last = known.pop();
    let (number, last) = match last {
        Some(last) if again => (last.number, Some(last)),
        Some(last) => (last.number + 1, None),
        None => (1, None),
    };
    let same = steps::mark(&old.fingerprint()) == to;
    if same && last.is_none() && named.is_none() {
        return Ok(Derived {
            file: None,
            text: String::new(),
            from: to.into(),
            to: to.into(),
            questions: Vec::new(),
            changed: false,
        });
    }
    let mut so_far = last.as_ref().map(|l| l.step.clone()).unwrap_or_default();
    match named {
        Some(name) => so_far.name = name.clone(),
        None if so_far.name.is_empty() => so_far.name = steps::name_of(&old, &new),
        None => {}
    }
    let (step, left) = steps::derive(&old, &new, &scope, &so_far);
    if !left.is_empty() {
        ctx.warn(format!(
            "the schema has changed, and this means nothing any more: {}",
            left.join("; ")
        ));
    }
    let questions = step.open(&scope);
    let (file, mut text) = match &last {
        Some(last) if last.step.name == step.name => (last.path.clone(), step.print(&scope)),
        _ => {
            let file = format!("{number:04}-{}.drn", step.name);
            (dir.join(file), step.print(&scope))
        }
    };
    // Spaces are no difference, and how somebody has set them is how they stay.
    let changed = match &last {
        Some(last) if last.step == step => {
            text.clone_from(&last.text);
            false
        }
        _ => true,
    };
    if same && last.is_some() && step.tables.is_empty() && step.sections.is_empty() {
        ctx.warn(format!(
            "{} is not needed any more: the schema is again what it was before",
            shown(&file)
        ));
    }
    if changed && !settings.check && !settings.dry_run {
        fs::create_dir_all(&dir).context(dir.display())?;
        write(&file, &text, last.is_some())?;
        if let Some(last) = last.filter(|l| l.path != file) {
            fs::remove_file(&last.path).context(last.path.display())?;
        }
    }
    Ok(Derived {
        file: Some(file),
        text,
        from: step.from,
        to: step.to,
        questions,
        changed,
    })
}

/// The state that the first step begins at: the one that is committed.
fn first(path: &Path, tracked: Option<&Tracked>) -> Result<Schema> {
    let files = match tracked {
        Some(tracked) => tracked.files("HEAD")?,
        None => None,
    };
    let Some(files) = files else {
        let e = err!(
            NotFound,
            "what was {} before? It is not in Git",
            shown(path)
        );
        return Err(e.with_hint(
            "a step is what changes after the schema is committed; or --from says what it was: a file, an archive or a database",
        ));
    };
    parse_old(&files).context("HEAD")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Cancel, Events};
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    struct Repository {
        dir: crate::sys::TempDir,
        warnings: Arc<Mutex<Vec<String>>>,
    }

    impl Repository {
        fn new() -> Self {
            let new = Self {
                dir: crate::sys::TempDir::new(None).unwrap(),
                warnings: Arc::default(),
            };
            new.git(&["init", "-q", "-b", "main"]);
            new
        }

        fn git(&self, args: &[&str]) {
            let mut git = Command::new("git");
            git.arg("-C").arg(self.dir.path());
            for option in [
                "user.name=t",
                "user.email=t@example.com",
                "commit.gpgsign=false",
                "core.hooksPath=none",
            ] {
                git.args(["-c", option]);
            }
            let output = git.args(args).output().unwrap();
            assert!(output.status.success(), "git {args:?}: {output:?}");
        }

        fn commit(&self) {
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "x"]);
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.dir.path().join(path)).unwrap()
        }

        fn derive(&self, schema: &str, with: impl Fn(&mut Settings)) -> Result<Derived> {
            let warnings = self.warnings.clone();
            warnings.lock().unwrap().clear();
            let mut settings = Settings {
                schema: Some(self.dir.path().join(schema)),
                events: Events::new(move |e| {
                    if let crate::Event::Warning(text) = e {
                        warnings.lock().unwrap().push(text.to_string());
                    }
                }),
                ..Settings::default()
            };
            with(&mut settings);
            let ctx = Ctx::new(settings.events.clone(), Cancel::new(), None);
            derive_steps(&settings, &ctx)
        }

        fn steps(&self) -> Vec<String> {
            let list = fs::read_dir(self.dir.path().join("steps")).unwrap();
            let mut names: Vec<String> = list
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        }
    }

    #[test]
    fn one_after_another() {
        let r = Repository::new();
        let run = || r.derive("schema.drn", |_| ()).unwrap();
        r.write("schema.drn", "a\n  x: int\n");
        let e = r.derive("schema.drn", |_| ()).unwrap_err();
        assert!(e.to_string().contains("It is not in Git"), "{e}");
        r.commit();
        assert!(run().file.is_none() && run().is_done());

        // A change, a question, and its answer.
        r.write("schema.drn", "a\n  x: int\n  y: int\n");
        let check = r.derive("schema.drn", |s| s.check = true).unwrap();
        assert!(check.changed && !r.dir.path().join("steps").exists());
        let step = run();
        assert!(step.changed && step.questions.len() == 1);
        assert_eq!(r.steps(), ["0001-a-y.drn"]);
        let text = r.read("steps/0001-a-y.drn");
        assert_eq!(text, step.text);
        let first = step.from.clone();
        r.write(
            "steps/0001-a-y.drn",
            &text.replace("? which", "up  x # which"),
        );
        let step = run();
        assert!(step.is_done(), "{step:?}");

        // Another change before it is committed belongs to the same step.
        r.write("schema.drn", "a\n  x: int\n  y: int\n  z: int?\n");
        let step = run();
        assert!(step.changed && step.questions.is_empty());
        assert_eq!((&step.from, r.steps().len()), (&first, 1));
        assert!(step.text.contains("y: up x # which"));
        // An answer that means nothing any more is told.
        r.write("schema.drn", "a\n  x: int\n  z: int?\n");
        run();
        assert!(r.warnings.lock().unwrap()[0].contains("a: y: up x"));
        r.commit();
        assert!(run().is_done());

        // And after that, it is the next.
        r.write("schema.drn", "a\n  x: bigint\n  z: int?\n");
        let next = run();
        assert_eq!(next.from, step_to(&r, "0001-a-y.drn"));
        assert_eq!(r.steps(), ["0001-a-y.drn", "0002-a.drn"]);
        let other = r.derive("schema.drn", |s| s.name = Some("wider".into()));
        assert!(other.unwrap().changed);
        assert_eq!(r.steps(), ["0001-a-y.drn", "0002-wider.drn"]);
        r.write("schema.drn", "a\n  x: int\n  z: int?\n");
        run();
        assert!(r.warnings.lock().unwrap()[0].contains("not needed any more"));
        r.write("schema.drn", "a\n  x: bigint\n  z: int?\n");
        run();
        r.commit();

        // One for data alone has to have a name.
        assert!(run().is_done());
        let data = r
            .derive("schema.drn", |s| s.name = Some("fill".into()))
            .unwrap();
        assert!(data.changed && data.from == data.to);
        assert_eq!(r.steps().len(), 3);
        assert!(run().is_done());
    }

    fn step_to(r: &Repository, name: &str) -> String {
        let text = r.read(&format!("steps/{name}"));
        text.lines().nth(2).unwrap()[3..].to_string()
    }

    #[test]
    fn two_branches() {
        let r = Repository::new();
        let run = || r.derive("db/schema", |s| s.steps = Some(r.dir.path().join("steps")));
        r.write("db/schema/a.drn", "a\n  x: int\n");
        r.write("db/schema/b.drn", "b\n  x: int\n");
        r.commit();
        for (branch, file) in [("one", "a"), ("two", "b")] {
            r.git(&["checkout", "-q", "-b", branch, "main"]);
            r.write(
                &format!("db/schema/{file}.drn"),
                &format!("{file}\n  x: int\n  n: int = 5\n"),
            );
            run().unwrap();
            r.commit();
        }
        r.git(&["merge", "-q", "--no-edit", "one"]);
        let e = run().unwrap_err();
        assert!(e.to_string().contains("have the same number"), "{e}");
        fs::rename(
            r.dir.path().join("steps/0001-b-n.drn"),
            r.dir.path().join("steps/0002-b-n.drn"),
        )
        .unwrap();
        let step = run().unwrap();
        assert!(step.changed && step.questions.is_empty());
        assert_eq!(step.from, step_to(&r, "0001-a-n.drn"));
        assert!(
            step.text.ends_with("\ntable b\n  n: old rows 5\n"),
            "{}",
            step.text
        );
        assert!(run().unwrap().is_done());
        r.commit();
        assert!(run().unwrap().is_done());

        // From a revision, and from a file.
        r.write(
            "db/schema/b.drn",
            "b\n  x: int\n  n: int = 5\n  m: int = 0\n",
        );
        let of = |from: String| {
            r.derive("db/schema", |s| {
                s.steps = Some(r.dir.path().join("steps"));
                s.dry_run = true;
                s.from = Some(Secret::new(from.clone()));
            })
        };
        let step = of("HEAD".into()).unwrap();
        assert!(step.file.unwrap().ends_with("0003-b-m.drn"));
        r.write(
            "old.drn",
            "a\n  x: int\n  n: int = 5\nb\n  x: int\n  n: int = 5\n",
        );
        let old = r.dir.path().join("old.drn").display().to_string();
        assert_eq!(of(old).unwrap().from, step.from);
        let e = of("main".into()).unwrap_err().to_string();
        assert!(e.contains("but --from is"), "{e}");
        r.write("steps/start.drn", "");
        assert!(
            run()
                .unwrap_err()
                .to_string()
                .contains("begins with its number")
        );
    }
}
