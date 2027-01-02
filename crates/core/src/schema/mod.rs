//! Schemas: what they consist of, how they are written down, and what becomes of them.
//!
//! * [`Schema`] and its parts are the model. It knows no syntax.
//! * [`Schema::parse`] and [`Schema::to_text`] are the format of `schema.drn`, which
//!   may change. [`Schema::to_sql`] is the same schema for PostgreSQL.
//! * [`Schema::fingerprint`] and [`Schema::changes`] compare.
//! * [`read_schema`](crate::read_schema) reads one from a database or a file.

mod diff;
mod drn;
mod fingerprint;
pub(crate) mod jobs;
mod model;
pub(crate) mod sql;
pub(crate) mod text;

pub use diff::Change;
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
}
