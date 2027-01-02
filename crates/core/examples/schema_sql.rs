//! Prints the SQL that makes the schema in a file: `schema_sql schema.drn`.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("which file?")?;
    let schema = drain::Schema::parse(&std::fs::read_to_string(path)?)?;
    print!("{}", schema.to_sql());
    Ok(())
}
