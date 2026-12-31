//! Results as JSON, for the command and the C library. Fields are only ever added.

use crate::catalog::{Part, Run};
use crate::jobs::{Backup, Check, Pruned, Restored, Verified};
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
