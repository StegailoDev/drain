//! A schema as files: one, or a directory with one for each table and function.
//!
//! [`lay_out`] makes new files. [`update`] changes those that are there: only the lines
//! that say something else, so that comments, order and everything else stays as a person
//! has written it.

use super::drn::{self, File, Item, Part, Read, Scope};
use super::fingerprint as form;
use super::model::*;
use super::short::Runs;
use super::text::{self, Kind, Token, is_word};
use crate::error::{Context, Result, err};
use serde_json::Value as Json;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::ops::Range;
use std::path::Path;

/// The files of a schema, by their paths from its directory, with `/`. If it is a single
/// file, its name is empty.
pub type Files = BTreeMap<String, String>;

/// What belongs to no table of its own.
const MAIN: &str = "schema.drn";
const NOTE: &str = "-- note: ";

// ---------------------------------------------------------------------------- SQL

/// What is wrong, and in which line, counted from 0.
type Mistake = (usize, String);

/// The functions in a file of SQL, and the lines they are in.
pub fn functions(sql: &str) -> Result<Vec<(Range<usize>, Function)>, Mistake> {
    const ONLY: &str = "only functions and procedures can be in files of SQL: CREATE FUNCTION …";
    let sql = &sql.replace("\r\n", "\n");
    let list = text::tokens(sql);
    let mut starts = Vec::new();
    let mut at = 0;
    let mut places = Vec::with_capacity(list.len());
    for (i, token) in list.iter().enumerate() {
        places.push(at);
        let first = at == 0 || sql[..at].ends_with('\n');
        if first && token.is("create") && of_function(&list[i..]).is_some() {
            starts.push(i);
        }
        at += token.text.len();
    }
    let line = |at: usize| sql[..at].matches('\n').count();
    let first = starts.first().copied().unwrap_or(list.len());
    if let Some(i) = list[..first].iter().position(|t| t.kind != Kind::Space) {
        return Err((line(places[i]), ONLY.into()));
    }
    let mut found = Vec::new();
    for (n, &start) in starts.iter().enumerate() {
        let next = starts.get(n + 1).copied().unwrap_or(list.len());
        let mut end = next;
        while list[end - 1].kind == Kind::Space || list[end - 1].text == ";" {
            end -= 1;
        }
        let inside = &list[start..end];
        // The body of a function may be a list of statements without quotes.
        let atomic = inside.iter().any(|t| t.is("atomic"));
        if let Some(i) = inside
            .iter()
            .position(|t| t.text == ";")
            .filter(|_| !atomic)
        {
            return Err((line(places[start + i]), ONLY.into()));
        }
        let from = places[start];
        let last = places[end - 1] + list[end - 1].text.len();
        let definition = sql[from..last].to_string();
        let wrong = || (line(from), "expected a name and arguments".to_string());
        let (procedure, rest) = of_function(inside).ok_or_else(wrong)?;
        let (name, rest) = name_at(rest).ok_or_else(wrong)?;
        let open = rest.first().filter(|t| t.text == "(").ok_or_else(wrong)?;
        let open = open.text.as_ptr() as usize - sql.as_ptr() as usize;
        let length = text::enclosed(&sql[open..]).ok_or_else(wrong)?;
        let mut begin = line(from);
        let mut comment = None;
        if let Some(above) = begin.checked_sub(1).and_then(|n| sql.lines().nth(n))
            && let Some(note) = above.strip_prefix(NOTE)
        {
            begin -= 1;
            let note = drn::note_of(note).map_err(|e| (begin, e.to_string()))?;
            comment = Some(note);
        }
        let function = Function {
            name,
            arguments: arguments(&sql[open + 1..open + length - 1]),
            procedure,
            definition,
            comment,
        };
        found.push((begin..line(last) + 1, function));
    }
    Ok(found)
}

/// What follows `CREATE OR REPLACE FUNCTION`, and whether it is a procedure.
fn of_function<'a, 'b>(list: &'b [Token<'a>]) -> Option<(bool, &'b [Token<'a>])> {
    let mut words = list
        .iter()
        .enumerate()
        .filter(|(_, t)| t.kind != Kind::Space);
    let (_, first) = words.next()?;
    let (_, mut second) = words.next()?;
    let mut at = list.iter().skip(1).position(|t| t.kind != Kind::Space)? + 1;
    if !first.is("create") {
        return None;
    }
    if second.is("or") {
        words.next().filter(|(_, t)| t.is("replace"))?;
        (at, second) = words.next()?;
    }
    let procedure = second.is("procedure");
    (procedure || second.is("function")).then(|| (procedure, &list[at + 1..]))
}

fn name_at<'a, 'b>(list: &'b [Token<'a>]) -> Option<(Name, &'b [Token<'a>])> {
    let begin = list.iter().position(|t| t.kind != Kind::Space)?;
    let first = list[begin].name()?;
    if list.get(begin + 1)?.text == "." {
        let second = list.get(begin + 2)?.name()?;
        return Some((Name::new(first, second), &list[begin + 3..]));
    }
    let rest = &list[begin + 1..];
    let open = rest.iter().position(|t| t.kind != Kind::Space)?;
    Some((Name::public(first), &rest[open..]))
}

/// Arguments without their defaults, which do not tell functions apart.
fn arguments(sql: &str) -> String {
    let mut out = String::new();
    let (mut depth, mut skip) = (0, false);
    for token in text::tokens(sql) {
        if token.kind == Kind::Symbol {
            match token.text {
                "(" | "[" => depth += 1,
                ")" | "]" => depth -= 1,
                "," if depth == 0 => {
                    skip = false;
                    out.truncate(out.trim_end().len());
                }
                "=" | ":=" if depth == 0 => skip = true,
                _ => {}
            }
        }
        skip |= depth == 0 && token.is("default");
        match token.kind {
            _ if skip => {}
            Kind::Space if out.is_empty() || out.ends_with(' ') => {}
            Kind::Space => out.push(' '),
            _ => out += token.text,
        }
    }
    out.trim().to_string()
}

fn function_sql(f: &Function) -> String {
    let note = match &f.comment {
        Some(comment) => format!("{NOTE}{}\n", drn::note_text(comment)),
        None => String::new(),
    };
    format!("{note}{};\n", f.definition)
}

// ---------------------------------------------------------------------------- disk

/// Reads a file, or all of a directory.
pub fn from_disk(path: &Path) -> Result<Files> {
    let mut files = Files::new();
    if path.is_dir() {
        collect(path, "", &mut files)?;
        if files.is_empty() {
            return Err(err!(
                NotFound,
                "{}: there is no schema in this directory",
                path.display()
            ));
        }
    } else {
        files.insert(String::new(), read_text(path)?);
    }
    Ok(files)
}

/// Whether a file in a directory belongs to its schema.
pub fn belongs(path: &str) -> bool {
    let hidden = path.split('/').any(|part| part.starts_with('.'));
    !hidden && (path.ends_with(".drn") || path.ends_with(".sql"))
}

fn read_text(path: &Path) -> Result<String> {
    let bytes = fs::read(path).context(path.display())?;
    let text = String::from_utf8(bytes).map_err(|_| err!(Syntax, "this is no text"));
    text.context(path.display())
}

fn collect(dir: &Path, before: &str, files: &mut Files) -> Result<()> {
    for entry in fs::read_dir(dir).context(dir.display())? {
        let entry = entry.context(dir.display())?;
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let inside = format!("{before}{name}");
        if path.is_dir() {
            if !name.starts_with('.') {
                collect(&path, &format!("{inside}/"), files)?;
            }
        } else if belongs(&name) {
            files.insert(inside, read_text(&path)?);
        }
    }
    Ok(())
}

pub fn parse(files: &Files) -> Result<Read> {
    let list: Vec<File> = files
        .iter()
        .map(|(path, text)| File { path, text })
        .collect();
    drn::read(&list)
}

/// Like [`parse`], with errors that name the files as they are on the disk.
pub fn parse_at(path: &Path, files: &Files) -> Result<Read> {
    let path = path.to_string_lossy().replace('\\', "/");
    let path = path.trim_end_matches('/');
    let full = |inside: &String| match inside.is_empty() {
        true => path.to_string(),
        false => format!("{path}/{inside}"),
    };
    let names: Vec<String> = files.keys().map(full).collect();
    let list: Vec<File> = names
        .iter()
        .zip(files.values())
        .map(|(path, text)| File { path, text })
        .collect();
    drn::read(&list)
}

// ---------------------------------------------------------------------------- layout

/// A name that every computer can have in a path.
fn in_path(name: &str) -> String {
    let fine = |c: char| is_word(c) && c != '$' || c == '-';
    let mut out: String = name
        .chars()
        .map(|c| if fine(c) { c } else { '_' })
        .collect();
    let lower = out.to_lowercase();
    let device = ["con", "prn", "aux", "nul"].contains(&lower.as_str())
        || lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.ends_with(|c: char| c.is_ascii_digit());
    if device || out.is_empty() {
        out.push('_');
    }
    out
}

/// The schema that the names in a file are in, and the file.
fn home(schema: &Schema, scope: &Scope, item: &Item) -> (String, String) {
    let place = |name: &Name, end: &str| {
        let file = in_path(&name.name);
        let path = match name.is_public() {
            true => format!("{file}.{end}"),
            false => format!("{}/{file}.{end}", in_path(scope.short(&name.schema))),
        };
        (name.schema.clone(), path)
    };
    match item {
        Item::Table(t) | Item::WholeTable(t) => place(&t.name, "drn"),
        Item::View(v) => place(&v.name, "drn"),
        Item::Function(f) => place(&f.name, "sql"),
        Item::Trigger(t) if schema.table(&t.on).is_some() => place(&t.on, "drn"),
        Item::Trigger(t) if schema.views.iter().any(|v| v.name == t.on) => place(&t.on, "drn"),
        _ => ("public".into(), MAIN.into()),
    }
}

/// How something is written in a file.
fn item_text(schema: &Schema, scope: &Scope, path: &str, item: &Item) -> String {
    match item {
        Item::Function(f) if path.ends_with(".sql") => function_sql(f),
        _ => drn::write(schema, scope, item),
    }
}

/// New files, one for each table, view and function.
pub fn lay_out(schema: &Schema) -> Files {
    lay_out_as(schema, &Scope::of(schema, &BTreeMap::new()))
}

fn lay_out_as(schema: &Schema, scope: &Scope) -> Files {
    let mut files = Files::from([(MAIN.to_string(), drn::head(scope, true))]);
    // Not every computer knows `a` and `A` apart.
    let mut known: HashMap<String, (String, String)> =
        HashMap::from([(MAIN.into(), ("public".into(), MAIN.into()))]);
    let mut before = None;
    for item in drn::items(schema) {
        let (area, path) = home(schema, scope, &item);
        let (area, path) = known
            .entry(path.to_lowercase())
            .or_insert((area, path))
            .clone();
        let scope = scope.inside(&area);
        let text = files.entry(path.clone()).or_insert_with(|| {
            let sql = path.ends_with(".sql");
            if sql {
                String::new()
            } else {
                drn::head(&scope, false)
            }
        });
        let kind = std::mem::discriminant(&item);
        let close = item.is_short() && before == Some(kind);
        before = Some(kind);
        if !text.is_empty() && !close {
            text.push('\n');
        }
        *text += &item_text(schema, &scope, &path, &item);
    }
    files
}

// ---------------------------------------------------------------------------- update

/// The files for another state of the schema, with as few changes as there can be.
pub fn update(files: &Files, schema: &Schema) -> Files {
    let single = files.len() == 1 && files.contains_key("");
    let new = |known| {
        let scope = Scope::of(schema, known);
        match single {
            true => Files::from([(String::new(), drn::print_as(schema, &scope))]),
            false => lay_out_as(schema, &scope),
        }
    };
    let Ok(old) = parse(files) else {
        return new(&BTreeMap::new());
    };
    let known = &old.scopes[0].aliases;
    let keys: HashSet<String> = drn::items(schema).iter().map(Item::key).collect();
    if !old.places.iter().any(|p| keys.contains(&p.key)) {
        return new(known);
    }
    let wanted = schema.fingerprint();
    for whole in [false, true] {
        let changed = Update {
            files,
            old: &old,
            schema,
            scope: Scope::of(schema, known),
            whole,
        }
        .run();
        // Names that nobody has written may depend on all the others.
        if parse(&changed).is_ok_and(|r| r.schema.fingerprint() == wanted) {
            return changed;
        }
    }
    new(known)
}

/// A piece of a file.
struct Piece {
    /// What it is about. `None` for lines between things.
    key: Option<String>,
    lines: Vec<String>,
}

struct Update<'a> {
    files: &'a Files,
    old: &'a Read,
    schema: &'a Schema,
    scope: Scope,
    /// Write all of a table again if something in it has changed.
    whole: bool,
}

fn lines_of(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

impl Update<'_> {
    fn run(&self) -> Files {
        let paths: Vec<&String> = self.files.keys().collect();
        let mut pieces: Vec<Vec<Piece>> = Vec::new();
        for (number, text) in self.files.values().enumerate() {
            let text = text.replace("\r\n", "\n");
            let lines = lines_of(&text);
            let mut list = Vec::new();
            let mut at = 0;
            let between = |list: &mut Vec<Piece>, range: Range<usize>| {
                if !range.is_empty() {
                    list.push(Piece {
                        key: None,
                        lines: lines[range].to_vec(),
                    });
                }
            };
            for place in self.old.places.iter().filter(|p| p.file == number) {
                between(&mut list, at..place.lines.start);
                at = place.lines.end;
                list.push(Piece {
                    key: Some(place.key.clone()),
                    lines: lines[place.lines.clone()].to_vec(),
                });
            }
            between(&mut list, at..lines.len());
            pieces.push(list);
        }
        let items = drn::items(self.schema);
        let mut new: HashMap<String, &Item> = items.iter().map(|i| (i.key(), i)).collect();
        // A trigger that has a line in its table may also stand alone.
        let triggers: Vec<Item> = self.schema.triggers.iter().map(Item::Trigger).collect();
        let places = self.old.places.iter().map(|p| &p.key);
        let apart: HashSet<&String> = places.filter(|key| key.starts_with("trigger ")).collect();
        for trigger in &triggers {
            if apart.contains(&trigger.key()) {
                new.insert(trigger.key(), trigger);
            }
        }
        let all = drn::items(&self.old.schema);
        let triggers = self.old.schema.triggers.iter().map(Item::Trigger);
        let old: HashMap<String, Item> = triggers.chain(all).map(|i| (i.key(), i)).collect();
        for (number, list) in pieces.iter_mut().enumerate() {
            self.change(number, paths[number], list, (&old, &new), &apart);
        }
        let mut out: Vec<(String, Vec<Piece>)> = Vec::new();
        for (path, list) in paths.iter().zip(pieces) {
            out.push((path.to_string(), list));
        }
        let there: HashSet<String> = self.old.places.iter().map(|p| p.key.clone()).collect();
        let mut before: Option<&Item> = None;
        for item in &items {
            if !there.contains(&item.key()) {
                self.insert(&mut out, item, before);
            }
            before = Some(item);
        }
        let mut files = Files::new();
        for (path, list) in out {
            let had = self.files.get(&path);
            let had_items = self
                .old
                .places
                .iter()
                .any(|p| paths.get(p.file).is_some_and(|x| **x == path));
            let empty = !list.iter().any(|p| p.key.is_some());
            // The main file has to say the version.
            if empty && had_items && !path.is_empty() && path != MAIN {
                continue;
            }
            let lines: Vec<String> = list.into_iter().flat_map(|p| p.lines).collect();
            let mut text = lines.join("\n");
            text.truncate(text.trim_end_matches('\n').len());
            text.push('\n');
            if had.is_some_and(|t| t.contains("\r\n")) {
                text = text.replace('\n', "\r\n");
            }
            files.insert(path, text);
        }
        files
    }

    fn scope(&self, number: usize) -> Scope {
        self.scope.inside(&self.old.scopes[number].area)
    }

    /// Brings all that a file has to the new state.
    fn change(
        &self,
        number: usize,
        path: &str,
        list: &mut Vec<Piece>,
        (old, new): (&HashMap<String, Item>, &HashMap<String, &Item>),
        apart: &HashSet<&String>,
    ) {
        let scope = self.scope(number);
        let mut i = 0;
        while i < list.len() {
            let Some(key) = list[i].key.clone() else {
                i += 1;
                continue;
            };
            let Some(item) = new.get(&key) else {
                list.remove(i);
                take_out(list, i);
                continue;
            };
            let place = self.old.places.iter().find(|p| p.key == key);
            let old = old.get(&key);
            let changed = match (item, old) {
                (Item::WholeTable(t), Some(Item::WholeTable(before))) => place
                    .and_then(|place| self.table(before, t, place, &list[i].lines, &scope, apart)),
                (_, Some(old)) if item_form(old) == item_form(item) => None,
                _ => Some(lines_of(&item_text(self.schema, &scope, path, item))),
            };
            if let Some(lines) = changed {
                list[i].lines = lines;
            }
            i += 1;
        }
    }

    /// The lines of a table, if they have to change.
    fn table(
        &self,
        old: &Table,
        new: &Table,
        place: &drn::Place,
        lines: &[String],
        scope: &Scope,
        apart: &HashSet<&String>,
    ) -> Option<Vec<String>> {
        let (was, is) = (
            part_forms(&self.old.schema, old),
            part_forms(self.schema, new),
        );
        let start = place.lines.start;
        // What is there, and whether it can stay.
        struct Here<'a> {
            keys: &'a [String],
            range: Range<usize>,
            comment: Option<&'a str>,
            /// What takes its place. Nothing, if it goes.
            by: Option<Option<usize>>,
        }
        let mut here: Vec<Here> = Vec::new();
        for (i, part) in place.parts.iter().enumerate() {
            let next = place.parts.get(i + 1);
            let mut end = next.map_or(lines.len(), |p| p.line - start);
            let own = |line: &String| {
                let text = line.trim_start();
                let deeper = line.len() - text.len() > place.indent;
                !text.is_empty() && (deeper || !text.starts_with('#'))
            };
            while end > part.line - start + 1 && !own(&lines[end - 1]) {
                end -= 1;
            }
            let same = |key: &String| is.get(key).is_some_and(|form| was.get(key) == Some(form));
            here.push(Here {
                keys: &part.keys,
                range: part.line - start..end,
                comment: part.comment.as_deref(),
                by: (!part.keys.iter().all(same)).then_some(None),
            });
        }
        let mut parts: Vec<Part> = drn::parts(self.schema, scope, new);
        parts.retain(|p| {
            let trigger = p.keys[0].starts_with("trigger ");
            !trigger || !apart.contains(&format!("{} on {}", p.keys[0], new.name))
        });
        // Write anew what no line says any more, until everything is said once.
        let mut written: Vec<usize> = Vec::new();
        let old: Vec<&String> = here.iter().flat_map(|h| h.keys).collect();
        let new = |p: &Part| p.keys.iter().any(|key| !old.contains(&key));
        if here.iter().all(|h| h.by.is_none()) && !parts.iter().any(new) {
            return None;
        }
        loop {
            let said = |key: &String| {
                here.iter().any(|h| h.by.is_none() && h.keys.contains(key))
                    || written.iter().any(|i| parts[*i].keys.contains(key))
            };
            let missing = (0..parts.len())
                .find(|i| !written.contains(i) && (self.whole || !parts[*i].keys.iter().all(said)));
            let Some(i) = missing else { break };
            written.push(i);
            for h in &mut here {
                if h.by.is_none() && h.keys.iter().any(|k| parts[i].keys.contains(k)) {
                    h.by = Some(None);
                }
            }
        }
        let mut free = written.clone();
        free.sort_unstable();
        // The first key says what a line is mainly about.
        for h in here.iter_mut().filter(|h| h.by.is_some()) {
            let found = free
                .iter()
                .position(|i| h.keys.contains(&parts[*i].keys[0]));
            h.by = Some(found.map(|at| free.remove(at)));
        }
        let indent = match place.indent {
            0 => 2,
            n => n,
        };
        let text = |i: usize, comment: Option<&str>| -> Vec<String> {
            let mut lines = lines_of(&parts[i].text);
            for line in &mut lines {
                *line = format!("{}{}", " ".repeat(indent - 2.min(indent)), line);
                if indent < 2 {
                    *line = line[2 - indent..].to_string();
                }
            }
            if let (Some(comment), Some(first)) = (comment, lines.first_mut()) {
                *first += &format!("  {comment}");
            }
            lines
        };
        // Blocks of lines, each with what it says.
        let mut blocks: Vec<(Vec<&str>, Vec<String>)> = Vec::new();
        let mut at = 0;
        for h in &here {
            if at < h.range.start {
                blocks.push((Vec::new(), lines[at..h.range.start].to_vec()));
            }
            at = h.range.end;
            match h.by {
                None => {
                    let keys = h.keys.iter().map(String::as_str).collect();
                    blocks.push((keys, lines[h.range.clone()].to_vec()));
                }
                Some(Some(i)) => {
                    let keys = parts[i].keys.iter().map(String::as_str).collect();
                    blocks.push((keys, text(i, h.comment)));
                }
                Some(None) => {}
            }
        }
        if at < lines.len() {
            blocks.push((Vec::new(), lines[at..].to_vec()));
        }
        for i in free {
            // Behind what comes before it in the usual order.
            let after = parts[..i].iter().rev().find_map(|p| {
                let has = |(keys, _): &(Vec<&str>, _)| keys.contains(&p.keys[0].as_str());
                blocks.iter().rposition(has)
            });
            let keys = parts[i].keys.iter().map(String::as_str).collect();
            blocks.insert(after.unwrap_or(0) + 1, (keys, text(i, None)));
        }
        Some(blocks.into_iter().flat_map(|(_, lines)| lines).collect())
    }

    /// Puts something new where its like is.
    fn insert(&self, out: &mut Vec<(String, Vec<Piece>)>, item: &Item, before: Option<&Item>) {
        let (area, mut path) = home(self.schema, &self.scope, item);
        let mut area = area;
        let has = |list: &[Piece], key: &str| {
            let found = |p: &Piece| p.key.as_deref() == Some(key);
            list.iter().rposition(found)
        };
        if self.files.contains_key("") {
            (area, path) = ("public".into(), String::new());
        } else if let Some(there) = self.neighbours(item) {
            path = there;
        } else if let Some((known, _)) = out
            .iter()
            .find(|(p, _)| p.to_lowercase() == path.to_lowercase())
        {
            path = known.clone();
        }
        if let Some(number) = self.files.keys().position(|p| *p == path) {
            area = self.old.scopes[number].area.clone();
        } else if let Some((_, first)) = out.iter().find(|(p, _)| *p == path)
            && let Some(key) = first.iter().find_map(|p| p.key.as_deref())
            && let Some(first) = drn::items(self.schema).iter().find(|i| i.key() == key)
        {
            area = home(self.schema, &self.scope, first).0;
        }
        let scope = self.scope.inside(&area);
        let piece = Piece {
            key: Some(item.key()),
            lines: lines_of(&item_text(self.schema, &scope, &path, item)),
        };
        let blank = || Piece {
            key: None,
            lines: vec![String::new()],
        };
        let at = out.iter().position(|(p, _)| *p == path);
        let list = match at {
            Some(at) => &mut out[at].1,
            None => {
                let head = match path.ends_with(".sql") {
                    true => String::new(),
                    false => drn::head(&scope, false),
                };
                let head = Piece {
                    key: None,
                    lines: lines_of(&head),
                };
                out.push((path, vec![head]));
                &mut out.last_mut().expect("it was pushed").1
            }
        };
        let close = before.is_some_and(|b| {
            item.is_short() && std::mem::discriminant(b) == std::mem::discriminant(item)
        });
        // Behind the one before it, or else the last thing.
        let after = before
            .and_then(|b| has(list, &b.key()))
            .or_else(|| list.iter().rposition(|p| p.key.is_some()))
            .or_else(|| {
                let said = |p: &Piece| p.lines.iter().any(|l| !l.is_empty());
                list.iter().rposition(said)
            });
        let Some(after) = after else {
            return list.push(piece);
        };
        if close {
            return list.insert(after + 1, piece);
        }
        list.insert(after + 1, blank());
        list.insert(after + 2, piece);
        // A header may have brought its own.
        if list[after].key.is_none() && list[after].lines.last().is_some_and(String::is_empty) {
            list.remove(after + 1);
        }
    }

    /// The file that all others of its kind and schema share, if somebody wants it so.
    fn neighbours(&self, item: &Item) -> Option<String> {
        let kind = std::mem::discriminant(item);
        let (area, _) = home(self.schema, &self.scope, item);
        let old = &self.old.schema;
        let like = drn::items(old)
            .into_iter()
            .filter(|i| std::mem::discriminant(i) == kind && home(old, &self.scope, i).0 == area)
            .filter_map(|i| self.old.places.iter().find(|p| p.key == i.key()));
        let files: Vec<usize> = like.map(|p| p.file).collect();
        let first = files.first()?;
        let shared = files.len() > 1 && files.iter().all(|f| f == first);
        shared.then(|| self.files.keys().nth(*first).cloned())?
    }
}

/// After something has gone: what was said about it above, and one of two empty lines.
fn take_out(list: &mut [Piece], at: usize) {
    let blank = |line: &String| line.trim().is_empty();
    if let Some(above) = at.checked_sub(1).and_then(|i| list.get_mut(i))
        && above.key.is_none()
    {
        while above
            .lines
            .last()
            .is_some_and(|l| l.starts_with('#') || l.starts_with("--") && !l.starts_with(NOTE))
        {
            above.lines.pop();
        }
        let more = above.lines.last().is_some_and(blank);
        if let Some(below) = list.get_mut(at)
            && more
            && below.key.is_none()
            && below.lines.first().is_some_and(blank)
        {
            below.lines.remove(0);
        }
    }
}

/// What each line of a table stands for, in a form that can be compared.
fn part_forms(schema: &Schema, t: &Table) -> HashMap<String, Json> {
    let mut forms = HashMap::new();
    if let Json::Object(own) = form::table_itself(t) {
        for (key, value) in own {
            let key = match key.as_str() {
                "partition_by" => "partition by",
                "partition" | "partition_of" => "partition of",
                "comment" => "note",
                other => other,
            };
            let both = forms
                .entry(key.to_string())
                .or_insert(Json::Array(Vec::new()));
            if let Json::Array(list) = both {
                list.push(value);
            }
        }
    }
    let mut add = |item: Item, form: Json| forms.insert(item.key(), form);
    for c in &t.columns {
        add(Item::Column(t, c), form::column(c));
    }
    if let Some(k) = &t.primary_key {
        add(Item::PrimaryKey(t, k), form::key(k));
    }
    for k in &t.uniques {
        add(Item::Unique(t, k), form::key(k));
    }
    for c in &t.checks {
        add(Item::Check(t, c), form::check(c));
    }
    for k in &t.foreign_keys {
        add(Item::ForeignKey(t, k), form::foreign_key(k));
    }
    for c in &t.constraints {
        add(Item::Constraint(c), form::constraint(c));
    }
    for i in &t.indexes {
        add(Item::Index(t, i), form::index(i));
    }
    for x in schema.triggers.iter().filter(|x| x.on == t.name) {
        if Runs::of(x).is_some() {
            forms.insert(format!("trigger {}", x.name), form::trigger(x));
        }
    }
    forms
}

fn item_form(item: &Item) -> Json {
    match item {
        Item::Namespace(x) => form::namespace(x),
        Item::Extension(x) => form::extension(x),
        Item::Enum(x) => form::words(x),
        Item::Domain(x) => form::domain(x),
        Item::Sequence(x) => form::sequence(x),
        Item::View(x) => form::view(x),
        Item::Function(x) => form::function(x),
        Item::Trigger(x) => form::trigger(x),
        Item::Other(x) => form::other(x),
        // Tables are compared line by line.
        _ => Json::Null,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONE: &str = "\
# The shop
drn 2

schema trade = \"shop.trade\"

enum mood: good | bad

# People who buy
users  # all of them
    # The key
    id: bigint key   # counted
    name:str
    mail: str?
    check: id > 0

# Old
gone
    a: int

trade.orders
    user: -> users
    index:  user
    note: Sales
";

    fn one(text: &str) -> Files {
        Files::from([(String::new(), text.to_string())])
    }

    /// Changes a schema, and the files with it.
    fn change(files: &Files, with: impl Fn(&mut Schema)) -> Files {
        let mut schema = parse(files).unwrap().schema;
        with(&mut schema);
        schema.sort();
        let new = update(files, &schema);
        assert_eq!(parse(&new).unwrap().schema, schema);
        new
    }

    fn table<'a>(s: &'a mut Schema, name: &str) -> &'a mut Table {
        s.tables.iter_mut().find(|t| t.name.name == name).unwrap()
    }

    #[test]
    fn leaves_lines_alone() {
        let files = one(ONE);
        assert_eq!(change(&files, |_| ()), files);

        let new = change(&files, |s| {
            let users = table(s, "users");
            users.columns[0].ty = Type::Int;
            users.columns.insert(2, Column::new("age", Type::Int));
            users.columns.push(Column::new("born", Type::Date));
            users
                .uniques
                .push(Key::new("users_mail_key", vec!["mail".into()]));
            table(s, "orders").columns[0].ty = Type::Int;
            table(s, "orders").comment = Some("All sales".into());
            s.tables.retain(|t| t.name.name != "gone");
            let mut new = Table::new(Name::new("shop.trade", "lines"));
            new.columns.push(Column::new("n", Type::Int));
            s.tables.push(new);
            s.enums.push(Enum {
                name: Name::public("size"),
                values: vec!["s".into(), "m".into()],
                comment: None,
            });
        });
        // `orders.user` has the type of what it points to, and is the same line.
        let expected = ONE
            .replace(
                "enum mood: good | bad\n",
                "enum mood: good | bad\nenum size: s | m\n",
            )
            .replace(
                "    id: bigint key   # counted",
                "    id: int(> 0) key  # counted",
            )
            .replace("    name:str\n", "    name:str\n    age: int\n")
            .replace(
                "    mail: str?\n    check: id > 0\n",
                "    mail: str? unique\n    born: date\n",
            )
            .replace("# Old\ngone\n    a: int\n\n", "trade.lines\n  n: int\n\n")
            .replace("note: Sales", "note: All sales");
        assert_eq!(new[""], expected);

        // The ends of lines are those of the file.
        let windows = one(&ONE.replace('\n', "\r\n"));
        let new = change(&windows, |s| table(s, "gone").columns[0].ty = Type::Text);
        assert_eq!(
            new[""],
            ONE.replace("a: int", "a: str").replace('\n', "\r\n")
        );
    }

    fn function(name: &str, body: &str) -> Function {
        Function {
            name: Name::new("shop.trade", name),
            arguments: "a integer".into(),
            procedure: false,
            definition: format!(
                "CREATE OR REPLACE FUNCTION \"shop.trade\".{name}(a integer DEFAULT 1)\n AS $$ {body} $$"
            ),
            comment: Some("Does\nit".into()),
        }
    }

    #[test]
    fn a_directory() {
        let mut schema = drn::parse(ONE).unwrap();
        schema.functions = vec![function("f", "1")];
        for name in ["Users", "aux"] {
            schema.tables.push(Table::new(Name::public(name)));
        }
        schema.sort();
        let files = lay_out(&schema);
        assert_eq!(parse(&files).unwrap().schema, schema);
        let paths: Vec<&str> = files.keys().map(String::as_str).collect();
        // Not every computer can have `users` beside `Users`.
        assert_eq!(
            paths,
            [
                "Users.drn",
                "aux_.drn",
                "gone.drn",
                "schema.drn",
                "trade/f.sql",
                "trade/orders.drn"
            ]
        );
        assert_eq!(
            files["trade/orders.drn"],
            "in trade\n\norders\n  note: Sales\n  user: -> public.users\n  index: user\n"
        );
        assert!(files["trade/f.sql"].starts_with("-- note: \"Does\\nit\"\nCREATE OR"));

        let new = change(&files, |s| {
            s.functions[0] = function("f", "2");
            s.functions.push(function("g", "3"));
            s.tables.retain(|t| t.name.name != "gone");
            s.triggers.push(Trigger {
                name: "f".into(),
                on: Name::public("users"),
                definition: "CREATE TRIGGER f BEFORE INSERT ON users FOR EACH ROW EXECUTE FUNCTION \"shop.trade\".f()".into(),
                fires: Fires::Usually,
                comment: None,
            });
        });
        assert!(!new.contains_key("gone.drn"));
        assert!(new["trade/f.sql"].contains("$$ 2 $$;\n"));
        assert!(new["trade/g.sql"].contains("$$ 3 $$;\n"));
        assert!(new["Users.drn"].ends_with("  before insert: trade.f()\n"));
        for same in ["schema.drn", "trade/orders.drn", "aux_.drn"] {
            assert_eq!(new[same], files[same]);
        }

        // Somebody has all tables of a schema in one file.
        let mut files = files;
        let orders = files.remove("trade/orders.drn").unwrap();
        files.insert("money.drn".into(), format!("{orders}\nlines\n  a: int\n"));
        let new = change(&files, |s| {
            s.tables.push(Table::new(Name::new("shop.trade", "more")));
        });
        assert!(new["money.drn"].ends_with("\n\nmore\n"));
        assert_eq!(new.len(), files.len());
    }

    #[test]
    fn names_that_are_new() {
        // A file that has nothing in common with the schema is written anew.
        let schema = drn::parse(ONE).unwrap();
        let new = update(&one("other\n  a: int\n"), &schema);
        assert_eq!(new[""], schema.to_text());
        assert_eq!(update(&one("what is this"), &schema)[""], schema.to_text());
        // A trigger that stands alone stays so.
        let alone = "t\n  a: int\n\ntrigger x on t\n  sql:\n    CREATE TRIGGER x BEFORE INSERT ON t FOR EACH ROW EXECUTE FUNCTION f()\n";
        let new = change(&one(alone), |s| {
            s.tables[0].columns.push(Column::new("b", Type::Int));
        });
        assert_eq!(new[""], alone.replace("a: int\n", "a: int\n  b: int\n"));
    }
}
