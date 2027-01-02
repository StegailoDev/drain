//! Backups of SQLite databases into directories, from beginning to end.

use drain::{Cancel, ErrorKind, Event, Events, Run, Settings};
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct Test {
    dir: PathBuf,
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Test {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("drain-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> String {
        self.dir.join(name).to_str().unwrap().replace('\\', "/")
    }

    /// A database with `rows` rows, of which those that `changed` divides differ.
    fn database(&self, name: &str, rows: u64, changed: u64) -> String {
        let mut sql = String::from("BEGIN; CREATE TABLE t(id INTEGER PRIMARY KEY, x TEXT);\n");
        for i in 0..rows {
            let mut n = i;
            if changed > 0 && i % changed == 0 {
                n += 1 << 40;
            }
            let text = (0..8).map(|k| (n + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15u64 ^ k << 9));
            let text: String = text.map(|v| format!("{v:x}")).collect();
            writeln!(sql, "INSERT INTO t VALUES({i},'{text}');").unwrap();
        }
        sql += "COMMIT;\n";
        let file = self.path("make.sql");
        fs::write(&file, sql).unwrap();
        let path = self.path(name);
        let mut s = settings(&file, &path);
        s.replace = true;
        drain::restore(&s).unwrap();
        path
    }

    fn restored(&self, place: &str, more: &str) -> String {
        let out = self.path("restored.db");
        let mut s = settings(place, &out);
        s.replace = true;
        s.read(more).unwrap();
        drain::restore(&s).unwrap();
        contents(&out)
    }

    fn files(&self, place: &str) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, out: &mut Vec<String>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => walk(&path, base, out),
                    false => {
                        let path = path.strip_prefix(base).unwrap().to_str().unwrap();
                        out.push(path.replace('\\', "/"));
                    }
                }
            }
        }
        let mut out = Vec::new();
        let base = self.dir.join(place);
        if base.exists() {
            walk(&base, &base, &mut out);
        }
        out.sort();
        out
    }
}

fn settings(from: &str, to: &str) -> Settings {
    Settings::new(from, to).unwrap()
}

fn backup(from: &str, to: &str, more: &str) -> Run {
    let mut s = settings(from, to);
    s.read(more).unwrap();
    let backup = drain::backup(&s).unwrap();
    assert!(!backup.is_partial(), "{backup:?}");
    backup.run
}

fn contents(db: &str) -> String {
    let file = format!("{db}.sql");
    let mut s = Settings::default();
    s.set("from", db).unwrap();
    s.replace = true;
    drain::dump(&s, &file).unwrap();
    fs::read_to_string(file).unwrap()
}

fn list(place: &str) -> Vec<String> {
    let mut s = Settings::default();
    s.set("to", place).unwrap();
    let runs = drain::list(&s).unwrap();
    runs.into_iter().map(|r| r.id).collect()
}

fn verify(place: &str, more: &str) -> drain::Result<drain::Verified> {
    let mut s = Settings::default();
    s.set("to", place).unwrap();
    s.read(more).unwrap();
    drain::verify(&s)
}

const PRIVATE: &str = "AGE-SECRET-KEY-1GQ9778VQXMMJVE8SK7J6VT8UJ4HDQAJUVSFCWCM02D8GEWQ72PVQ2Y5J33";
const PUBLIC: &str = "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa";

#[test]
fn full_in_all_forms() {
    let t = Test::new("full");
    let db = t.database("app.db", 2000, 0);
    let expected = contents(&db);
    let identity = format!("identity {PRIVATE}");
    let to_key = format!("compress zstd:9\ncompress-threads 2\nencrypt-to {PUBLIC}");
    for (n, (how, with, ending)) in [
        ("", "", "db.zst"),
        ("compress none", "", "db"),
        ("compress gzip:9\nformat sql", "", "sql.gz"),
        ("password secret", "password secret", "db.zst.age"),
        (to_key.as_str(), identity.as_str(), "db.zst.age"),
    ]
    .into_iter()
    .enumerate()
    {
        let place = t.path(&format!("p{n}"));
        let run = backup(&db, &place, how);
        assert!(
            run.files[0].path.ends_with(&format!("Z.{ending}")),
            "{run:?}"
        );
        assert_eq!(run.name, "app");
        assert_eq!(t.files(&format!("p{n}")).len(), 2);
        assert_eq!(t.restored(&place, with), expected);
        assert!(verify(&place, with).unwrap().contents);
        assert_eq!(verify(&place, "").unwrap().contents, with.is_empty());
    }
}

#[test]
fn incremental_stores_what_is_new() {
    let t = Test::new("incremental");
    let place = t.path("p");
    let mut expected = Vec::new();
    let mut runs = Vec::new();
    for changed in [0, 0, 20_000, 3] {
        let db = t.database("app.db", 60_000, changed);
        expected.push(contents(&db));
        runs.push(backup(
            &db,
            &place,
            "incremental\npack-size 1M\nchunk-size 16K",
        ));
    }
    let stored: Vec<u64> = runs.iter().map(|r| r.stored).collect();
    assert!(stored[1] < stored[0] / 100, "{stored:?}");
    assert!(stored[2] < stored[0] / 10, "{stored:?}");
    assert!(stored[3] > stored[0] / 2, "{stored:?}");
    for (run, expected) in runs.iter().zip(&expected) {
        assert!(t.restored(&format!("{place}#{}", run.id), "") == *expected);
    }
    // Each one is complete by itself: what is left can be restored after the others
    // are gone.
    let mut s = Settings::default();
    s.set("to", &place).unwrap();
    s.set("keep", "1").unwrap();
    let before = t.files("p").len();
    s.dry_run = true;
    assert_eq!(drain::prune(&s).unwrap()[0].runs.len(), 3);
    assert_eq!(t.files("p").len(), before);
    s.dry_run = false;
    drain::prune(&s).unwrap();
    assert!(t.files("p").len() < before);
    assert!(t.restored(&place, "") == expected[3]);
    assert!(verify(&place, "").unwrap().contents);
}

/// Each has to fill the same cache first.
#[test]
fn many_read_a_new_place() {
    let t = Test::new("many");
    let db = t.database("a.db", 10, 0);
    for name in ["a", "b", "c"] {
        backup(&db, &t.path("first"), &format!("name {name}"));
    }
    for round in 0..5 {
        let place = t.path(&format!("place-{round}"));
        fs::rename(t.path(&format!("place-{}", round - 1)), &place)
            .or_else(|_| fs::rename(t.path("first"), &place))
            .unwrap();
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    verify(&format!("{place}#a"), "").unwrap();
                });
            }
        });
    }
}

#[test]
fn incremental_without_cache() {
    let t = Test::new("cache");
    let db = t.database("app.db", 20_000, 0);
    let expected = contents(&db);
    let to_key = format!("encrypt-to {PUBLIC}");
    let identity = format!("identity {PRIVATE}");
    for (n, (how, with, finds)) in [
        ("", "", true),
        ("password secret", "password secret", true),
        // The index cannot be read with the public key.
        (to_key.as_str(), identity.as_str(), false),
    ]
    .into_iter()
    .enumerate()
    {
        let how = format!("incremental\n{how}");
        let place = t.path(&format!("p{n}"));
        let first = backup(&db, &place, &how);
        assert!(backup(&db, &place, &how).stored < first.stored / 20);
        // At another path, it is another place, of which the cache knows nothing.
        let moved = t.path(&format!("moved{n}"));
        fs::rename(&place, &moved).unwrap();
        let again = backup(&db, &moved, &how);
        assert_eq!(again.stored < first.stored / 20, finds, "{again:?}");
        assert_eq!(t.restored(&moved, with), expected);
        // Other keys must not lead to a backup that is partly for the old ones.
        let other = backup(&db, &moved, "incremental\npassword other");
        assert!(other.stored > first.stored / 2);
        assert_eq!(t.restored(&moved, "password other"), expected);
    }
}

#[test]
fn cron_example() {
    let t = Test::new("cron");
    let place = t.path("p");
    let db = t.database("app.db", 500, 0);
    for _ in 0..4 {
        backup(&db, &place, "incremental\nkeep 3");
        backup(&db, &place, "full\nkeep 2");
    }
    let mut s = Settings::default();
    s.set("to", &place).unwrap();
    let runs = drain::list(&s).unwrap();
    assert_eq!(runs.iter().filter(|r| r.incremental).count(), 3);
    assert_eq!(runs.iter().filter(|r| !r.incremental).count(), 2);
    // Without rules nothing goes.
    for _ in 0..3 {
        backup(&db, &place, "");
    }
    assert_eq!(list(&place).len(), 8);
}

#[test]
fn removed_by_hand() {
    let t = Test::new("byhand");
    let place = t.path("p");
    let db = t.database("app.db", 60_000, 0);
    let how = "incremental\npack-size 1M";
    let first = backup(&db, &place, how);
    fs::remove_file(t.dir.join("p").join(&first.files[1].path)).unwrap();
    assert_eq!(verify(&place, "").unwrap_err().kind(), ErrorKind::Corrupt);
    let second = backup(&db, &place, how);
    assert!(
        second.stored < first.stored * 2 / 3,
        "{first:#?} {second:#?}"
    );
    assert!(second.stored > 1 << 20);
    assert_eq!(t.restored(&place, ""), contents(&db));
    // All of it.
    fs::remove_dir_all(&place).unwrap();
    assert!(list(&place).is_empty());
    assert!(backup(&db, &place, how).stored > first.stored / 2);
    assert_eq!(t.restored(&place, ""), contents(&db));
}

#[test]
fn damage_is_noticed() {
    let t = Test::new("damage");
    let db = t.database("app.db", 5000, 0);
    let target = t.path("target.db");
    for (n, how) in ["", "incremental", "incremental\npassword x"]
        .into_iter()
        .enumerate()
    {
        let place = t.path(&format!("p{n}"));
        let run = backup(&db, &place, how);
        for file in &run.files {
            let path = t.dir.join(format!("p{n}")).join(&file.path);
            let good = fs::read(&path).unwrap();
            let mut bad = good.clone();
            bad[good.len() / 2] ^= 1;
            fs::write(&path, bad).unwrap();
            let password = if how.contains("password") {
                "password x"
            } else {
                ""
            };
            assert_eq!(
                verify(&place, password).unwrap_err().kind(),
                ErrorKind::Corrupt,
                "{file:?}"
            );
            let mut s = settings(&place, &target);
            s.read(password).unwrap();
            assert_eq!(drain::restore(&s).unwrap_err().kind(), ErrorKind::Corrupt);
            assert!(!Path::new(&target).exists());
            fs::write(&path, good).unwrap();
        }
    }
    let wrong = verify(&t.path("p2"), "password y").unwrap_err();
    assert_eq!(wrong.kind(), ErrorKind::Authentication);
}

#[test]
fn several_places() {
    let t = Test::new("places");
    let db = t.database("app.db", 500, 0);
    let blocked = t.path("file");
    fs::write(&blocked, "x").unwrap();
    for how in ["full", "incremental"] {
        let (a, b) = (t.path(&format!("a-{how}")), t.path(&format!("b-{how}")));
        let mut s = settings(&db, &a);
        s.set("to", &blocked).unwrap();
        s.set("to", &b).unwrap();
        s.set(how, "true").unwrap();
        let done = drain::backup(&s).unwrap();
        assert!(done.is_partial());
        let failed: Vec<_> = done.places.iter().map(|p| p.error.is_some()).collect();
        assert_eq!(failed, [false, true, false]);
        assert_eq!(t.restored(&a, ""), t.restored(&b, ""));
        s.clear("to");
        s.set("to", &blocked).unwrap();
        assert_eq!(drain::backup(&s).unwrap_err().kind(), ErrorKind::Usage);
    }
}

#[test]
fn conflicts() {
    let t = Test::new("conflicts");
    let (db, place) = (t.database("app.db", 10, 0), t.path("p"));
    backup(&db, &place, "");
    let e = drain::restore(&settings(&place, &db)).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Conflict);
    assert!(e.hint().unwrap().contains("--replace"));
    let nothing = drain::restore(&settings(&t.path("none"), &t.path("x.db"))).unwrap_err();
    assert_eq!(nothing.kind(), ErrorKind::NotFound);
    let gone = drain::backup(&settings(&t.path("gone.db"), &place)).unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
    // As files, in the format of the database itself.
    let mut s = settings(&place, &t.path("out/"));
    assert_eq!(drain::restore(&s).unwrap().parts.len(), 1);
    assert_eq!(drain::restore(&s).unwrap_err().kind(), ErrorKind::Conflict);
    let file = t.path("out/backup.db");
    assert_eq!(contents(&file), contents(&db));
    s = settings(&db, &place);
    s.keep.last = Some(1);
    s.dry_run = true;
    assert_eq!(drain::backup(&s).unwrap_err().kind(), ErrorKind::Usage);
}

#[test]
fn stopped_in_the_middle() {
    let t = Test::new("stopped");
    let db = t.database("app.db", 60_000, 0);
    for how in [
        "full\ncompress zstd:15",
        "incremental\npack-size 1M\nchunk-size 8K",
    ] {
        let place = t.path("p");
        let mut s = settings(&db, &place);
        s.read(how).unwrap();
        let cancel = Cancel::new();
        s.cancel = cancel.clone();
        s.events = Events::new(move |event| {
            if let Event::Progress { bytes, .. } = event
                && bytes > 1 << 20
            {
                cancel.cancel();
            }
        });
        // It may be too fast for the first report about its progress.
        match drain::backup(&s) {
            Ok(_) => fs::remove_dir_all(&place).unwrap(),
            Err(e) => assert_eq!(e.kind(), ErrorKind::Cancelled),
        }
        assert!(t.files("p").is_empty(), "{:?}", t.files("p"));
        s.cancel = Cancel::new();
        s.events = Events::default();
        s.set("timeout", "1s").unwrap();
        s.timeout = Some(std::time::Duration::ZERO);
        assert_eq!(drain::backup(&s).unwrap_err().kind(), ErrorKind::Cancelled);
        assert!(t.files("p").is_empty());
    }
}

#[test]
fn from_async_code() {
    let t = Test::new("async");
    let (db, place) = (t.database("app.db", 100, 0), t.path("p"));
    let warnings = Arc::new(Mutex::new(Vec::new()));
    let mut s = settings(&db, &place);
    s.events = Events::new({
        let warnings = warnings.clone();
        move |event| {
            if let Event::Warning(text) = event {
                warnings.lock().unwrap().push(text.to_string());
            }
        }
    });
    // With no more than one thread, and without time and I/O.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (a, b) = runtime.block_on(async {
        let first = drain::backup_async(&s).await.unwrap();
        (first, drain::list_async(&s).await.unwrap())
    });
    assert_eq!(a.run, b[0]);
    // Another database with this name.
    let other = t.database("sub.app.db", 100, 0);
    fs::create_dir(t.path("other")).unwrap();
    let copy = t.path("other/app.db");
    fs::copy(&other, &copy).unwrap();
    s.set("from", &copy).unwrap();
    drain::backup(&s).unwrap();
    assert!(warnings.lock().unwrap()[0].contains("the last backup app was of"));
}
