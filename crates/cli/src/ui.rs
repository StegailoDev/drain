//! Terminal output: results on stdout, everything else on stderr. With `--json`, all
//! of it is on stdout, one object per line.

use crate::Failure;
use crate::update::Update;
use drain::{
    Backup, Check, Derived, Diff, Event, Exported, Generated, Init, Migrated, Pruned, Rehearsed,
    Restored, Run, Tool, Verified,
};
use serde_json::json;
use std::fmt::Write as _;
use std::io::{IsTerminal, Write};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[derive(Default)]
pub struct Output {
    pub verbose: bool,
    pub quiet: bool,
    pub progress: bool,
    pub json: bool,
}

pub struct Ui {
    output: Output,
    tty: bool,
    status: Mutex<Status>,
}

/// The single updating progress line.
#[derive(Default)]
struct Status {
    shown: bool,
    last: Duration,
}

impl Ui {
    pub fn new(output: Output) -> Self {
        Self {
            output,
            tty: std::io::stderr().is_terminal(),
            status: Mutex::default(),
        }
    }

    pub fn json(&self) -> bool {
        self.output.json
    }

    pub fn event(&self, event: Event<'_>) {
        let o = &self.output;
        match event {
            Event::Warning(text) if o.json => print_json("warning", json!({ "message": text })),
            Event::Warning(text) => {
                self.line(&format!("drain: {} {text}", paint(YELLOW, "warning:")));
            }
            Event::Info(text) if o.verbose && o.json => {
                print_json("info", json!({ "message": text }));
            }
            Event::Info(text) if o.verbose => self.line(&format!("drain: {text}")),
            Event::Progress { bytes, elapsed } => self.progress(bytes, elapsed),
            _ => {}
        }
    }

    /// Removes the progress line.
    pub fn finish(&self) {
        if let Ok(mut status) = self.status.lock() {
            clear(&mut status);
        }
    }

    fn line(&self, text: &str) {
        self.finish();
        eprintln!("{text}");
    }

    /// "1.2 GiB read, 85 MiB/s, 14 s"
    fn progress(&self, bytes: u64, elapsed: Duration) {
        let o = &self.output;
        // Programs and logs have to ask for it, and get less.
        let live = self.tty && knows_sequences() && !o.json;
        if o.quiet || !(live || o.progress) {
            return;
        }
        let Ok(mut status) = self.status.lock() else {
            return;
        };
        if !live && elapsed < status.last + Duration::from_secs(2) {
            return;
        }
        status.last = elapsed;
        let rate = bytes as f64 / elapsed.as_secs_f64().max(0.001);
        if o.json {
            let elapsed = elapsed.as_secs_f64();
            return print_json("progress", json!({ "bytes": bytes, "elapsed_s": elapsed }));
        }
        let text = format!(
            "{}, {}/s, {}",
            human(bytes),
            human(rate as u64),
            time(elapsed)
        );
        if live {
            status.shown = true;
            // Without wrapping, so that it stays one line in a narrow window.
            eprint!("\r\x1b[?7l{text}\x1b[K\x1b[?7h");
            let _ = std::io::stderr().flush();
        } else {
            eprintln!("{text}");
        }
    }

    /// The result of a command: JSON, or text for people.
    fn result(&self, event: &str, json: &str, text: impl FnOnce() -> String) {
        self.finish();
        if self.output.json {
            print_line(&format!("{{\"event\":\"{event}\",{}", &json[1..]));
        } else if !self.output.quiet {
            print_line(text().trim_end());
        }
    }

    pub fn backup(&self, b: &Backup) {
        self.result("backup", &b.to_json(), || {
            let run = &b.run;
            let mut text = format!(
                "{}  {} {}, {}, {}\n",
                run.label(),
                run.engine,
                run.version,
                human(run.size()),
                time(b.elapsed)
            );
            for p in &b.places {
                let _ = match &p.error {
                    Some(e) => writeln!(text, "  {}  {} {e}", p.place, paint(RED, "failed:")),
                    None => writeln!(
                        text,
                        "  {}  {} stored{}",
                        p.place,
                        human(p.stored),
                        removed(&p.removed)
                    ),
                };
            }
            text
        });
    }

    pub fn restored(&self, r: &Restored) {
        self.result("restore", &r.to_json(), || {
            let parts = r
                .parts
                .iter()
                .map(|p| p.database.as_deref().unwrap_or(&p.format));
            let parts = parts.collect::<Vec<_>>().join(", ");
            format!(
                "restored {parts}: {} in {}",
                human(r.bytes),
                time(r.elapsed)
            )
        });
    }

    pub fn verified(&self, v: &Verified) {
        self.result("verify", &v.to_json(), || {
            let what = match v.contents {
                true => "all of it can be read",
                false => "the files are undamaged; to read the contents too, give the key",
            };
            format!("{}: {what} ({})", v.run.label(), time(v.elapsed))
        });
    }

    pub fn pruned(&self, p: &Pruned, dry_run: bool) {
        self.result("prune", &p.to_json(), || {
            let mut text = String::new();
            for run in &p.runs {
                let _ = writeln!(text, "{}", run.label());
            }
            let what = if dry_run {
                "would be removed"
            } else {
                "removed"
            };
            let n = p.runs.len();
            text + &format!("{} {what} from {}, {}", backups(n), p.place, human(p.bytes))
        });
    }

    pub fn list(&self, runs: &[Run]) {
        if self.output.json {
            for run in runs {
                self.result("run", &run.to_json(), String::new);
            }
            return;
        }
        if runs.is_empty() {
            return self.line("there are no backups");
        }
        let mut rows =
            vec![["ID", "NAME", "DATABASE", "MODE", "SIZE", "STORED", ""].map(String::from)];
        for r in runs {
            rows.push([
                r.id.clone(),
                r.name.clone(),
                format!("{} {}", r.engine, r.version),
                if r.incremental { "incremental" } else { "full" }.into(),
                human(r.size()),
                human(r.stored),
                about(r),
            ]);
        }
        print_table(&rows);
    }

    pub fn tools(&self, tools: &[Tool]) {
        if self.output.json {
            for tool in tools {
                self.result("tool", &tool.to_json(), String::new);
            }
            return;
        }
        if tools.is_empty() {
            return self.line("there are none yet: drain gets what it needs when it needs it");
        }
        let row = |t: &Tool| {
            let from = if t.own { "drain" } else { "system" };
            [
                t.engine.into(),
                format!("{} {}", t.program, t.version),
                from.into(),
                t.path.display().to_string(),
            ]
        };
        let mut rows = vec![["DATABASE", "PROGRAM", "FROM", "PATH"].map(String::from)];
        rows.extend(tools.iter().map(row));
        print_table(&rows);
    }

    pub fn check(&self, c: &Check) {
        self.result("check", &c.to_json(), || {
            let mut text = format!("{} {}  {}\n", c.engine, c.version, c.source);
            let mut row = |name: &str, value: &str| {
                let _ = writeln!(text, "  {name:<10}{value}");
            };
            if let Some(tls) = &c.tls {
                row("tls", tls);
            }
            if let Some(size) = c.size {
                row("size", &human(size));
            }
            if let Some(tool) = &c.tool {
                row("tool", tool);
            }
            for part in &c.parts {
                let what = part.database.as_deref().unwrap_or("all");
                row("dump", &format!("{what} ({})", part.format));
            }
            for (place, runs) in &c.places {
                row("place", &format!("{place}, {}", backups(*runs)));
            }
            text
        });
    }

    pub fn dumped(&self, bytes: u64) {
        match self.output.json {
            true => print_json("dump", json!({ "bytes": bytes })),
            // The dump itself may be on stdout.
            false if !self.output.quiet => self.line(&human(bytes)),
            false => {}
        }
    }

    pub fn exported(&self, e: &Exported) {
        self.result("export", &e.to_json(), || {
            let file = e.file.as_deref().unwrap_or("-".as_ref());
            let (tables, rows, size) = (e.tables, e.rows, human(e.bytes));
            format!("{}: {tables} tables, {rows} rows, {size}", file.display())
        });
    }

    pub fn initialized(&self, i: &Init) {
        let Some(file) = &i.file else {
            // Somebody wants to read it, or to pass it on.
            return match self.output.json {
                true => self.result("init", &i.to_json(), String::new),
                false => print_line(i.schema.to_text().trim_end()),
            };
        };
        self.result("init", &i.to_json(), || {
            let tables = i.schema.tables.len();
            let s = if tables == 1 { "" } else { "s" };
            let (written, removed) = (i.written.len(), i.removed.len());
            let mut text = format!("{}: {tables} table{s}", file.display());
            if written + removed == 0 {
                text += ", nothing has changed";
            } else if file.is_dir() {
                let s = if written == 1 { "" } else { "s" };
                let _ = write!(text, ", {written} file{s} written");
                if removed > 0 {
                    let _ = write!(text, ", {removed} removed");
                }
            }
            text
        });
    }

    pub fn derived(&self, d: &Derived, check: bool, dry_run: bool) {
        self.result("derive-steps", &d.to_json(), || {
            let Some(file) = &d.file else {
                return "the schema is what it was: no step is needed".into();
            };
            if dry_run {
                return d.text.trim_end().into();
            }
            let file = file.display();
            let mut text = match (d.changed, check) {
                (true, true) => {
                    format!("{file} is missing or out of date: run it again without --check")
                }
                (true, false) => format!("{file} is written"),
                (false, _) => format!("{file} is up to date"),
            };
            match d.questions.len() {
                0 => {}
                1 => text += "\none question is open:",
                n => {
                    let _ = write!(text, "\n{n} questions are open:");
                }
            }
            for question in &d.questions {
                let _ = write!(text, "\n  {question}");
            }
            text
        });
    }

    pub fn migrated(&self, command: &str, m: &Migrated, dry_run: bool) {
        self.result(command, &m.to_json(), || {
            let mut text = String::new();
            for step in &m.steps {
                let what = match (dry_run, step.back, step.finished) {
                    (true, true, _) => "would be undone",
                    (true, false, _) => "would be done",
                    (_, true, true) => "undone",
                    (_, true, false) => "the old form is back, next to the new one",
                    (_, false, true) => "done",
                    (_, false, false) => "the old and the new form are there",
                };
                let _ = write!(text, "{}: {what}", step.name);
                if !step.dropped.is_empty() {
                    let _ = write!(text, ", without {}", step.dropped.join(", "));
                }
                text.push('\n');
            }
            if m.steps.is_empty() && m.waiting.is_none() {
                text += "nothing to do: the database has gone all steps\n";
            }
            if let (Some(step), false) = (&m.waiting, dry_run) {
                let _ = writeln!(
                    text,
                    "{step} is half done, and may stay so. When no program uses the form that goes, run drain finish. To go back, run drain rollback"
                );
            }
            if m.open > 0 && !dry_run {
                let s = if m.open == 1 { "" } else { "s" };
                let _ = writeln!(text, "{} more step{s} to go: drain migrate", m.open);
            }
            for archive in &m.archives {
                let _ = writeln!(text, "  backup {archive}");
            }
            if !dry_run && !m.steps.is_empty() {
                let _ = writeln!(
                    text,
                    "  {}, nobody had to wait longer than {}",
                    time(m.elapsed),
                    time(m.longest)
                );
            }
            text
        });
    }

    pub fn rehearsed(&self, r: &Rehearsed) {
        self.result("rehearse", &r.to_json(), || {
            let (n, rows) = (r.forward.steps.len(), r.rows);
            let s = if n == 1 { "" } else { "s" };
            let mut text = format!(
                "{}: {n} step{s} there in {}, back in {}, and there again\n",
                r.archive,
                time(r.forward.elapsed),
                time(r.back.elapsed)
            );
            let _ = writeln!(
                text,
                "nobody would have had to wait longer than {}",
                time(r.forward.longest.max(r.back.longest))
            );
            match r.is_same() {
                true => {
                    let s = if r.tables == 1 { "" } else { "s" };
                    let _ = write!(
                        text,
                        "compared {rows} rows in {} table{s}: all are what they were",
                        r.tables
                    );
                }
                false => {
                    text += "not the same after the way back:";
                    for what in &r.different {
                        let _ = write!(text, "\n  {what}");
                    }
                }
            }
            text
        });
    }

    /// Lines as in a patch: what has to go, and what has to come.
    pub fn compared(&self, d: &Diff) {
        self.result("diff", &d.to_json(), || {
            if d.is_same() {
                return format!("the same schema, {}", &d.fingerprints[0][..16]);
            }
            let mut text = String::new();
            let mut table = None;
            for c in &d.changes {
                if c.table.is_some() && c.table != table {
                    let _ = writeln!(text, " {}", c.table.as_deref().unwrap_or_default());
                }
                table = c.table.clone();
                let indent = if table.is_some() { "  " } else { "" };
                for (sign, color, side) in [("-", RED, &c.before), ("+", GREEN, &c.after)] {
                    for line in side.iter().flat_map(|s| s.lines()) {
                        let line = format!("{sign}{indent}{line}");
                        let _ = writeln!(text, "{}", paint_result(color, line.trim_end()));
                    }
                }
            }
            text
        });
    }

    pub fn generated(&self, g: &Generated, check: bool) {
        let Some(file) = &g.file else {
            return match self.output.json {
                true => self.result("generate", &g.to_json(), String::new),
                false => print_line(g.code.text.trim_end()),
            };
        };
        self.result("generate", &g.to_json(), || {
            let file = file.display();
            let mut text = match (g.changed, check) {
                (true, true) => format!("{file} is out of date: run it again without --check"),
                (true, false) => format!("{file} is written, for {}", g.code.orm),
                (false, _) => format!("{file} is up to date"),
            };
            if let Some(queries) = &g.queries {
                let _ = write!(text, "\n{} is yours to change", queries.display());
            }
            text
        });
    }

    pub fn updated(&self, u: &Update) {
        let (from, to, path) = (u.from, &u.to, u.path.display().to_string());
        let json = json!({ "installed": from, "version": to, "updated": u.updated, "path": path });
        self.result("update", &json.to_string(), || {
            match (u.available(), u.updated) {
                (false, _) => format!("drain {from} is up to date"),
                (true, false) => format!("drain {to} is available, this is {from}\n{}", u.notes()),
                (true, true) => format!("drain {from} -> {to} in {path}\n{}", u.notes()),
            }
        });
    }

    pub fn keys(&self, public: &str, private: Option<&str>) {
        let json = json!({ "public": public, "private": private });
        self.result("keygen", &json.to_string(), || public.to_string());
    }
}

/// "encrypted, before 0003-add-owner"
fn about(r: &Run) -> String {
    let mut all = Vec::new();
    all.extend(r.encrypted.then(|| "encrypted".to_string()));
    let words: Vec<&str> = r.step.iter().flat_map(|s| s.split(' ')).collect();
    if let [step, _, _, kind] = words[..] {
        all.push(match kind {
            "before" | "after" => format!("{kind} {step}"),
            _ => format!("for {step}"),
        });
    }
    all.join(", ")
}

fn backups(n: usize) -> String {
    format!("{n} {}", if n == 1 { "backup" } else { "backups" })
}

fn removed(runs: &[Run]) -> String {
    match runs.len() {
        0 => String::new(),
        1 => format!(", {} removed", runs[0].label()),
        n => format!(", {n} old ones removed"),
    }
}

fn print_table<const N: usize>(rows: &[[String; N]]) {
    let widths: Vec<usize> = (0..N)
        .map(|c| rows.iter().map(|r| r[c].chars().count()).max().unwrap_or(0))
        .collect();
    for row in rows {
        let mut line = String::new();
        for (cell, width) in row.iter().zip(&widths) {
            let _ = write!(line, "{cell:width$}  ");
        }
        print_line(line.trim_end());
    }
}

/// Prints an object with the kind of event as its first field.
fn print_json(event: &str, object: serde_json::Value) {
    print_line(&format!(
        "{{\"event\":\"{event}\",{}",
        &object.to_string()[1..]
    ));
}

pub fn print_error(e: &Failure, json: bool) {
    if json {
        return print_json(
            "error",
            json!({ "code": e.kind.as_str(), "message": e.message, "hint": e.hint }),
        );
    }
    eprintln!("drain: {} {}", paint(RED, "error:"), e.message);
    if let Some(hint) = &e.hint {
        eprintln!("{} {hint}", paint(CYAN, "hint:"));
    }
}

/// Unlike `println!`, survives `drain list … | head`.
pub fn print_line(text: &str) {
    let _ = writeln!(std::io::stdout(), "{text}");
}

fn clear(status: &mut Status) {
    if std::mem::take(&mut status.shown) {
        eprint!("\r\x1b[K");
        let _ = std::io::stderr().flush();
    }
}

/// "1.5 GiB"
fn human(bytes: u64) -> String {
    let mut n = bytes as f64;
    let mut units = ["KiB", "MiB", "GiB", "TiB"].iter();
    if n < 1000.0 {
        return format!("{bytes} B");
    }
    loop {
        n /= 1024.0;
        let unit = units.next();
        if n < 1000.0 || units.len() == 0 {
            let digits = usize::from(n < 10.0);
            return format!("{n:.digits$} {}", unit.unwrap_or(&"TiB"));
        }
    }
}

/// "0.41 s", "42 s", "3 min 20 s", "2 h 5 min"
fn time(t: Duration) -> String {
    match t.as_secs() {
        s if s < 10 => format!("{:.2} s", t.as_secs_f64()),
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s => format!("{} h {} min", s / 3600, s / 60 % 60),
    }
}

const RED: u8 = 31;
const GREEN: u8 = 32;
const YELLOW: u8 = 33;
const CYAN: u8 = 36;

/// Unless stderr is no terminal.
fn paint(color: u8, text: &str) -> String {
    let wanted = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    match wanted && knows_sequences() {
        true => format!("\x1b[1;{color}m{text}\x1b[0m"),
        false => text.into(),
    }
}

/// The same for stdout.
fn paint_result(color: u8, text: &str) -> String {
    let wanted = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    match wanted && std::io::stdout().is_terminal() && knows_sequences() {
        true => format!("\x1b[{color}m{text}\x1b[0m"),
        false => text.into(),
    }
}

/// Whether stderr is a terminal that understands escape sequences.
fn knows_sequences() -> bool {
    static KNOWN: OnceLock<bool> = OnceLock::new();
    *KNOWN.get_or_init(|| {
        let dumb = std::env::var_os("TERM").is_some_and(|v| v == "dumb");
        !dumb && std::io::stderr().is_terminal() && enable_sequences()
    })
}

#[cfg(not(windows))]
fn enable_sequences() -> bool {
    true
}

/// Older consoles have to be asked to.
#[cfg(windows)]
fn enable_sequences() -> bool {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    unsafe extern "system" {
        fn GetConsoleMode(console: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(console: *mut c_void, mode: u32) -> i32;
    }
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 4;
    let console = std::io::stderr().as_raw_handle();
    let mut mode = 0;
    // SAFETY: stderr stays open, and `mode` is writable.
    unsafe {
        GetConsoleMode(console, &mut mode) != 0
            && SetConsoleMode(console, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING) != 0
    }
}
