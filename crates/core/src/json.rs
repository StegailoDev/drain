//! Results as JSON, for the command and the C library. Fields are only ever added.

use crate::catalog::{Part, Run};
use crate::code::Limit;
use crate::code::jobs::Generated;
use crate::jobs::{Backup, Check, Exported, Pruned, Restored, Verified};
use crate::migrate::work::{Gone, Migrated, Rehearsed};
use crate::schema::Change;
use crate::schema::derive::Derived;
use crate::schema::jobs::{Diff, Init};
use crate::tools::Tool;
use serde_json::{Value, json};

fn runs(runs: &[Run]) -> Value {
    runs.iter().map(Run::as_json).collect()
}

fn parts(parts: &[Part]) -> Value {
    parts.iter().map(Part::as_json).collect()
}

impl Backup {
    pub fn to_json(&self) -> String {
        let places = self.places.iter().map(|p| {
            json!({
                "place": p.place,
                "error": p.error.as_ref().map(|e| e.as_json()),
                "stored": p.stored,
                "removed": p.removed.iter().map(Run::label).collect::<Vec<_>>(),
            })
        });
        json!({
            "run": self.run.as_json(),
            "places": places.collect::<Vec<_>>(),
            "elapsed_s": self.elapsed.as_secs_f64(),
        })
        .to_string()
    }
}

impl Restored {
    pub fn to_json(&self) -> String {
        json!({
            "parts": parts(&self.parts),
            "bytes": self.bytes,
            "elapsed_s": self.elapsed.as_secs_f64(),
        })
        .to_string()
    }
}

impl Exported {
    pub fn to_json(&self) -> String {
        json!({
            "file": self.file.as_ref().map(|f| f.to_string_lossy()),
            "tables": self.tables,
            "rows": self.rows,
            "bytes": self.bytes,
            "read": self.read,
            "elapsed_s": self.elapsed.as_secs_f64(),
        })
        .to_string()
    }
}

impl Verified {
    pub fn to_json(&self) -> String {
        json!({
            "run": self.run.as_json(),
            "contents": self.contents,
            "elapsed_s": self.elapsed.as_secs_f64(),
        })
        .to_string()
    }
}

impl Pruned {
    pub fn to_json(&self) -> String {
        json!({ "place": self.place, "runs": runs(&self.runs), "bytes": self.bytes }).to_string()
    }
}

impl Check {
    pub fn to_json(&self) -> String {
        let places = self
            .places
            .iter()
            .map(|(place, runs)| json!({ "place": place, "runs": runs }));
        json!({
            "engine": self.engine,
            "source": self.source,
            "version": self.version,
            "tls": self.tls,
            "size": self.size,
            "tool": self.tool,
            "parts": parts(&self.parts),
            "places": places.collect::<Vec<_>>(),
        })
        .to_string()
    }
}

impl Tool {
    pub fn to_json(&self) -> String {
        json!({
            "engine": self.engine,
            "program": self.program,
            "version": self.version,
            "path": self.path.to_string_lossy(),
            "own": self.own,
        })
        .to_string()
    }
}

impl Init {
    pub fn to_json(&self) -> String {
        json!({
            "file": self.file.as_ref().map(|f| f.to_string_lossy()),
            "text": self.file.is_none().then(|| self.schema.to_text()),
            "written": paths(&self.written),
            "removed": paths(&self.removed),
            "fingerprint": self.schema.fingerprint(),
            "tables": self.schema.tables.len(),
            "as_sql": self.as_sql,
            "left_out": self.left_out,
        })
        .to_string()
    }
}

fn paths(paths: &[std::path::PathBuf]) -> Value {
    paths.iter().map(|p| p.to_string_lossy()).collect()
}

impl Derived {
    pub fn to_json(&self) -> String {
        json!({
            "file": self.file.as_ref().map(|f| f.to_string_lossy()),
            "text": self.text,
            "from": self.from,
            "to": self.to,
            "questions": self.questions,
            "changed": self.changed,
        })
        .to_string()
    }
}

impl Gone {
    fn as_json(&self) -> Value {
        json!({
            "name": self.name,
            "back": self.back,
            "finished": self.finished,
            "dropped": self.dropped,
        })
    }
}

impl Migrated {
    fn as_json(&self) -> Value {
        json!({
            "database": self.database,
            "steps": self.steps.iter().map(Gone::as_json).collect::<Vec<_>>(),
            "waiting": self.waiting,
            "open": self.open,
            "archives": self.archives,
            "longest_wait_s": self.longest.as_secs_f64(),
            "elapsed_s": self.elapsed.as_secs_f64(),
        })
    }

    pub fn to_json(&self) -> String {
        self.as_json().to_string()
    }
}

impl Rehearsed {
    pub fn to_json(&self) -> String {
        json!({
            "same": self.is_same(),
            "archive": self.archive,
            "forward": self.forward.as_json(),
            "back": self.back.as_json(),
            "tables": self.tables,
            "rows": self.rows,
            "different": self.different,
            "elapsed_s": self.elapsed.as_secs_f64(),
        })
        .to_string()
    }
}

impl Change {
    fn as_json(&self) -> Value {
        json!({
            "change": self.what(),
            "kind": self.kind,
            "table": self.table,
            "name": self.name,
            "before": self.before,
            "after": self.after,
        })
    }
}

impl Diff {
    pub fn to_json(&self) -> String {
        json!({
            "same": self.is_same(),
            "from": { "source": self.from, "fingerprint": self.fingerprints[0] },
            "to": { "source": self.to, "fingerprint": self.fingerprints[1] },
            "changes": self.changes.iter().map(Change::as_json).collect::<Vec<_>>(),
        })
        .to_string()
    }
}

impl Limit {
    fn as_json(&self) -> Value {
        json!({
            "kind": self.kind,
            "table": self.table,
            "name": self.name,
            "message": self.message,
        })
    }
}

impl Generated {
    pub fn to_json(&self) -> String {
        let text = self.file.is_none();
        json!({
            "orm": self.code.orm.as_str(),
            "file": self.file.as_ref().map(|f| f.to_string_lossy()),
            "text": text.then_some(&self.code.text),
            "changed": self.changed,
            "queries": self.queries.as_ref().map(|f| f.to_string_lossy()),
            "queries_text": self.code.queries.as_ref().filter(|_| text),
            "limits": self.code.limits.iter().map(Limit::as_json).collect::<Vec<_>>(),
        })
        .to_string()
    }
}
