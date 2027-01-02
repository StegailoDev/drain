//! Restores a `.drain` archive, or a part of it.

use super::take::{PREPARE, encoded, full};
use super::{Postgres, literal};
use crate::archive::copy;
use crate::archive::data::{Role, Table};
use crate::archive::export::{PIECES, put_objects};
use crate::archive::part::{Plan, plan};
use crate::archive::values::Kind;
use crate::archive::{Archive, text, work};
use crate::catalog::Part;
use crate::engine::Engine;
use crate::error::{Result, bail, err};
use crate::schema::Name;
use crate::schema::sql::{name_of, plain};
use crate::schema::text::quote;
use crate::sys::{self, TempDir};
use crate::tools::{Cmd, Talk, Toolbox};
use crate::{ErrorKind, Schema};
use serde_json::Value as Json;
use std::io::Write;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};

/// Names as values of SQL: `('app','items'),('public','x')`.
fn rows_of<'a>(names: impl IntoIterator<Item = &'a Name>) -> String {
    let rows = names
        .into_iter()
        .map(|n| format!("({},{})", literal(&n.schema), literal(&n.name)));
    rows.collect::<Vec<_>>().join(",")
}

fn pairs(answer: &str) -> Vec<Json> {
    let rows = answer.lines().filter_map(|l| serde_json::from_str(l).ok());
    rows.collect()
}

fn names(answer: &str) -> Vec<Name> {
    let rows = pairs(answer).into_iter();
    rows.filter_map(|r| Some(Name::new(r[0].as_str()?, r[1].as_str()?)))
        .collect()
}

/// Files that psql reads, wherever it runs.
pub(super) struct Files<'a> {
    dir: TempDir,
    /// The directory as psql has to call it.
    inside: String,
    toolbox: &'a Toolbox,
    count: AtomicU32,
}

impl Files<'_> {
    /// Writes the next file, and returns its name.
    fn write(&self, pieces: &[&[u8]], p: &Postgres) -> Result<File> {
        let name = format!("rows-{}", self.count.fetch_add(1, Relaxed));
        let path = self.dir.join(&name);
        let size: usize = pieces.iter().map(|p| p.len()).sum();
        sys::ensure_space(self.dir.path(), size as u64)?;
        let mut file = sys::private_file(&path)?;
        for piece in pieces {
            file.write_all(piece)?;
        }
        drop(file);
        let inside = format!("{}{name}", self.inside);
        Cmd::share(self.toolbox, &path, &inside, &p.ctx)?;
        Ok(File { path, inside })
    }

    fn remove(&self, file: &File, p: &Postgres) {
        let _ = std::fs::remove_file(&file.path);
        Cmd::unshare(self.toolbox, &file.inside, &p.ctx);
    }
}

struct File {
    path: std::path::PathBuf,
    inside: String,
}

/// The numbers of `text` and `text[]`, which are the same in every database.
const TEXT: u32 = 25;
const TEXTS: u32 = 1009;

/// Foreign keys and triggers that are off while rows go into tables that are there.
struct Put {
    off: Vec<String>,
    on: Vec<String>,
}

impl Postgres {
    /// What of the archive is there already.
    pub(super) fn in_the_way(&self, part: &Part, archive: &Archive) -> Result<Option<String>> {
        if self.settings.data_only {
            return Ok(None);
        }
        let plan = plan(archive, &self.settings)?;
        let database = self.target(part);
        let objects = archive
            .index()
            .tables
            .iter()
            .any(|t| t.role == Role::Objects);
        let found = match plan.whole {
            true => match self.occupied(part)? {
                None if objects => {
                    let sql = "SELECT count(*) FROM pg_catalog.pg_largeobject_metadata";
                    let count = self.query(Some(database), sql);
                    let some = count.ok().filter(|n| n != "0");
                    some.map(|n| format!("the database {database} has {n} large objects already"))
                }
                found => found,
            },
            false => {
                let names = plan.schema.tables.iter().map(|t| &t.name);
                let sql = there("class", "relname", "relnamespace", names);
                let found = match self.query(Some(database), &sql) {
                    Err(e) if e.kind() == ErrorKind::NotFound => String::new(),
                    other => other?,
                };
                let found = self::names(&found);
                found
                    .first()
                    .map(|name| format!("the database {database} has {name} already"))
            }
        };
        Ok(found)
    }

    pub(super) fn load_archive(&self, database: &str, archive: &Archive) -> Result<()> {
        let s = &self.settings;
        if !s.tool_args.is_empty() {
            bail!(
                Usage,
                "tool-arg does not work with an archive of the format drain"
            );
        }
        let mut plan = plan(archive, s)?;
        let index = archive.index();
        let major = self.server()?.major();
        let of = crate::tools::Version::find(&index.server).map_or(major, |v| v.major());
        if of > major {
            self.ctx.warn(format!(
                "the archive is of PostgreSQL {of}, and this server is {major}: what it does not know fails"
            ));
        }
        for missing in &index.missing {
            self.ctx
                .info(format!("the archive was made without {missing}"));
        }
        for left in plan.left_out.iter().filter(|_| !s.data_only) {
            self.ctx.warn(format!("not restored: {left}"));
        }
        if s.schema_only {
            plan.tables.clear();
            plan.sequences.clear();
        } else if index.tables.is_empty() && !plan.schema.tables.is_empty() {
            self.ctx.warn("the archive has no rows, only a schema");
        }

        let toolbox = self.psql()?;
        let dir = TempDir::new(s.temp_dir.as_deref())?;
        let mut talk = self.talk_with(database, dir.path())?;
        let files = Files {
            inside: std::mem::take(&mut talk.1),
            dir,
            toolbox,
            count: AtomicU32::new(0),
        };
        let mut talk = talk.0;
        // With several connections, there is no transaction around all of it.
        let parallel = s.jobs > 1 && plan.tables.len() > 1;
        if !parallel {
            talk.say("BEGIN;\n");
        }
        let result = match s.data_only {
            true => self.load_rows_only(&mut talk, database, archive, &plan, &files, parallel),
            false => self.load_all(&mut talk, database, archive, &mut plan, &files, parallel),
        };
        // If psql knows a reason, it was told already.
        result?;
        if !parallel {
            talk.say("COMMIT;\n");
        }
        talk.ask("")?;
        talk.end()
    }

    /// `psql`, and the files that it can read.
    pub(super) fn talk_and_files(&self, database: &str) -> Result<(Talk<'_>, Files<'_>)> {
        let toolbox = self.psql()?;
        let dir = TempDir::new(self.settings.temp_dir.as_deref())?;
        let (talk, inside) = self.talk_with(database, dir.path())?;
        let files = Files {
            dir,
            inside,
            toolbox,
            count: AtomicU32::new(0),
        };
        Ok((talk, files))
    }

    /// Puts some columns of a table of an archive into another table.
    #[allow(
        clippy::too_many_arguments,
        reason = "all of it is needed in one place"
    )]
    pub(super) fn load_into(
        &self,
        talk: &mut Talk,
        archive: &Archive,
        table: &Table,
        columns: &[usize],
        into: &Name,
        files: &Files,
        words_as_text: bool,
    ) -> Result<()> {
        let index = archive.index();
        let is_word = |ty: u32| index.types[ty as usize].kind == Kind::Enum;
        // Their list may not be there any more.
        let text = |ty: u32| match index.types[ty as usize].kind {
            Kind::Enum => Some(TEXT),
            Kind::Array(of) if is_word(of) => Some(TEXTS),
            _ => None,
        };
        let text = |ty: u32| text(ty).filter(|_| words_as_text);
        let types = columns.iter().map(|c| table.columns[*c].ty);
        let mut oids = self.oids_of(
            talk,
            archive,
            types.filter(|t| text(*t).is_none()).collect(),
        )?;
        for (ty, oid) in oids.iter_mut().enumerate() {
            *oid = text(ty as u32).unwrap_or(*oid);
        }
        let threads = self.settings.compress_threads;
        self.load_table(talk, archive, table, columns, into, &oids, files, threads)
    }

    /// `psql` that can read files in `dir`, and how it calls that directory.
    fn talk_with(&self, database: &str, dir: &std::path::Path) -> Result<(Talk<'_>, String)> {
        let mut cmd = self.command(self.psql()?, "psql", "--dbname", Some(database));
        let mount = cmd.file(&dir.to_string_lossy());
        let inside = match self.settings.container {
            // In a running container, the files go beside each other into a directory that
            // is there.
            Some(_) => {
                let name = dir.file_name().unwrap_or_default().to_string_lossy();
                format!("/tmp/{name}-")
            }
            None => format!("{}/", mount.replace('\\', "/")),
        };
        let cmd = cmd.args([
            "-X",
            "-A",
            "-t",
            "-q",
            "-w",
            "-v",
            "ON_ERROR_STOP=1",
            "-f",
            "-",
        ]);
        let mut talk = cmd.talk()?;
        talk.ask(PREPARE)?;
        Ok((talk, inside))
    }

    fn load_all(
        &self,
        talk: &mut Talk,
        database: &str,
        archive: &Archive,
        plan: &mut Plan,
        files: &Files,
        parallel: bool,
    ) -> Result<()> {
        if self.settings.replace && plan.whole {
            talk.ask(self.wipe(database)?)?;
            if archive
                .index()
                .tables
                .iter()
                .any(|t| t.role == Role::Objects)
            {
                talk.ask("SELECT lo_unlink(oid) FROM pg_catalog.pg_largeobject_metadata;\n")?;
            }
        } else if self.settings.replace {
            let all: Vec<Name> = plan.schema.tables.iter().map(|t| t.name.clone()).collect();
            let there = names(&talk.ask(there("class", "relname", "relnamespace", &all) + ";\n")?);
            if !there.is_empty() {
                let list: Vec<String> = there.iter().map(full).collect();
                // All of them at once, as they may refer to each other.
                talk.ask(format!("DROP TABLE {};\n", list.join(", ")))
                    .map_err(|e| {
                        e.with_hint(
                            "something else in the database needs the table: remove that first",
                        )
                    })?;
            }
        }
        if !plan.whole {
            self.forget_known(talk, &mut plan.schema)?;
        }
        let steps = plan.schema.steps(&plan.filled);
        run_all(talk, &steps.before)?;
        self.load_rows(talk, database, archive, plan, files, parallel)?;
        let between = Mutex::new(steps.indexes.iter());
        let next = || {
            between
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .next()
        };
        let make = |talk: &mut Talk| {
            while let Some(statements) = next() {
                run_all(talk, statements)?;
            }
            Ok(())
        };
        if parallel {
            self.together(database, files, &|talk| {
                talk.ask("SET search_path = public;\n")?;
                make(talk)
            })?;
        }
        talk.ask("SET search_path = public;\n")?;
        make(talk)?;
        run_all(talk, &steps.after)?;
        self.count_on(talk, plan)
    }

    /// Runs `work` on as many connections as there are jobs.
    fn together(
        &self,
        database: &str,
        files: &Files,
        work: &(dyn Fn(&mut Talk) -> Result<()> + Sync),
    ) -> Result<()> {
        let mut talks = Vec::new();
        for _ in 0..self.settings.jobs {
            talks.push(self.talk_with(database, files.dir.path())?.0);
        }
        std::thread::scope(|scope| {
            let run = |mut talk: Talk| {
                work(&mut talk)?;
                talk.end()
            };
            let all = talks.into_iter().map(|talk| scope.spawn(move || run(talk)));
            let all: Vec<_> = all.collect();
            let ended = all.into_iter().map(|thread| match thread.join() {
                Ok(result) => result,
                Err(_) => Err(err!(Other, "internal error")),
            });
            ended.collect::<Vec<Result<()>>>().into_iter().collect()
        })
    }

    /// Takes out what the database has already, and tables can share.
    fn forget_known(&self, talk: &mut Talk, schema: &mut Schema) -> Result<()> {
        let mut known =
            |table: &str, name: &str, space: &str, all: Vec<Name>| -> Result<Vec<Name>> {
                if all.is_empty() {
                    return Ok(all);
                }
                Ok(names(&talk.ask(there(table, name, space, &all) + ";\n")?))
            };
        let other = |schema: &Schema, kind: &str| -> Vec<Name> {
            let of_kind = schema.other.iter().filter(|o| o.kind == kind);
            of_kind.filter_map(|o| name_of(&o.name)).collect()
        };
        let mut all: Vec<Name> = schema.enums.iter().map(|x| x.name.clone()).collect();
        all.extend(schema.domains.iter().map(|x| x.name.clone()));
        all.extend(other(schema, "type"));
        let types = known("type", "typname", "typnamespace", all)?;
        let all = schema.functions.iter().map(|x| x.name.clone()).collect();
        let functions = known("proc", "proname", "pronamespace", all)?;
        let all = schema.sequences.iter().map(|x| x.name.clone()).collect();
        let sequences = known("class", "relname", "relnamespace", all)?;
        let collations = known(
            "collation",
            "collname",
            "collnamespace",
            other(schema, "collation"),
        )?;
        let spaces: Vec<Name> = schema
            .schemas
            .iter()
            .map(|x| Name::new("", &x.name))
            .collect();
        let spaces = match spaces.is_empty() {
            true => Vec::new(),
            false => names(&talk.ask(format!(
                "SELECT json_build_array('', n.nspname) FROM pg_catalog.pg_namespace n JOIN (VALUES {}) v(s, t) ON v.t=n.nspname;\n",
                rows_of(&spaces)
            ))?),
        };
        schema.enums.retain(|x| !types.contains(&x.name));
        schema.domains.retain(|x| !types.contains(&x.name));
        schema.functions.retain(|x| !functions.contains(&x.name));
        schema.sequences.retain(|x| !sequences.contains(&x.name));
        schema
            .schemas
            .retain(|x| !spaces.contains(&Name::new("", &x.name)));
        schema.other.retain(|o| {
            let name = name_of(&o.name);
            let known = match o.kind.as_str() {
                "type" => &types,
                "collation" => &collations,
                _ => return true,
            };
            !name.is_some_and(|n| known.contains(&n))
        });
        Ok(())
    }

    fn load_rows(
        &self,
        talk: &mut Talk,
        database: &str,
        archive: &Archive,
        plan: &Plan,
        files: &Files,
        parallel: bool,
    ) -> Result<()> {
        if plan.tables.is_empty() {
            return Ok(());
        }
        let index = archive.index();
        let oids = self.oids(talk, archive, plan)?;
        let mut order: Vec<&(usize, Vec<usize>)> = plan.tables.iter().collect();
        if parallel {
            let size = |i: usize| index.tables[i].groups.len();
            order.sort_by_key(|(i, _)| std::cmp::Reverse(size(*i)));
        }
        let queue = Mutex::new(order.into_iter());
        let threads = self.settings.compress_threads;
        let threads = threads.div_ceil(if parallel { self.settings.jobs } else { 1 });
        let run = |talk: &mut Talk| {
            loop {
                let next = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
                let Some((i, columns)) = next else {
                    return Ok(());
                };
                let table = &index.tables[*i];
                let into = plan.target(table);
                let load = match table.role {
                    Role::Objects => self.load_objects(talk, archive, table, &oids, files),
                    _ => {
                        self.load_table(talk, archive, table, columns, into, &oids, files, threads)
                    }
                };
                load.map_err(|e| e.context(&table.name))?;
            }
        };
        match parallel {
            true => self.together(database, files, &run),
            false => run(talk),
        }
    }

    /// The numbers that the types of the archive have in this database.
    fn oids(&self, talk: &mut Talk, archive: &Archive, plan: &Plan) -> Result<Vec<u32>> {
        let index = archive.index();
        let columns = plan.tables.iter().flat_map(|(i, columns)| {
            let table = &index.tables[*i];
            columns.iter().map(|c| table.columns[*c].ty)
        });
        self.oids_of(talk, archive, columns.collect())
    }

    fn oids_of(&self, talk: &mut Talk, archive: &Archive, mut next: Vec<u32>) -> Result<Vec<u32>> {
        let index = archive.index();
        let mut needed = vec![false; index.types.len()];
        while let Some(ty) = next.pop() {
            if !std::mem::replace(&mut needed[ty as usize], true) {
                next.extend(index.types[ty as usize].kind.inner());
            }
        }
        if index.types.is_empty() {
            return Ok(Vec::new());
        }
        let rows = index.types.iter().enumerate();
        let rows = rows.map(|(i, t)| format!("({i},{},{})", literal(&t.schema), literal(&t.name)));
        let sql = format!(
            "SELECT json_build_array(v.i, t.oid::int8, t.typarray::int8) FROM (VALUES {}) v(i, s, n) \
             JOIN pg_catalog.pg_namespace n ON n.nspname=v.s JOIN pg_catalog.pg_type t ON t.typnamespace=n.oid AND t.typname=v.n;\n",
            rows.collect::<Vec<_>>().join(",")
        );
        let (mut oids, mut arrays) = (vec![0; index.types.len()], vec![0; index.types.len()]);
        for row in pairs(&talk.ask(sql)?) {
            let n = |i: usize| row[i].as_u64().unwrap_or_default();
            if let Some(oid) = oids.get_mut(n(0) as usize) {
                *oid = n(1) as u32;
                arrays[n(0) as usize] = n(2) as u32;
            }
        }
        for (i, ty) in index.types.iter().enumerate() {
            // What a list is called depends on what else there is.
            if let Kind::Array(of) = ty.kind {
                oids[i] = arrays[of as usize];
            }
            if oids[i] == 0 && needed[i] {
                bail!(
                    NotFound,
                    "the database has no type {}.{}",
                    ty.schema,
                    ty.name
                );
            }
        }
        Ok(oids)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "all of it is needed in one place"
    )]
    fn load_table(
        &self,
        talk: &mut Talk,
        archive: &Archive,
        table: &Table,
        columns: &[usize],
        into: &Name,
        oids: &[u32],
        files: &Files,
        threads: u32,
    ) -> Result<()> {
        if table.groups.is_empty() {
            return Ok(());
        }
        let (index, into) = (archive.index(), full(into));
        let is_text = |c: &usize| {
            let ty = table.columns[*c].ty;
            index.types[ty as usize].kind == Kind::Text
        };
        let list: Vec<String> = columns
            .iter()
            .map(|c| quote(&table.columns[*c].name))
            .collect();
        // A table without columns has rows nevertheless, and then there is no list.
        let in_brackets = match list.is_empty() {
            true => String::new(),
            false => format!(" ({})", list.join(", ")),
        };
        // Text becomes what it was if the server reads it. Then all else is text too.
        let as_text = columns.iter().any(is_text);
        let how = if as_text { "" } else { " (FORMAT binary)" };
        let copy = format!("COPY {into}{in_brackets} FROM STDIN{how};\n");
        let encoding = &index.encoding;
        let copy = match encoding.as_str() {
            "UTF8" | "SQL_ASCII" => copy.into_bytes(),
            _ => encoded(talk, copy.as_bytes(), encoding)?,
        };
        let old = self.server()?.major() < 16;
        talk.say(format!("SET client_encoding = {};\n", literal(encoding)));
        let prepare = |group| {
            let fetched = archive.data.fetch(group, columns)?;
            let values = archive.data.values(table, columns, &fetched, oids)?;
            let (rows, end) = match as_text {
                false => (copy::binary(&values, fetched.rows), &b""[..]),
                true => {
                    if old {
                        text::check_old(&index.types, table, columns, &values)?;
                    }
                    let rows = text::rows(&index.types, table, columns, &values, fetched.rows)?;
                    (rows, &b"\\.\n"[..])
                }
            };
            let size = rows.len();
            Ok((files.write(&[&copy, &rows, end], self)?, size))
        };
        work::in_order(threads, table.groups.iter(), prepare, |(file, size)| {
            talk.say(format!("\\i '{}'\n", file.inside.replace('\'', "''")));
            let loaded = talk.ask("");
            files.remove(&file, self);
            loaded?;
            self.ctx.advance(size)
        })?;
        talk.say("SET client_encoding = 'UTF8';\n");
        talk.ask("")?;
        Ok(())
    }

    fn load_objects(
        &self,
        talk: &mut Talk,
        archive: &Archive,
        table: &Table,
        oids: &[u32],
        files: &Files,
    ) -> Result<()> {
        talk.ask(PIECES)?;
        for group in &table.groups {
            let fetched = archive.data.fetch(group, &[0, 1, 2])?;
            let values = archive.data.values(table, &[0, 1, 2], &fetched, oids)?;
            let rows = copy::binary(&values, fetched.rows);
            let copy = b"COPY pg_temp.drain_pieces FROM STDIN (FORMAT binary);\n";
            let file = files.write(&[copy, &rows], self)?;
            talk.say(format!("\\i '{}'\n", file.inside.replace('\'', "''")));
            let loaded = talk.ask(put_objects());
            files.remove(&file, self);
            loaded?;
            self.ctx.advance(rows.len())?;
        }
        talk.ask("DROP TABLE pg_temp.drain_pieces;\n")?;
        Ok(())
    }

    /// Lets the sequences go on from where they were.
    fn count_on(&self, talk: &mut Talk, plan: &Plan) -> Result<()> {
        for some in plan.sequences.chunks(500) {
            let rows = some.iter().map(|s| {
                let (schema, name) = (literal(&s.name.schema), literal(&s.name.name));
                format!("({schema},{name},'{}'::int8,{})", s.last, s.called)
            });
            let sql = format!(
                "SELECT json_build_array(n.nspname, c.relname, setval(c.oid::pg_catalog.regclass, v.last, v.called)) \
                 FROM (VALUES {}) v(s, n, last, called) JOIN pg_catalog.pg_namespace n ON n.nspname=v.s \
                 JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid AND c.relname=v.n AND c.relkind='S';\n",
                rows.collect::<Vec<_>>().join(",")
            );
            let done = names(&talk.ask(sql)?);
            for s in some.iter().filter(|s| !done.contains(&s.name)) {
                self.ctx
                    .warn(format!("the database has no sequence {}", s.name));
            }
        }
        Ok(())
    }

    /// Puts rows into tables that are there already.
    fn load_rows_only(
        &self,
        talk: &mut Talk,
        database: &str,
        archive: &Archive,
        plan: &Plan,
        files: &Files,
        parallel: bool,
    ) -> Result<()> {
        let index = archive.index();
        let of_rows = plan.tables.iter().map(|(i, _)| &index.tables[*i]);
        let of_rows: Vec<&Table> = of_rows.filter(|t| t.role != Role::Objects).collect();
        let mut tables: Vec<Name> = of_rows.iter().map(|t| t.name.clone()).collect();
        tables.extend(of_rows.iter().filter_map(|t| t.through.clone()));
        tables.sort();
        tables.dedup();
        if tables.is_empty() {
            return Ok(());
        }
        let found = names(&talk.ask(there("class", "relname", "relnamespace", &tables) + ";\n")?);
        let own = |name: &&Name| of_rows.iter().any(|t| t.name == **name);
        if let Some(missing) = tables.iter().filter(own).find(|t| !found.contains(t)) {
            let e = err!(NotFound, "the database has no table {missing}");
            return Err(e.with_hint("without --data-only, it is made"));
        }
        let put = self.put_off(talk, &found)?;
        run_all(talk, &put.off)?;
        if self.settings.replace {
            truncate(talk, &found)?;
        }
        let loaded = self.load_rows(talk, database, archive, plan, files, parallel);
        if parallel && loaded.is_err() {
            // Nothing undoes this otherwise.
            let _ = run_all(talk, &put.on);
        }
        loaded?;
        run_all(talk, &put.on)?;
        let filled: Vec<String> = match found.is_empty() || !plan.whole {
            true => Vec::new(),
            false => {
                let there = there("class", "relname", "relnamespace", &plan.filled);
                let there = match plan.filled.is_empty() {
                    true => Vec::new(),
                    false => names(&talk.ask(there + ";\n")?),
                };
                let filled = plan.filled.iter().filter(|v| there.contains(v));
                filled
                    .map(|v| format!("REFRESH MATERIALIZED VIEW {}", full(v)))
                    .collect()
            }
        };
        talk.ask("SET search_path = public;\n")?;
        run_all(talk, &filled)?;
        self.count_on(talk, plan)
    }

    /// Foreign keys are checked when all rows are there, and triggers do not fire.
    fn put_off(&self, talk: &mut Talk, tables: &[Name]) -> Result<Put> {
        let major = self.server()?.major();
        let list = rows_of(tables);
        let chosen = format!(
            "(SELECT c.oid FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace \
             JOIN (VALUES {list}) v(s, t) ON v.s=n.nspname AND v.t=c.relname)"
        );
        let top = if major >= 11 {
            "k.conparentid=0"
        } else {
            "true"
        };
        let from_others = match self.settings.replace {
            // A table that others refer to cannot be emptied.
            true => format!(" OR k.confrelid IN {chosen}"),
            false => String::new(),
        };
        let keys = format!(
            "SELECT json_build_array(format('ALTER TABLE %s DROP CONSTRAINT %I', k.conrelid::pg_catalog.regclass, k.conname), \
             format('ALTER TABLE %s ADD CONSTRAINT %I %s', k.conrelid::pg_catalog.regclass, k.conname, pg_get_constraintdef(k.oid)), \
             (SELECT format('COMMENT ON CONSTRAINT %I ON %s IS %L', k.conname, k.conrelid::pg_catalog.regclass, d) FROM obj_description(k.oid, 'pg_constraint') d WHERE d IS NOT NULL)) \
             FROM pg_catalog.pg_constraint k WHERE k.contype='f' AND {top} AND (k.conrelid IN {chosen}{from_others}) ORDER BY k.oid;\n"
        );
        let whole = if major >= 10 {
            "c.relkind<>'p'"
        } else {
            "true"
        };
        // Until 14, partitions have those of the whole as if they were PostgreSQL's own.
        let copied = "NOT EXISTS (SELECT 1 FROM pg_catalog.pg_constraint k WHERE k.oid=t.tgconstraint AND k.contype<>'t')";
        let triggers = format!(
            "SELECT json_build_array(format('ALTER TABLE %s DISABLE TRIGGER %I', t.tgrelid::pg_catalog.regclass, t.tgname), \
             format('ALTER TABLE %s %s TRIGGER %I', t.tgrelid::pg_catalog.regclass, CASE t.tgenabled WHEN 'O' THEN 'ENABLE' WHEN 'D' THEN 'DISABLE' \
             WHEN 'R' THEN 'ENABLE REPLICA' ELSE 'ENABLE ALWAYS' END, t.tgname)) FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid \
             WHERE (NOT t.tgisinternal OR {copied}) AND t.tgrelid IN {chosen} ORDER BY {whole}, t.tgrelid, t.tgname;\n"
        );
        let (mut off, mut on) = (Vec::new(), Vec::new());
        let text = |v: &Json| v.as_str().map(str::to_string);
        let rows = pairs(&talk.ask(triggers)?);
        off.extend(rows.iter().filter_map(|r| text(&r[0])));
        on.extend(rows.iter().filter_map(|r| text(&r[1])));
        for row in pairs(&talk.ask(keys)?) {
            off.extend(text(&row[0]));
            on.extend(text(&row[1]));
            on.extend(text(&row[2]));
        }
        Ok(Put { off, on })
    }
}

/// Sends statements past `psql`, which could find commands of its own in them.
fn run_all(talk: &mut Talk, statements: &[String]) -> Result<()> {
    for some in statements.chunks(200) {
        let rows: Vec<String> = some.iter().map(|s| format!("({})", plain(s))).collect();
        talk.ask(format!("VALUES {} \\gexec\n", rows.join(",\n")))?;
    }
    Ok(())
}

/// Asks which of these names are in a catalog.
fn there<'a>(
    table: &str,
    name: &str,
    space: &str,
    names: impl IntoIterator<Item = &'a Name>,
) -> String {
    format!(
        "SELECT DISTINCT json_build_array(n.nspname, x.{name})::text FROM pg_catalog.pg_{table} x JOIN pg_catalog.pg_namespace n ON n.oid=x.{space} \
         JOIN (VALUES {}) v(s, t) ON v.s=n.nspname AND v.t=x.{name}",
        rows_of(names)
    )
}

fn truncate(talk: &mut Talk, tables: &[Name]) -> Result<()> {
    // `ONLY` is not for tables with partitions, and these have no rows themselves.
    let sql = format!(
        "SELECT json_build_array(n.nspname, c.relname) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace \
         JOIN (VALUES {}) v(s, t) ON v.s=n.nspname AND v.t=c.relname WHERE c.relkind='r';\n",
        rows_of(tables)
    );
    let tables = names(&talk.ask(sql)?);
    let list: Vec<String> = tables.iter().map(|t| format!("ONLY {}", full(t))).collect();
    if !list.is_empty() {
        talk.ask(format!("TRUNCATE {};\n", list.join(", ")))?;
    }
    Ok(())
}
