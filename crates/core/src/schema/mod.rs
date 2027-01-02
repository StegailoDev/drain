//! Schemas: what they consist of, how they are written down, and what becomes of them.
//!
//! * [`Schema`] and its parts are the model. It knows no syntax.
//! * [`Schema::parse`] and [`Schema::to_text`] are the format of `schema.drn`, which
//!   may change; [`Schema::from_files`] and [`Schema::to_files`] are that of a directory
//!   with many. [`Schema::to_sql`] is the same schema for PostgreSQL.
//! * [`Schema::fingerprint`] and [`Schema::changes`] compare.
//! * [`read_schema`](crate::read_schema) reads one from a database or a file.

pub(crate) mod derive;
mod diff;
pub(crate) mod drn;
pub(crate) mod files;
pub(crate) mod fingerprint;
pub(crate) mod git;
pub(crate) mod jobs;
mod model;
mod short;
pub(crate) mod sql;
pub(crate) mod steps;
pub(crate) mod text;

pub use diff::Change;
pub use files::Files;
pub(crate) use model::default_name;
pub use model::*;

use crate::error::Result;

impl Schema {
    /// Reads the text of a file such as `schema.drn`. Errors are of the kind
    /// [`ErrorKind::Syntax`](crate::ErrorKind::Syntax), and name the line and the column.
    pub fn parse(text: &str) -> Result<Self> {
        drn::parse(text)
    }

    /// The text for a file such as `schema.drn`. [`Schema::parse`] makes the same schema
    /// of it again.
    pub fn to_text(&self) -> String {
        drn::print(self)
    }

    /// Reads the files of a directory, by their paths in it, with `/`.
    pub fn from_files(files: &Files) -> Result<Self> {
        Ok(files::parse(files)?.schema)
    }

    /// The files for a directory: one for each table, view and function.
    pub fn to_files(&self) -> Files {
        files::lay_out(self)
    }

    /// Changes files that have a schema already to this one. Comments, the order, and all
    /// lines that say the same stay as they are. What is missing in the result is not
    /// needed any more.
    ///
    /// A single file has the name `""`.
    pub fn update_files(&self, files: &Files) -> Files {
        files::update(files, self)
    }
}
