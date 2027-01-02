//! For `ci/live/generate.sh`: what a database has to have before an ORM makes its tables
//! in it, and the schema that it then should have.
//!
//! `code ORM schema.drn DIRECTORY` writes `before.sql` and `expected.drn`.

use drain::{Orm, Schema};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [orm, path, out] = &args[..] else {
        return Err("code ORM schema.drn DIRECTORY".into());
    };
    let orm: Orm = orm.parse()?;
    let schema = Schema::parse(&std::fs::read_to_string(path)?)?;
    let mut expected = schema.to_code(orm).schema;

    let mut before = schema.clone();
    let tables = std::mem::take(&mut before.tables);
    before.views.clear();
    before.triggers.clear();
    for space in &mut before.schemas {
        space.comment = None;
    }
    before
        .other
        .retain(|o| ["type", "collation"].contains(&o.kind.as_str()));
    // Not those that work with tables.
    before.functions.retain(|f| {
        let words = |c: char| !c.is_alphanumeric() && c != '_';
        let mut words = f.definition.split(words);
        !words.any(|w| tables.iter().any(|t| t.name.name == w))
    });
    before.sequences.iter_mut().for_each(|s| s.owned_by = None);
    before
        .sequences
        .retain(|s| !expected.sequences.iter().any(|e| e.name == s.name));
    before
        .enums
        .retain(|s| !expected.enums.iter().any(|e| e.name == s.name));

    expected.schemas = before.schemas.clone();
    expected.extensions = before.extensions.clone();
    expected.domains = before.domains.clone();
    expected.functions = before.functions.clone();
    expected.other = before.other.clone();
    expected.sequences.extend(before.sequences.iter().cloned());
    expected.enums.extend(before.enums.iter().cloned());
    expected.sort();

    let out = std::path::Path::new(out);
    std::fs::write(out.join("before.sql"), before.to_sql())?;
    std::fs::write(out.join("expected.drn"), expected.to_text())?;
    Ok(())
}
