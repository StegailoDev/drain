//! SQLite, which is compiled in. Copies are made with its backup API, so the
//! database may be in use.

use super::{Engine, Info, choose, supports};
use crate::catalog::Part;
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::settings::Settings;
use crate::source::{Kind, Source};
use crate::sys::{self, TempDir};
use libsqlite3_sys as ffi;
use std::ffi::{CStr, CString, c_int};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

pub struct Sqlite {
    path: PathBuf,
    settings: Settings,
    format: &'static str,
    ctx: Ctx,
}

impl Sqlite {
    pub fn new(source: &Source, settings: &Settings, ctx: &Ctx) -> Result<Self> {
        let format = choose(Kind::Sqlite, settings.format.as_deref(), &["db", "sql"])?;
        let logical: &[_] = match format {
            "sql" => &["table", "exclude-table", "schema-only", "data-only"],
            _ => &[],
        };
        supports(Kind::Sqlite, settings, logical)?;
        Ok(Self {
            path: source.path.clone(),
            settings: settings.clone(),
            format,
            ctx: ctx.clone(),
        })
    }

    fn open(&self) -> Result<Db> {
        if !self.path.is_file() {
            bail!(NotFound, "there is no file {}", self.path.display());
        }
        let db = Db::open(&self.path, ffi::SQLITE_OPEN_READONLY)?;
        // From here on, it sees the database as it is now.
        db.exec("BEGIN; SELECT count(*) FROM sqlite_schema")
            .context(self.path.display())?;
        Ok(db)
    }

    /// Fills the database with that of `from`, page by page.
    fn copy(&self, from: &Db, to: &Db) -> Result<()> {
        let main = c"main".as_ptr();
        // SAFETY: both connections outlive the backup, which `finish` ends.
        let backup = unsafe { ffi::sqlite3_backup_init(to.0, main, from.0, main) };
        if backup.is_null() {
            return Err(to.error());
        }
        let result = loop {
            if let Err(e) = self.ctx.check() {
                break Err(e);
            }
            // SAFETY: `backup` is valid until it is finished below.
            match unsafe { ffi::sqlite3_backup_step(backup, 4096) } {
                ffi::SQLITE_OK => {}
                ffi::SQLITE_DONE => break Ok(()),
                // The connections wait themselves, so this has taken a while.
                code => break Err(failure(code)),
            }
        };
        // SAFETY: it is not used after this.
        unsafe { ffi::sqlite3_backup_finish(backup) };
        result
    }
}

impl Engine for Sqlite {
    fn info(&self) -> Result<Info> {
        let db = self.open()?;
        Ok(Info {
            version: db.text("SELECT sqlite_version()")?,
            size: Some(db.size()?),
            ..Info::default()
        })
    }

    fn parts(&self) -> Result<Vec<Part>> {
        Ok(vec![Part::new(None, self.format, self.format)])
    }

    fn dump(&self, part: &Part, out: &mut dyn Write) -> Result<()> {
        let db = self.open()?;
        if part.format == "sql" {
            let mut out = BufWriter::with_capacity(256 << 10, out);
            Dumper {
                db: &db,
                settings: &self.settings,
                out: &mut out,
            }
            .run()?;
            return Ok(out.flush()?);
        }
        let temp = TempDir::new(self.settings.temp_dir.as_deref())?;
        sys::ensure_space(temp.path(), db.size()?)?;
        let path = temp.join("copy.db");
        let copy = Db::scratch(&path)?;
        self.copy(&db, &copy)?;
        drop((copy, db));
        let mut file = std::fs::File::open(&path)?;
        pass(&mut file, out)
    }

    fn occupied(&self, _: &Part) -> Result<Option<String>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let db = Db::open(&self.path, ffi::SQLITE_OPEN_READONLY)?;
        let tables = db.number("SELECT count(*) FROM sqlite_schema")?;
        Ok((tables > 0).then(|| format!("{} has tables already", self.path.display())))
    }

    fn restore(&self, part: &Part, input: &mut dyn Read) -> Result<()> {
        // First next to it: if the dump is damaged, the database stays as it is.
        let temp = TempDir::new(self.settings.temp_dir.as_deref())?;
        let path = temp.join("new.db");
        let new = if part.format == "sql" {
            let new = Db::scratch(&path)?;
            new.run_script(input)?;
            // Tables may have been written into the schema directly.
            drop(new);
            Db::open(&path, ffi::SQLITE_OPEN_READWRITE)?
        } else {
            let mut file = sys::private_file(&path)?;
            pass(input, &mut file)?;
            drop(file);
            Db::open(&path, ffi::SQLITE_OPEN_READWRITE)?
        };
        let check = new
            .text("PRAGMA quick_check(1)")
            .context("the restored database")?;
        if check != "ok" {
            bail!(Corrupt, "the restored database is damaged: {check}");
        }
        let existed = self.path.exists();
        if let Some(dir) = self.path.parent().filter(|_| !existed) {
            std::fs::create_dir_all(dir).context(dir.display())?;
        }
        let target = Db::open(
            &self.path,
            ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE,
        )?;
        let page = "PRAGMA page_size";
        if existed && target.number(page)? != new.number(page)? {
            // The size of pages cannot be changed in WAL mode.
            target.exec("PRAGMA journal_mode=DELETE")?;
        }
        let copied = self.copy(&new, &target).context(self.path.display());
        drop(target);
        if copied.is_err() && !existed {
            let _ = std::fs::remove_file(&self.path);
        }
        copied
    }
}

fn pass(from: &mut dyn Read, to: &mut dyn Write) -> Result<()> {
    let mut buf = vec![0; 256 << 10];
    loop {
        match from.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => to.write_all(&buf[..n])?,
            Err(e) => return Err(crate::codec::broken(e)),
        }
    }
}

/// A connection.
struct Db(*mut ffi::sqlite3);

impl Drop for Db {
    fn drop(&mut self) {
        // SAFETY: it was opened, and all statements are gone.
        unsafe { ffi::sqlite3_close(self.0) };
    }
}

fn failure(code: c_int) -> crate::Error {
    // SAFETY: returns static strings.
    let text = unsafe { CStr::from_ptr(ffi::sqlite3_errstr(code)) };
    failure_with(code, text.to_string_lossy().into_owned())
}

fn failure_with(code: c_int, text: String) -> crate::Error {
    match code & 0xff {
        ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED => {
            err!(Conflict, "{text}").with_hint("another program keeps the database locked")
        }
        ffi::SQLITE_CORRUPT | ffi::SQLITE_NOTADB => err!(Corrupt, "{text}"),
        ffi::SQLITE_FULL => err!(DiskFull, "{text}"),
        ffi::SQLITE_PERM | ffi::SQLITE_READONLY | ffi::SQLITE_AUTH => {
            err!(PermissionDenied, "{text}")
        }
        _ => err!(Other, "{text}"),
    }
}

impl Db {
    fn open(path: &Path, flags: c_int) -> Result<Self> {
        let name = path
            .to_str()
            .and_then(|p| CString::new(p).ok())
            .ok_or_else(|| err!(Usage, "SQLite cannot open {}", path.display()))?;
        let mut db = null_mut();
        // SAFETY: `name` ends with a zero. Also after an error, `db` has to be closed.
        let code = unsafe { ffi::sqlite3_open_v2(name.as_ptr(), &mut db, flags, null()) };
        let db = Self(db);
        if code != ffi::SQLITE_OK {
            return Err(failure(code).context(path.display()));
        }
        // SAFETY: `db` is open.
        unsafe { ffi::sqlite3_busy_timeout(db.0, 10_000) };
        Ok(db)
    }

    /// A new one that need not survive a power failure.
    fn scratch(path: &Path) -> Result<Self> {
        drop(sys::private_file(path)?);
        let db = Self::open(path, ffi::SQLITE_OPEN_READWRITE)?;
        db.exec("PRAGMA journal_mode=OFF; PRAGMA synchronous=OFF")?;
        Ok(db)
    }

    fn error(&self) -> crate::Error {
        // SAFETY: `self.0` is open, and the text is copied at once.
        unsafe {
            let text = CStr::from_ptr(ffi::sqlite3_errmsg(self.0));
            failure_with(
                ffi::sqlite3_errcode(self.0),
                text.to_string_lossy().into_owned(),
            )
        }
    }

    fn exec(&self, sql: &str) -> Result<()> {
        let sql = CString::new(sql).map_err(|_| err!(Corrupt, "there is a zero in the SQL"))?;
        // SAFETY: `sql` ends with a zero, and there is no callback.
        let code = unsafe { ffi::sqlite3_exec(self.0, sql.as_ptr(), None, null_mut(), null_mut()) };
        match code {
            ffi::SQLITE_OK => Ok(()),
            _ => Err(self.error()),
        }
    }

    fn query(&self, sql: &str) -> Result<Rows<'_>> {
        let mut statement = null_mut();
        let len = sql.len() as c_int;
        // SAFETY: `sql` has `len` bytes.
        let code = unsafe {
            ffi::sqlite3_prepare_v2(self.0, sql.as_ptr().cast(), len, &mut statement, null_mut())
        };
        match code {
            ffi::SQLITE_OK => Ok(Rows {
                db: self,
                statement,
            }),
            _ => Err(self.error()),
        }
    }

    fn text(&self, sql: &str) -> Result<String> {
        let mut rows = self.query(sql)?;
        rows.next()?;
        Ok(rows.text(0))
    }

    fn number(&self, sql: &str) -> Result<i64> {
        let mut rows = self.query(sql)?;
        rows.next()?;
        Ok(rows.integer(0))
    }

    fn size(&self) -> Result<u64> {
        let pages = self.number("PRAGMA page_count")?;
        Ok((pages * self.number("PRAGMA page_size")?).max(0) as u64)
    }

    /// Executes statements while they are read.
    fn run_script(&self, input: &mut dyn Read) -> Result<()> {
        let mut input = BufReader::with_capacity(256 << 10, input);
        let mut sql = Vec::new();
        loop {
            let n = input
                .read_until(b'\n', &mut sql)
                .map_err(crate::codec::broken)?;
            let ends = sql.trim_ascii_end().ends_with(b";");
            if n > 0 && !ends {
                continue;
            }
            if sql.contains(&0) {
                bail!(Corrupt, "the dump is no SQL");
            }
            sql.push(0);
            // SAFETY: `sql` ends with a zero.
            if n == 0 || unsafe { ffi::sqlite3_complete(sql.as_ptr().cast()) } != 0 {
                // SAFETY: as above; there is no callback.
                let code = unsafe {
                    ffi::sqlite3_exec(self.0, sql.as_ptr().cast(), None, null_mut(), null_mut())
                };
                if code != ffi::SQLITE_OK {
                    let text = String::from_utf8_lossy(&sql[..sql.len().min(80)]);
                    return Err(self.error().context(format_args!("{:?}", text.trim())));
                }
                sql.clear();
            } else {
                sql.pop();
            }
            if n == 0 {
                break;
            }
        }
        // SAFETY: `self.0` is open.
        if unsafe { ffi::sqlite3_get_autocommit(self.0) } == 0 {
            bail!(Corrupt, "the dump ends in the middle");
        }
        Ok(())
    }
}

struct Rows<'a> {
    db: &'a Db,
    statement: *mut ffi::sqlite3_stmt,
}

impl Drop for Rows<'_> {
    fn drop(&mut self) {
        // SAFETY: it was prepared, and is not used after this.
        unsafe { ffi::sqlite3_finalize(self.statement) };
    }
}

enum Value<'a> {
    Null,
    Integer(i64),
    Real(f64),
    Text(&'a [u8]),
    Blob(&'a [u8]),
}

impl Rows<'_> {
    fn next(&mut self) -> Result<bool> {
        // SAFETY: the statement is valid.
        match unsafe { ffi::sqlite3_step(self.statement) } {
            ffi::SQLITE_ROW => Ok(true),
            ffi::SQLITE_DONE => Ok(false),
            _ => Err(self.db.error()),
        }
    }

    fn columns(&self) -> c_int {
        // SAFETY: the statement is valid.
        unsafe { ffi::sqlite3_column_count(self.statement) }
    }

    /// Valid until the next row, which needs `&mut self`.
    fn value(&self, i: c_int) -> Value<'_> {
        // SAFETY: the statement is valid, and SQLite returns null for columns that do
        // not exist. The length is asked for after the conversion, as it should be.
        unsafe {
            let s = self.statement;
            let bytes = |start: *const u8| match ffi::sqlite3_column_bytes(s, i) {
                n if n > 0 && !start.is_null() => std::slice::from_raw_parts(start, n as usize),
                _ => &[],
            };
            match ffi::sqlite3_column_type(s, i) {
                ffi::SQLITE_INTEGER => Value::Integer(ffi::sqlite3_column_int64(s, i)),
                ffi::SQLITE_FLOAT => Value::Real(ffi::sqlite3_column_double(s, i)),
                ffi::SQLITE_TEXT => Value::Text(bytes(ffi::sqlite3_column_text(s, i))),
                ffi::SQLITE_BLOB => Value::Blob(bytes(ffi::sqlite3_column_blob(s, i).cast())),
                _ => Value::Null,
            }
        }
    }

    fn text(&self, i: c_int) -> String {
        match self.value(i) {
            Value::Text(text) => String::from_utf8_lossy(text).into_owned(),
            Value::Integer(n) => n.to_string(),
            _ => String::new(),
        }
    }

    fn integer(&self, i: c_int) -> i64 {
        match self.value(i) {
            Value::Integer(n) => n,
            _ => 0,
        }
    }
}

fn name(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

/// Writes a database as SQL, like `.dump` of the `sqlite3` command.
struct Dumper<'a, 'b> {
    db: &'a Db,
    settings: &'a Settings,
    out: &'a mut BufWriter<&'b mut dyn Write>,
}

impl Dumper<'_, '_> {
    fn wants(&self, table: &str) -> bool {
        let listed = |list: &[String]| list.iter().any(|t| t.eq_ignore_ascii_case(table));
        let s = self.settings;
        (s.tables.is_empty() || listed(&s.tables)) && !listed(&s.exclude_tables)
    }

    fn run(mut self) -> Result<()> {
        let (schema, data) = (!self.settings.data_only, !self.settings.schema_only);
        writeln!(self.out, "PRAGMA foreign_keys=OFF;")?;
        let encoding = self.db.text("PRAGMA encoding")?;
        if encoding != "UTF-8" && schema {
            writeln!(self.out, "PRAGMA encoding='{encoding}';")?;
        }
        writeln!(self.out, "BEGIN TRANSACTION;")?;
        let mut special = Vec::new();
        let mut direct = false;
        let mut rows = self.db.query(
            "SELECT name, sql FROM sqlite_schema WHERE type='table' AND sql NOT NULL ORDER BY rowid",
        )?;
        while rows.next()? {
            let (table, sql) = (rows.text(0), rows.text(1));
            if table.starts_with("sqlite_") {
                special.push(table);
                continue;
            }
            if !self.wants(&table) {
                continue;
            }
            if sql
                .get(..20)
                .is_some_and(|s| s.eq_ignore_ascii_case("CREATE VIRTUAL TABLE"))
            {
                // Creating it would create the tables behind it, which are dumped too.
                if schema {
                    if !direct {
                        writeln!(self.out, "PRAGMA writable_schema=ON;")?;
                        direct = true;
                    }
                    write!(
                        self.out,
                        "INSERT INTO sqlite_schema(type,name,tbl_name,rootpage,sql) VALUES('table',"
                    )?;
                    for text in [&table, &table] {
                        self.value(&Value::Text(text.as_bytes()))?;
                        write!(self.out, ",")?;
                    }
                    write!(self.out, "0,")?;
                    self.value(&Value::Text(sql.as_bytes()))?;
                    writeln!(self.out, ");")?;
                }
                continue;
            }
            if schema {
                writeln!(self.out, "{sql};")?;
            }
            if data {
                self.rows(&table)?;
            }
        }
        // Counters of AUTOINCREMENT, and statistics. SQLite makes these tables itself.
        let all = self.settings.tables.is_empty() && self.settings.exclude_tables.is_empty();
        for table in special.iter().filter(|_| data && all) {
            if table.starts_with("sqlite_stat") {
                writeln!(self.out, "ANALYZE sqlite_schema;")?;
            } else if table != "sqlite_sequence" {
                continue;
            }
            writeln!(self.out, "DELETE FROM {table};")?;
            self.rows(table)?;
        }
        if schema {
            let mut rows = self.db.query(
                "SELECT tbl_name, sql FROM sqlite_schema WHERE type IN ('index','trigger','view') \
                 AND sql NOT NULL ORDER BY type='trigger', rowid",
            )?;
            while rows.next()? {
                if self.wants(&rows.text(0)) {
                    writeln!(self.out, "{};", rows.text(1))?;
                }
            }
            for pragma in ["user_version", "application_id"] {
                let n = self.db.number(&format!("PRAGMA {pragma}"))?;
                if n != 0 {
                    writeln!(self.out, "PRAGMA {pragma}={n};")?;
                }
            }
        }
        if direct {
            writeln!(self.out, "PRAGMA writable_schema=OFF;")?;
        }
        Ok(writeln!(self.out, "COMMIT;")?)
    }

    fn rows(&mut self, table: &str) -> Result<()> {
        // Generated columns are computed again, and cannot be written.
        let mut columns = Vec::new();
        let mut generated = false;
        let mut rows = self
            .db
            .query(&format!("PRAGMA table_xinfo({})", name(table)))?;
        while rows.next()? {
            match rows.integer(6) {
                0 => columns.push(name(&rows.text(1))),
                _ => generated = true,
            }
        }
        let list = columns.join(",");
        let into = match generated {
            true => format!("INSERT INTO {}({list}) VALUES(", name(table)),
            false => format!("INSERT INTO {} VALUES(", name(table)),
        };
        let mut rows = self
            .db
            .query(&format!("SELECT {list} FROM {}", name(table)))?;
        while rows.next()? {
            self.out.write_all(into.as_bytes())?;
            for i in 0..rows.columns() {
                if i > 0 {
                    self.out.write_all(b",")?;
                }
                self.value(&rows.value(i))?;
            }
            self.out.write_all(b");\n")?;
        }
        Ok(())
    }

    fn value(&mut self, value: &Value) -> Result<()> {
        match value {
            Value::Null => self.out.write_all(b"NULL")?,
            Value::Integer(n) => write!(self.out, "{n}")?,
            Value::Real(n) if n.is_infinite() => {
                write!(self.out, "{}9.0e+999", if *n < 0.0 { "-" } else { "" })?
            }
            // The shortest text that is read as the same number.
            Value::Real(n) => write!(self.out, "{n:?}")?,
            Value::Text(text) if std::str::from_utf8(text).is_err() => {
                self.out.write_all(b"CAST(")?;
                self.hex(text)?;
                self.out.write_all(b" AS TEXT)")?;
            }
            Value::Text(text) => {
                // SQL ends at a zero, so these are added by a function.
                for (i, piece) in text.split(|b| *b == 0).enumerate() {
                    self.out
                        .write_all(if i > 0 { b"||char(0)||'" } else { b"'" })?;
                    for (i, piece) in piece.split(|b| *b == b'\'').enumerate() {
                        if i > 0 {
                            self.out.write_all(b"''")?;
                        }
                        self.out.write_all(piece)?;
                    }
                    self.out.write_all(b"'")?;
                }
            }
            Value::Blob(data) => self.hex(data)?,
        }
        Ok(())
    }

    fn hex(&mut self, data: &[u8]) -> Result<()> {
        const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
        self.out.write_all(b"X'")?;
        for b in data {
            let pair = [DIGITS[usize::from(b >> 4)], DIGITS[usize::from(b & 15)]];
            self.out.write_all(&pair)?;
        }
        Ok(self.out.write_all(b"'")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Cancel, Events};

    fn engine(path: &Path, settings: &str) -> Sqlite {
        let mut s = Settings::default();
        s.read(settings).unwrap();
        let ctx = Ctx::new(Events::default(), Cancel::default(), None);
        Sqlite::new(&Source::sqlite(path.into()), &s, &ctx).unwrap()
    }

    fn create(path: &Path, sql: &str) {
        let db = Db::open(path, ffi::SQLITE_OPEN_READWRITE | ffi::SQLITE_OPEN_CREATE).unwrap();
        db.exec(sql).unwrap();
    }

    fn dump(path: &Path, settings: &str) -> Vec<u8> {
        let engine = engine(path, settings);
        let mut out = Vec::new();
        engine.dump(&engine.parts().unwrap()[0], &mut out).unwrap();
        out
    }

    fn restore(path: &Path, format: &str, data: &[u8]) -> Result<()> {
        engine(path, "").restore(&Part::new(None, format, format), &mut &*data)
    }

    const TRICKY: &str = "
        PRAGMA user_version=7;
        CREATE TABLE \"odd \"\"name\"(id INTEGER PRIMARY KEY AUTOINCREMENT, t TEXT, n REAL, b BLOB,
            twice AS (n * 2) STORED);
        INSERT INTO \"odd \"\"name\"(id,t,n,b) VALUES
            (1,'it''s; ok',0.1,X'00FF'),(2,'two'||char(10)||'lines;'||char(10)||'x',1e300,NULL),
            (3,'a'||char(0)||'b',9e999,X''),(4,CAST(X'FF41' AS TEXT),-9e999,1),
            (5,'',-0.0,'x'),(9,'ю',5.0,2.5);
        DELETE FROM \"odd \"\"name\" WHERE id=9;
        CREATE TABLE pairs(a, b, PRIMARY KEY(a,b)) WITHOUT ROWID;
        INSERT INTO pairs VALUES(1,'x'),(2,'y');
        CREATE INDEX by_t ON \"odd \"\"name\"(t);
        CREATE VIEW v AS SELECT t FROM \"odd \"\"name\";
        CREATE TRIGGER tr AFTER INSERT ON pairs BEGIN
            UPDATE pairs SET b='z;' WHERE a=new.a;
            SELECT 1;
        END;
        CREATE VIRTUAL TABLE docs USING fts5(body);
        INSERT INTO docs VALUES('green water'),('dry land');
        ANALYZE;";

    #[test]
    fn both_formats() {
        let dir = TempDir::new(None).unwrap();
        let old = dir.join("old.db");
        create(&old, TRICKY);
        let sql = dump(&old, "format sql");
        for (format, data) in [("db", dump(&old, "")), ("sql", sql.clone())] {
            let new = dir.join(format!("sub/{format}.db"));
            restore(&new, format, &data).unwrap();
            assert_eq!(dump(&new, "format sql"), sql, "{format}");
            let db = Db::open(&new, ffi::SQLITE_OPEN_READONLY).unwrap();
            let found = db.number("SELECT rowid FROM docs WHERE docs MATCH 'land'");
            assert_eq!(found.unwrap(), 2);
            let engine = engine(&new, "");
            assert!(
                engine
                    .occupied(&engine.parts().unwrap()[0])
                    .unwrap()
                    .is_some()
            );
        }
        assert!(String::from_utf8_lossy(&sql).contains("INSERT INTO sqlite_schema"));
    }

    #[test]
    fn numbers_survive() {
        let dir = TempDir::new(None).unwrap();
        let old = dir.join("old.db");
        create(
            &old,
            "CREATE TABLE f(x REAL);
             WITH RECURSIVE c(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM c WHERE i<20000)
             INSERT INTO f SELECT CAST((random()/1e9)||'e'||(random()%290) AS REAL) FROM c;",
        );
        let new = dir.join("new.db");
        restore(&new, "sql", &dump(&old, "format sql")).unwrap();
        create(
            &new,
            &format!(
                "ATTACH '{}' AS o; CREATE TEMP TABLE d AS
             SELECT count(*) n FROM main.f a, o.f b WHERE a.rowid=b.rowid AND a.x IS NOT b.x;
             CREATE TABLE result AS SELECT n FROM d",
                old.display()
            ),
        );
        let db = Db::open(&new, ffi::SQLITE_OPEN_READONLY).unwrap();
        assert_eq!(db.number("SELECT n FROM result").unwrap(), 0);
    }

    #[test]
    fn live_and_replaced() {
        let dir = TempDir::new(None).unwrap();
        let (old, new) = (dir.join("old.db"), dir.join("new.db"));
        create(
            &old,
            "PRAGMA journal_mode=WAL; CREATE TABLE t(x); INSERT INTO t VALUES(1)",
        );
        // Somebody writes meanwhile.
        let writer = Db::open(&old, ffi::SQLITE_OPEN_READWRITE).unwrap();
        writer
            .exec("INSERT INTO t VALUES(2); BEGIN IMMEDIATE; INSERT INTO t VALUES(3)")
            .unwrap();
        let data = dump(&old, "");
        writer.exec("COMMIT").unwrap();
        // Other pages, and a reader that has it open.
        create(
            &new,
            "PRAGMA page_size=8192; PRAGMA journal_mode=WAL; CREATE TABLE u(y)",
        );
        let reader = Db::open(&new, ffi::SQLITE_OPEN_READONLY).unwrap();
        restore(&new, "db", &data).unwrap();
        assert_eq!(reader.number("SELECT count(*) FROM t").unwrap(), 2);
    }

    #[test]
    fn bad_dumps_change_nothing() {
        let dir = TempDir::new(None).unwrap();
        let path = dir.join("a.db");
        create(
            &path,
            "CREATE TABLE t(x); INSERT INTO t VALUES(randomblob(100000))",
        );
        let good = dump(&path, "");
        for (format, data) in [
            ("db", &good[..good.len() / 2]),
            ("db", b"nonsense, and enough of it to be more than a header"),
            ("sql", b"BEGIN; CREATE TABLE a(x);\n"),
            ("sql", b"CREATE TABLE a(x;\n"),
        ] {
            assert!(restore(&path, format, data).is_err(), "{format}");
            assert!(restore(&dir.join("none.db"), format, data).is_err());
        }
        assert_eq!(dump(&path, ""), good);
        assert!(!dir.join("none.db").exists());
    }

    #[test]
    fn selected_tables() {
        let dir = TempDir::new(None).unwrap();
        let path = dir.join("a.db");
        create(
            &path,
            "CREATE TABLE a(x); CREATE TABLE b(x); INSERT INTO a VALUES(1); INSERT INTO b VALUES(2)",
        );
        let text = |settings: &str| String::from_utf8(dump(&path, settings)).unwrap();
        let only = text("format sql\ntable a");
        assert!(only.contains("INTO \"a\"") && !only.contains("TABLE b"));
        let without = text("format sql\nexclude-table a\nschema-only");
        assert!(!without.contains("INSERT") && without.contains("TABLE b"));
        assert!(!text("format sql\ndata-only").contains("CREATE"));
        let mut s = Settings::default();
        s.read("table a").unwrap();
        let ctx = Ctx::new(Events::default(), Cancel::default(), None);
        assert!(Sqlite::new(&Source::sqlite(path), &s, &ctx).is_err());
    }
}
