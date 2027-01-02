//! Prints the SQL that makes the schema in a file or directory: `schema_sql schema.drn`.

use drain::Settings;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("which file?")?;
    let mut settings = Settings::default();
    settings.set("from", &path)?;
    let schema = drain::read_schema(&settings)?;
    print!("{}", schema.to_sql());
    Ok(())
}
