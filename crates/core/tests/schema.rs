//! What the commands for schemas do with files. Databases are in `ci/live/schema.sh`.

use drain::{ErrorKind, Orm, Schema, Settings};
use std::fs;
use std::path::PathBuf;

const SCHEMA: &str = "
users
  id: bigint key auto
  email: str unique
  name: str?
";

struct Test(PathBuf);

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Test {
    fn new(name: &str) -> Self {
        let name = format!("drain-schema-{name}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.drn"), SCHEMA).unwrap();
        Self(dir)
    }

    fn settings(&self, text: &str) -> Settings {
        let mut s = Settings::default();
        let dir = self.0.to_str().unwrap().replace('\\', "/");
        s.read(&text.replace("DIR", &dir)).unwrap();
        s
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.0.join(name)).unwrap()
    }
}

fn kind<T>(result: drain::Result<T>) -> ErrorKind {
    result.err().expect("an error").kind()
}

#[test]
fn init_writes_over_nothing() {
    let t = Test::new("init");
    let mut s = t.settings("from DIR/a.drn\nout DIR/b.drn");
    let init = drain::init(&s).unwrap();
    assert_eq!(t.read("b.drn"), init.schema.to_text());
    assert_eq!(Schema::parse(SCHEMA).unwrap(), init.schema);

    fs::write(t.0.join("b.drn"), "mine").unwrap();
    assert_eq!(kind(drain::init(&s)), ErrorKind::Conflict);
    assert_eq!(t.read("b.drn"), "mine");
    s.replace = true;
    drain::init(&s).unwrap();
    assert_eq!(t.read("b.drn"), init.schema.to_text());

    // Without a file, there is none.
    s.out = Some("-".into());
    assert!(drain::init(&s).unwrap().file.is_none());
    assert_eq!(fs::read_dir(&t.0).unwrap().count(), 2);
}

#[test]
fn diff_of_files() {
    let t = Test::new("diff");
    fs::write(t.0.join("b.drn"), SCHEMA.replace("name: str?", "name: str")).unwrap();
    let diff = drain::diff(&t.settings("from DIR/a.drn\nto DIR/b.drn")).unwrap();
    assert!(!diff.is_same());
    let [change] = &diff.changes[..] else {
        panic!("{:?}", diff.changes);
    };
    assert_eq!((change.what(), change.name.as_str()), ("changed", "name"));
    let same = drain::diff(&t.settings("from DIR/a.drn\nto DIR/a.drn")).unwrap();
    assert!(same.is_same());
    assert_eq!(same.fingerprints[0], same.fingerprints[1]);

    fs::write(t.0.join("b.drn"), "users\n  id: nothing\n").unwrap();
    let error = drain::diff(&t.settings("from DIR/a.drn\nto DIR/b.drn")).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Syntax);
    assert!(error.to_string().contains("line 2, column 7"), "{error}");
    let missing = drain::diff(&t.settings("from DIR/a.drn\nto DIR/c.drn"));
    assert_eq!(kind(missing), ErrorKind::NotFound);
}

#[test]
fn generated_files() {
    let t = Test::new("generate");
    let mut s = t.settings("from DIR/a.drn\norm sqlx\nout DIR/my-db.rs");
    s.check = true;
    assert!(drain::generate(&s).unwrap().changed);
    assert!(!t.0.join("my-db.rs").exists());
    s.check = false;
    let first = drain::generate(&s).unwrap();
    assert!(first.changed && first.queries.is_some());
    assert!(t.read("my-db_queries.rs").contains("use super::my_db::*;"));

    // The functions belong to somebody else from now on.
    fs::write(t.0.join("my-db_queries.rs"), "mine").unwrap();
    fs::write(
        t.0.join("my-db.rs"),
        t.read("my-db.rs").replace('\n', "\r\n"),
    )
    .unwrap();
    let again = drain::generate(&s).unwrap();
    assert!(!again.changed && again.queries.is_none());
    assert_eq!(t.read("my-db_queries.rs"), "mine");

    // A file of its own may be old, but one that it has not made is not touched.
    fs::write(
        t.0.join("my-db.rs"),
        first.code.text.replace("email", "mail"),
    )
    .unwrap();
    assert!(drain::generate(&s).unwrap().changed);
    assert_eq!(t.read("my-db.rs"), first.code.text);
    fs::write(t.0.join("my-db.rs"), "mine").unwrap();
    assert_eq!(kind(drain::generate(&s)), ErrorKind::Conflict);
    assert_eq!(t.read("my-db.rs"), "mine");

    s.orm = None;
    assert_eq!(kind(drain::generate(&s)), ErrorKind::Usage);
    s.orm = Some(Orm::Gorm);
    s.out = None;
    assert!(drain::generate(&s).unwrap().file.is_none());
    s.check = true;
    assert_eq!(kind(drain::generate(&s)), ErrorKind::Usage);
}

#[test]
fn no_schema() {
    let t = Test::new("none");
    for from in ["app.sqlite3", "redis://localhost"] {
        let result = drain::read_schema(&t.settings(&format!("from {from}")));
        assert!(result.is_err(), "{from}");
    }
    assert_eq!(
        kind(drain::read_schema(&Settings::default())),
        ErrorKind::Usage
    );
}
