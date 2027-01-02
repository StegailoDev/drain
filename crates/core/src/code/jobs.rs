//! `drain generate`.

use super::{Code, Orm};
use crate::error::{Context, Result, bail, err};
use crate::event::Ctx;
use crate::schema::jobs::{from_of, load, write};
use crate::settings::Settings;
use std::fs;
use std::path::{Path, PathBuf};

/// What [`generate`](crate::generate) has done.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Generated {
    pub code: Code,
    /// The file. `None` if there should be none.
    pub file: Option<PathBuf>,
    /// Whether the file had other contents. With [`Settings::check`], it still has them.
    pub changed: bool,
    /// The file for [`Code::queries`], if it was written now.
    pub queries: Option<PathBuf>,
}

pub fn generate(settings: &Settings, ctx: &Ctx) -> Result<Generated> {
    let Some(orm) = settings.orm else {
        let all = Orm::ALL.map(Orm::as_str).join(", ");
        bail!(Usage, "say what for: orm, one of {all}");
    };
    let file = settings.out.clone().filter(|path| path.as_os_str() != "-");
    if settings.check && file.is_none() {
        bail!(Usage, "say which file to check: out");
    }
    let schema = load(from_of(settings)?, settings, ctx)?.schema;
    let mut code = schema.to_code(orm);
    warn(&code, ctx);
    let mut generated = Generated {
        changed: true,
        queries: None,
        file,
        code: code.clone(),
    };
    let Some(path) = generated.file.clone() else {
        return Ok(generated);
    };
    let before = match fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).context(path.display()),
    };
    let first = |text: &str| text.lines().next().map(str::to_string);
    if let Some(before) = &before
        && !settings.check
        && !settings.replace
        && first(before) != first(&code.text)
        && !before.trim().is_empty()
    {
        let e = err!(
            Conflict,
            "{} was not made by drain generate",
            path.display()
        );
        return Err(e.with_hint("--replace writes over it"));
    }
    // An editor or Git may have changed the ends of lines.
    generated.changed = before.map(|text| text.replace("\r\n", "\n")).as_ref() != Some(&code.text);
    if settings.check {
        return Ok(generated);
    }
    if generated.changed {
        write(&path, &code.text, true)?;
    }
    if let Some(queries) = code.queries.take() {
        let (beside, module) = beside(&path)?;
        if !beside.exists() {
            let text = queries.replace("super::schema", &format!("super::{module}"));
            write(&beside, &text, false)?;
            generated.queries = Some(beside);
        }
    }
    Ok(generated)
}

/// The file for the functions, and what Rust calls the module of the types.
fn beside(path: &Path) -> Result<(PathBuf, String)> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let module = match stem {
        "mod" | "lib" | "main" => {
            bail!(
                Usage,
                "{} cannot be used by the file with the functions: call it schema.rs",
                path.display()
            )
        }
        stem => stem.replace('-', "_"),
    };
    Ok((path.with_file_name(format!("{stem}_queries.rs")), module))
}

/// One warning for all things that share a reason.
fn warn(code: &Code, ctx: &Ctx) {
    let mut groups: Vec<(&str, Vec<String>)> = Vec::new();
    for limit in &code.limits {
        let kind = limit.kind.replace('_', " ");
        let name = match &limit.table {
            Some(table) => format!("{kind} {} of {table}", limit.name),
            None if limit.kind == "other" => limit.name.clone(),
            None => format!("{kind} {}", limit.name),
        };
        match groups
            .iter_mut()
            .find(|(message, _)| *message == limit.message)
        {
            Some((_, names)) => names.push(name),
            None => groups.push((&limit.message, vec![name])),
        }
    }
    for (message, names) in groups {
        ctx.warn(match &names[..] {
            [name] => format!("{}: {name} {message}", code.orm),
            _ => format!(
                "{}: each of these {message}: {}",
                code.orm,
                names.join(", ")
            ),
        });
    }
}
