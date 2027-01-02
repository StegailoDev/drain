//! Steps: what two versions of a schema do not say about the rows that are there.
//!
//! The schema has only its present state. A step is a small file beside it, which
//! [`derive`] writes from two states: a column has another name, old rows get a value,
//! something may go. Where nobody can know, there is a question, and a person answers.

use super::drn::{self, Line, Scope};
use super::model::*;
use super::short::Narrow;
use super::sql::{type_sql, value_sql};
use super::text::{self, Kind};
use crate::error::Result;
use std::fmt::Write;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub name: String,
    /// The first letters of two fingerprints.
    pub from: String,
    pub to: String,
    pub tables: Vec<TableStep>,
    /// What people have written themselves: `run`, `run after`, `undo` and `done`.
    pub sections: Vec<Section>,
    /// About them.
    pub questions: Vec<String>,
    /// Comments at the beginning and at the end.
    pub above: Vec<String>,
    pub below: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableStep {
    pub name: Name,
    pub lines: Vec<Answer>,
    /// Comments before it.
    pub above: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub kind: &'static str,
    pub sql: String,
    pub above: Vec<String>,
}

const SECTIONS: [&str; 4] = ["run", "run after", "undo", "done"];

/// A line about a table, or about one of its columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub column: Option<String>,
    pub what: What,
    pub above: Vec<String>,
    /// At the end of the line, with its `#`.
    pub comment: Option<String>,
}

impl Answer {
    fn new(column: Option<&str>, what: What) -> Self {
        Self {
            column: column.map(str::to_string),
            what,
            above: Vec::new(),
            comment: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    /// The table had this name.
    FromTable(Name),
    /// The column had this name.
    FromColumn(String),
    /// It is no other one under a new name.
    New,
    /// It goes, with all that it holds.
    Drop,
    /// There are no rows that this is a question for.
    None,
    /// The new value, from the old row.
    Up(String),
    /// The old value, from the new row.
    Down(String),
    /// What rows get that are there already.
    OldRows(String),
    /// `run` fills it.
    InRun,
    Question(String),
}

/// As many letters of a fingerprint as a step has.
pub fn mark(fingerprint: &str) -> &str {
    &fingerprint[..12]
}

// ---------------------------------------------------------------------------- text

/// Names of columns that would be taken for something else.
const WORDS: &[&str] = &["drop", "from", "new"];

impl Step {
    pub fn print(&self, scope: &Scope) -> String {
        let mut out = String::new();
        let comments = |out: &mut String, lines: &[String], indent: &str| {
            for line in lines {
                let _ = writeln!(out, "{indent}{line}");
            }
        };
        comments(&mut out, &self.above, "");
        let _ = write!(
            out,
            "step {}\nfrom {}\nto {}\n",
            self.name, self.from, self.to
        );
        for table in &self.tables {
            out.push('\n');
            comments(&mut out, &table.above, "");
            let _ = writeln!(out, "table {}", scope.named(&table.name, &[]));
            for line in &table.lines {
                comments(&mut out, &line.above, "  ");
                out += "  ";
                if let Some(column) = &line.column {
                    let _ = write!(out, "{}: ", drn::word(column, WORDS));
                }
                let comment = line.comment.iter();
                let comment: String = comment.map(|c| format!("  {c}")).collect();
                let sql = |word: &str, sql: &str| match sql.contains('\n') {
                    true => format!("{word}{comment}\n    {}", sql.replace('\n', "\n    ")),
                    false => format!("{word} {sql}{comment}"),
                };
                let is_sql = matches!(line.what, What::Up(_) | What::Down(_) | What::OldRows(_));
                out += &match &line.what {
                    What::FromTable(name) => format!("from {}", scope.named(name, &[])),
                    What::FromColumn(name) => format!("from {}", drn::word(name, &[])),
                    What::New => "new".into(),
                    What::Drop => "drop".into(),
                    What::None => "none".into(),
                    What::Up(up) => sql("up", up),
                    What::Down(down) => sql("down", down),
                    What::OldRows(value) => sql("old rows", value),
                    What::InRun => "in run".into(),
                    What::Question(text) => format!("? {text}"),
                };
                if !is_sql {
                    out += &comment;
                }
                out.push('\n');
            }
        }
        for question in &self.questions {
            let _ = write!(out, "\n? {question}\n");
        }
        for section in &self.sections {
            out.push('\n');
            comments(&mut out, &section.above, "");
            let _ = writeln!(out, "{}:", section.kind);
            for line in section.sql.lines() {
                let line = format!("  {line}");
                let _ = writeln!(out, "{}", line.trim_end());
            }
        }
        if !self.below.is_empty() {
            out.push('\n');
            comments(&mut out, &self.below, "");
        }
        out
    }

    /// Reads a step. `file` is for messages.
    pub fn parse(file: &str, text: &str, scope: &Scope) -> Result<Self> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let lines: Vec<&str> = text.lines().collect();
        let mut step = Self::default();
        let mut above: Vec<String> = Vec::new();
        let mut at = 0;
        // Everything that is further to the right, without what all of it has before it.
        let block = |at: &mut usize, outer: usize| -> String {
            let depth = |line: &str| line.len() - line.trim_start().len();
            let begin = *at;
            while lines
                .get(*at)
                .is_some_and(|l| l.trim().is_empty() || depth(l) > outer)
            {
                *at += 1;
            }
            let inside = &lines[begin..*at];
            let filled = inside.iter().filter(|l| !l.trim().is_empty());
            let least = filled.map(|l| depth(l)).min().unwrap_or(0);
            let cut = inside
                .iter()
                .map(|l| l.get(least..).unwrap_or("").trim_end());
            let text = cut.collect::<Vec<_>>().join("\n");
            text.trim_matches('\n').to_string()
        };
        while at < lines.len() {
            let mut line = Line::new(file, at + 1, lines[at].trim_end(), scope);
            at += 1;
            let inside = line.text.trim_start();
            if inside.is_empty() {
                continue;
            }
            if inside.starts_with('#') {
                above.push(inside.to_string());
                continue;
            }
            let above = std::mem::take(&mut above);
            let header = step.tables.is_empty() && step.sections.is_empty();
            if line.indent > 0 {
                let Some(table) = step.tables.last_mut().filter(|_| step.sections.is_empty())
                else {
                    return Err(line.error("this line belongs to nothing"));
                };
                let mut what = Self::answer(&mut line)?;
                if let What::Up(sql) | What::Down(sql) | What::OldRows(sql) = &mut what.what
                    && sql.is_empty()
                {
                    *sql = block(&mut at, line.indent);
                    if sql.is_empty() {
                        return Err(line.error("expected SQL, but the line ends"));
                    }
                }
                what.comment = line.comment.map(str::to_string);
                table.lines.push(Answer { above, ..what });
                continue;
            }
            if line.eat("?") {
                step.questions.push(line.rest().trim().to_string());
                continue;
            }
            let Some(word) = line.plain() else {
                return Err(line.expected("step, from, to, table, run, undo or done"));
            };
            line.eat_word(word);
            if header && ["step", "from", "to"].contains(&word) {
                step.above.extend(above.iter().cloned());
            }
            match word {
                "step" => step.name = line.rest().trim().to_string(),
                "from" => step.from = line.rest().trim().to_string(),
                "to" => step.to = line.rest().trim().to_string(),
                "table" => {
                    let at = line.at();
                    let name = line.full_name("the name of a table")?;
                    line.end()?;
                    if step.tables.iter().any(|t| t.name == name) {
                        return Err(at.error(format_args!("{name} is there twice")));
                    }
                    step.tables.push(TableStep {
                        name,
                        lines: Vec::new(),
                        above,
                    });
                }
                "run" | "undo" | "done" => {
                    let kind = match word {
                        "undo" => SECTIONS[2],
                        "done" => SECTIONS[3],
                        _ if line.eat_word("after") => SECTIONS[1],
                        _ => SECTIONS[0],
                    };
                    line.need(":")?;
                    line.end()?;
                    if step.sections.iter().any(|s| s.kind == kind) {
                        return Err(line.error(format_args!("{kind} is there twice")));
                    }
                    let sql = block(&mut at, 0);
                    if sql.is_empty() {
                        return Err(line.error("expected SQL in the lines below"));
                    }
                    step.sections.push(Section { kind, sql, above });
                }
                _ => {
                    let word = word.to_string();
                    return Err(line.error(format_args!(
                        "expected step, from, to, table, run, undo or done, not {word}"
                    )));
                }
            }
        }
        step.below = above;
        if step.name.is_empty() || step.from.is_empty() || step.to.is_empty() {
            let line = Line::new(file, 1, lines.first().unwrap_or(&""), scope);
            return Err(line
                .at()
                .error("a step begins with three lines: step NAME, from, and to"));
        }
        Ok(step)
    }

    fn answer(line: &mut Line) -> Result<Answer> {
        let answer = |column: Option<String>, what| Answer::new(column.as_deref(), what);
        if line.eat("?") {
            let question = What::Question(line.rest().trim().to_string());
            return Ok(answer(None, question));
        }
        let word = line.plain().filter(|w| WORDS.contains(w));
        if let Some(word) = word {
            line.eat_word(word);
            let what = match word {
                "from" => What::FromTable(line.full_name("a table")?),
                "drop" => What::Drop,
                _ => What::New,
            };
            line.end()?;
            return Ok(answer(None, what));
        }
        let column = Some(line.name("a column, from, drop or new")?);
        line.need(":")?;
        if line.eat("?") {
            let question = What::Question(line.rest().trim().to_string());
            return Ok(answer(column, question));
        }
        let sql = |what: fn(String) -> What, line: &mut Line| {
            let sql = line.sql().unwrap_or_default();
            Ok(answer(column.clone(), what(sql)))
        };
        if line.eat_word("up") {
            return sql(What::Up, line);
        }
        if line.eat_word("down") {
            return sql(What::Down, line);
        }
        if line.eat_word("old") {
            if !line.eat_word("rows") {
                return Err(line.expected("rows"));
            }
            return sql(What::OldRows, line);
        }
        let what = match () {
            () if line.eat_word("from") => What::FromColumn(line.name("a column")?),
            () if line.eat_word("drop") => What::Drop,
            () if line.eat_word("new") => What::New,
            () if line.eat_word("none") => What::None,
            () if line.eat_word("in") => {
                if !line.eat_word("run") {
                    return Err(line.expected("run"));
                }
                What::InRun
            }
            () => {
                return Err(line.expected("up, down, from, drop, new, none, old rows or in run"));
            }
        };
        line.end()?;
        Ok(answer(column, what))
    }

    /// Everything that somebody has to answer, each with its table.
    pub fn open(&self, scope: &Scope) -> Vec<String> {
        let mut open = Vec::new();
        for table in &self.tables {
            let name = scope.named(&table.name, &[]);
            for line in &table.lines {
                if let What::Question(text) = &line.what {
                    open.push(match &line.column {
                        Some(column) => format!("{name}.{}: {text}", drn::word(column, &[])),
                        None => format!("{name}: {text}"),
                    });
                }
            }
        }
        open.extend(self.questions.iter().cloned());
        open
    }

    /// What is said about a table, or one of its columns. Questions are no answers.
    fn given(&self, table: &Name, column: Option<&str>) -> Vec<Answer> {
        let tables = self.tables.iter().filter(|t| t.name == *table);
        let lines = tables.flat_map(|t| &t.lines);
        lines
            .filter(|l| l.column.as_deref() == column && !matches!(l.what, What::Question(_)))
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------- derive

/// Whether each old value is one of the new type too.
fn holds(new: &Type, old: &Type) -> bool {
    let rank = |ty: &Type| match ty {
        Type::SmallInt => Some(0),
        Type::Int => Some(1),
        Type::BigInt => Some(2),
        Type::Decimal(None) => Some(3),
        _ => None,
    };
    if let (Some(old), Some(new)) = (rank(old), rank(new)) {
        return old <= new;
    }
    match (old, new) {
        _ if old == new => true,
        (Type::VarChar(_), Type::Text | Type::VarChar(None)) => true,
        (Type::Text, Type::VarChar(None)) | (Type::Real, Type::Double) => true,
        (Type::VarChar(Some(a)), Type::VarChar(Some(b))) => a <= b,
        (Type::Decimal(Some(_)), Type::Decimal(None)) => true,
        (Type::Decimal(Some((p, s))), Type::Decimal(Some((q, t)))) => {
            s <= t && i64::from(*p) - i64::from(*s) <= i64::from(*q) - i64::from(*t)
        }
        (Type::List(a), Type::List(b)) => holds(b, a),
        _ => false,
    }
}

/// The words that a column may hold, if they are a list.
pub fn words_of(s: &Schema, t: &Table, c: &Column) -> Option<Vec<String>> {
    if let Type::Named { name, .. } = c.ty.element() {
        return s.find_enum(name).map(|e| e.values.clone());
    }
    t.checks.iter().find_map(
        |check| match Narrow::of(&check.expression, &c.name, &c.ty) {
            Some(Narrow::Words(words)) => Some(words),
            _ => None,
        },
    )
}

/// A default that nobody has to be told about.
fn is_nothing(value: &Value) -> bool {
    match value {
        Value::EmptyList | Value::Bool(false) => true,
        Value::Number(n) => n.parse() == Ok(0.0),
        Value::Text(t) => t.is_empty() || t == "{}" || t == "[]",
        _ => false,
    }
}

/// Which new tables may be old ones under another name, each with the one it is most like.
fn pairs<'a>(fresh: &[&'a Table], gone: &[&'a Table]) -> Vec<(&'a Name, &'a Name)> {
    let mut all = Vec::new();
    for new in fresh {
        for old in gone {
            let columns = old.columns.iter();
            let same = columns
                .filter(|c| new.column(&c.name).is_some_and(|n| n.ty == c.ty))
                .count();
            let most = old.columns.len().max(new.columns.len());
            let name = old.name.name == new.name.name;
            if name || (most > 1 && 2 * same > most) {
                // Of a thousand, so that it can be sorted.
                let alike = 1000 * same / most.max(1);
                all.push((std::cmp::Reverse(alike), !name, &new.name, &old.name));
            }
        }
    }
    all.sort();
    let mut pairs: Vec<(&Name, &Name)> = Vec::new();
    for (_, _, new, old) in all {
        if !pairs.iter().any(|(n, o)| *n == new || *o == old) {
            pairs.push((new, old));
        }
    }
    pairs
}

/// The first lines of statements that would insert the same rows twice, as a step runs
/// again after somebody has gone back.
fn not_twice(sql: &str) -> Vec<String> {
    let list = text::tokens(sql);
    let mut found = Vec::new();
    for statement in list.split(|t| t.kind == Kind::Symbol && t.text == ";") {
        let solid: Vec<_> = statement.iter().filter(|t| t.kind != Kind::Space).collect();
        let pair = |a: &str, b: &str| solid.windows(2).any(|w| w[0].is(a) && w[1].is(b));
        let again = statement
            .iter()
            .any(|t| t.kind == Kind::Space && t.text.contains("again:"));
        if pair("insert", "into") && !pair("on", "conflict") && !pair("not", "exists") && !again {
            let begin = solid.iter().take_while(|t| t.text != "(");
            let words: Vec<&str> = begin.take(6).map(|t| t.text).collect();
            found.push(words.join(" ").replace(" . ", "."));
        }
    }
    found
}

/// The step from one schema to another. What `given` says already is kept, as far as it
/// still means anything; the second list has what does not.
pub fn derive(old: &Schema, new: &Schema, scope: &Scope, given: &Step) -> (Step, Vec<String>) {
    let mut step = Step {
        name: given.name.clone(),
        from: mark(&old.fingerprint()).into(),
        to: mark(&new.fingerprint()).into(),
        sections: given.sections.clone(),
        above: given.above.clone(),
        below: given.below.clone(),
        ..Step::default()
    };
    let gone: Vec<&Table> = old
        .tables
        .iter()
        .filter(|t| new.table(&t.name).is_none())
        .collect();
    // New tables, and what they were before.
    let source = |t: &Table| {
        let lines = given.given(&t.name, None);
        lines.iter().find_map(|l| match &l.what {
            What::FromTable(name) => gone.iter().find(|g| g.name == *name).copied(),
            _ => None,
        })
    };
    let fresh: Vec<&Table> = new
        .tables
        .iter()
        .filter(|t| old.table(&t.name).is_none())
        .collect();
    let taken: Vec<&Name> = fresh
        .iter()
        .filter_map(|t| source(t))
        .map(|t| &t.name)
        .collect();
    let open: Vec<&Table> = gone
        .iter()
        .filter(|t| !taken.contains(&&t.name))
        .copied()
        .collect();
    let silent = |t: &&Table| given.given(&t.name, None).is_empty();
    let fresh: Vec<&Table> = fresh.into_iter().filter(silent).collect();
    let quiet: Vec<&Table> = open.iter().copied().filter(silent).collect();
    let asked = pairs(&fresh, &quiet);
    let mut push = |name: &Name, lines: Vec<Answer>| {
        if !lines.is_empty() {
            let before = given.tables.iter().find(|t| t.name == *name);
            step.tables.push(TableStep {
                name: name.clone(),
                lines,
                above: before.map(|t| t.above.clone()).unwrap_or_default(),
            });
        }
    };
    let question = |text: String| Answer::new(None, What::Question(text));
    for t in &new.tables {
        let whole = given.given(&t.name, None);
        let before = old.table(&t.name).or_else(|| source(t));
        if let Some(before) = before {
            let mut lines: Vec<Answer> = whole
                .into_iter()
                .filter(|l| matches!(l.what, What::FromTable(_)) && before.name != t.name)
                .collect();
            lines.extend(columns((old, before), (new, t), scope, given));
            push(&t.name, lines);
            continue;
        }
        if whole.iter().any(|l| l.what == What::New) {
            push(&t.name, whole);
            continue;
        }
        if let Some((_, old)) = asked.iter().find(|(new, _)| **new == t.name) {
            let name = scope.named(old, &[]);
            let text =
                format!("this looks like {name}. If it is that one: from {name}. If not: new");
            push(&t.name, vec![question(text)]);
        }
    }
    let free = |t: &&&Table| !asked.iter().any(|(_, old)| **old == t.name);
    for t in open.iter().filter(free) {
        let mut lines = given.given(&t.name, None);
        lines.retain(|l| l.what == What::Drop);
        if lines.is_empty() {
            let text = "the table goes, and all of its rows. If that is right: drop";
            lines.push(question(text.into()));
        }
        push(&t.name, lines);
    }
    step.tables.sort_by(|a, b| {
        let rank = |t: &TableStep| (!t.name.is_public(), t.name.clone());
        rank(a).cmp(&rank(b))
    });
    let has = |kind: &str| step.sections.iter().any(|s| s.kind == kind);
    if step.from == step.to && (has("run") || has("run after")) && !has("done") {
        // Nothing in the schema shows it.
        step.questions.push(
            "has it been done in a database already? Write a query below done: that says true \
             then, such as SELECT NOT EXISTS (…)"
                .into(),
        );
    }
    for section in step.sections.iter().filter(|s| s.kind.starts_with("run")) {
        for insert in not_twice(&section.sql) {
            step.questions.push(format!(
                "{}: {insert} … would bring its rows again after a way back and forth. \
                 Add ON CONFLICT or WHERE NOT EXISTS, or say why it may, in a comment: -- again: …",
                section.kind
            ));
        }
    }
    // What has found no place any more.
    let mut left = Vec::new();
    for table in &given.tables {
        for line in &table.lines {
            let found = step.tables.iter().filter(|t| t.name == table.name);
            let is = |l: &&Answer| l.column == line.column && l.what == line.what;
            if !matches!(line.what, What::Question(_))
                && found.flat_map(|t| &t.lines).find(is).is_none()
            {
                let one = Step {
                    tables: vec![TableStep {
                        name: table.name.clone(),
                        lines: vec![line.clone()],
                        above: Vec::new(),
                    }],
                    ..Step::default()
                };
                let text = one.print(scope);
                let line = text.lines().skip(5).map(str::trim).collect::<Vec<_>>();
                let name = scope.named(&table.name, &[]);
                left.push(format!("{name}: {}", line.join(" ")));
            }
        }
    }
    (step, left)
}

/// The lines about the columns of a table that was there before.
fn columns(
    (old, a): (&Schema, &Table),
    (new, b): (&Schema, &Table),
    scope: &Scope,
    given: &Step,
) -> Vec<Answer> {
    let mut lines: Vec<Answer> = Vec::new();
    let ask = |lines: &mut Vec<Answer>, column: &str, text: String| {
        lines.push(Answer::new(Some(column), What::Question(text)));
    };
    let shown = |name: &str| drn::word(name, WORDS);
    let of = |column: &str| given.given(&b.name, Some(column));
    let gone: Vec<&Column> = a
        .columns
        .iter()
        .filter(|c| b.column(&c.name).is_none())
        .collect();
    let fresh: Vec<&Column> = b
        .columns
        .iter()
        .filter(|c| a.column(&c.name).is_none())
        .collect();
    let source = |c: &Column| {
        of(&c.name).iter().find_map(|l| match &l.what {
            What::FromColumn(name) => gone.iter().find(|g| g.name == *name).copied(),
            _ => None,
        })
    };
    let taken: Vec<&str> = fresh
        .iter()
        .filter_map(|c| source(c))
        .map(|c| c.name.as_str())
        .collect();
    // Those that go may only have got another name.
    let silent = |c: &Column| of(&c.name).is_empty();
    let maybe = |c: &Column| -> Vec<&str> {
        let like = fresh
            .iter()
            .filter(|n| n.ty == c.ty && silent(n) && words_of(new, b, n) == words_of(old, a, c));
        like.map(|n| n.name.as_str()).collect()
    };
    let open: Vec<&Column> = gone
        .iter()
        .filter(|c| !taken.contains(&c.name.as_str()) && silent(c))
        .copied()
        .collect();
    for c in &fresh {
        let mut answers = of(&c.name);
        let before = source(c);
        answers.retain(|l| before.is_some() || !matches!(l.what, What::FromColumn(_)));
        if let Some(before) = before {
            lines.append(&mut answers);
            change((old, a, before), (new, b, c), scope, given, &mut lines);
            continue;
        }
        if !answers.is_empty() {
            lines.append(&mut answers);
            continue;
        }
        let filled = c.auto.is_some() || c.computed.is_some();
        match &c.default {
            _ if filled => {}
            Some(value) if !is_nothing(value) => {
                lines.push(Answer::new(Some(&c.name), What::OldRows(value_sql(value))));
            }
            None if !c.nullable && !open.iter().any(|o| maybe(o).contains(&c.name.as_str())) => {
                let text = format!(
                    "which value do the rows get that are there already? {}: up …",
                    shown(&c.name)
                );
                ask(&mut lines, &c.name, text);
            }
            _ => {}
        }
    }
    for c in gone.iter().filter(|c| !taken.contains(&c.name.as_str())) {
        let mut answers = of(&c.name);
        answers.retain(|l| matches!(l.what, What::Drop | What::Down(_)));
        if answers.iter().any(|l| l.what == What::Drop) {
            lines.append(&mut answers);
            continue;
        }
        let name = shown(&c.name);
        let mut text = format!("all of its values go. If that is right: {name}: drop");
        let maybe = maybe(c);
        if let Some(first) = maybe.first() {
            let most = maybe.iter().take(3).map(|n| shown(n));
            let _ = write!(
                text,
                ". If it is only called {} now, instead of this line: {}: from {name}",
                most.collect::<Vec<_>>().join(" or "),
                shown(first)
            );
        }
        ask(&mut lines, &c.name, text);
    }
    for c in &b.columns {
        if let Some(before) = a.column(&c.name) {
            let mut answers = of(&c.name);
            answers.retain(|l| !matches!(l.what, What::FromColumn(_) | What::Drop | What::New));
            lines.append(&mut answers);
            change((old, a, before), (new, b, c), scope, given, &mut lines);
        }
    }
    lines
}

/// Asks what becomes of the values of a column that is there before and after.
fn change(
    (old, a, was): (&Schema, &Table, &Column),
    (new, b, is): (&Schema, &Table, &Column),
    scope: &Scope,
    given: &Step,
    lines: &mut Vec<Answer>,
) {
    let answers = given.given(&b.name, Some(&is.name));
    let said = |l: &Answer| matches!(l.what, What::Up(_) | What::None | What::InRun);
    if answers.iter().any(said) || is.computed.is_some() {
        return;
    }
    let name = drn::word(&is.name, WORDS);
    let none = format!("If there are no such rows: {name}: none");
    let lost = || -> Option<Vec<String>> {
        let mut lost = words_of(old, a, was)?;
        let now = words_of(new, b, is)?;
        lost.retain(|w| !now.contains(w));
        (!lost.is_empty()).then_some(lost)
    };
    let text = if !holds(&is.ty, &was.ty) {
        let (from, to) = (
            drn::type_text(old, scope, &was.ty),
            drn::type_text(new, scope, &is.ty),
        );
        let cast = format!("{}::{}", text::quote(&was.name), type_sql(&is.ty));
        format!("{from} becomes {to}. If a cast is enough: {name}: up {cast}")
    } else if was.nullable && !is.nullable {
        format!("what do rows get that have no value? {name}: up …. {none}")
    } else if let Some(lost) = lost() {
        let lost = lost.join(", ");
        format!("{lost} may not be there any more. What do such rows get? {name}: up …. {none}")
    } else {
        return;
    };
    lines.push(Answer::new(Some(&is.name), What::Question(text)));
}

/// A name for a step, after what has changed.
pub fn name_of(old: &Schema, new: &Schema) -> String {
    let mut names: Vec<String> = Vec::new();
    for change in old.changes(new) {
        let (table, name) = match (&change.table, change.kind.as_str()) {
            (Some(table), "column") if change.what() == "added" => {
                (table.clone(), Some(change.name.clone()))
            }
            (Some(table), _) => (table.clone(), None),
            (None, _) => (change.name.clone(), None),
        };
        let bare = table.split('(').next().unwrap_or_default();
        let bare = bare.rsplit('.').next().unwrap_or_default();
        let name = name.map_or(bare.to_string(), |name| format!("{bare}-{name}"));
        // The first column of a table says enough.
        if !names.iter().any(|n| n.starts_with(bare)) {
            names.push(name);
        }
    }
    let plain = |c: char| {
        if c.is_ascii_alphanumeric() {
            c.to_ascii_lowercase()
        } else {
            '-'
        }
    };
    let mut name: String = names[..names.len().min(2)]
        .join("-")
        .chars()
        .map(plain)
        .take(60)
        .collect();
    while name.contains("--") {
        name = name.replace("--", "-");
    }
    match name.trim_matches('-') {
        "" => "change".into(),
        name => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "\
orders
  id: int key
  price: str
  title: str
  state: new | paid | lost = new
  remark: str?
  amount: int

old_log
  id: int key
  at: time
  text: str

trash
  x: bool
";
    const NEW: &str = "\
orders
  id: bigint key
  price: decimal
  name: str
  state: open | paid = open
  remark: str
  amount: bigint
  currency: usd | eur = usd
  seen: bool = false
  owner: int

log
  id: int key
  at: time
  text: str
  level: int?
";

    fn run(old: &str, new: &str, given: &str) -> (String, Vec<String>, Vec<String>) {
        let scope = Scope::default();
        let (old, new) = (drn::parse(old).unwrap(), drn::parse(new).unwrap());
        let given = match given {
            "" => Step::default(),
            text => Step::parse("s.drn", text, &scope).unwrap(),
        };
        let (step, left) = derive(&old, &new, &scope, &given);
        let text = step.print(&scope);
        assert_eq!(
            Step::parse("", &text, &scope).is_ok(),
            !step.name.is_empty()
        );
        (text, step.open(&scope), left)
    }

    fn head(rest: &str) -> String {
        format!("step x\nfrom 1\nto 2\n\n{rest}")
    }

    fn body(text: &str) -> &str {
        text[text.find("\nto ").unwrap() + 1..]
            .split_once('\n')
            .unwrap()
            .1
    }

    #[test]
    fn asks_what_nobody_can_know() {
        let (text, open, _) = run(OLD, NEW, "");
        let expected = "
table log
  ? this looks like old_log. If it is that one: from old_log. If not: new

table orders
  currency: old rows 'usd'
  owner: ? which value do the rows get that are there already? owner: up …
  title: ? all of its values go. If that is right: title: drop. If it is only called name now, instead of this line: name: from title
  price: ? str becomes decimal. If a cast is enough: price: up price::numeric
  state: ? new, lost may not be there any more. What do such rows get? state: up …. If there are no such rows: state: none
  remark: ? what do rows get that have no value? remark: up …. If there are no such rows: remark: none

table trash
  ? the table goes, and all of its rows. If that is right: drop
";
        assert_eq!(body(&text), expected);
        assert_eq!(open.len(), 7);
        assert!(open[1].starts_with("orders.owner: which value"));
    }

    #[test]
    fn keeps_the_answers() {
        let given = "# Mine\n".to_string()
            + &head(
                "# It had a longer name.
table log
  from old_log

table orders
  currency: old rows 'eur'
  # Nobody else could be it.
  owner: up
    (select id
       from people
      limit 1)
  name: from title  # shorter
  price: up price::numeric  # may fail
  price: down price::text
  state: up case when state = 'new' then 'open' else 'paid' end
  remark: none
  title: drop
  gone: drop

table trash
  drop

run:
  INSERT INTO x VALUES (1);

  -- again: it is a log
  insert into app.y values (2);

run after:
  INSERT INTO x SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM x);

undo:
  DELETE FROM x;

# The end
",
            );
        let (text, open, left) = run(OLD, NEW, &given);
        assert_eq!(open.len(), 1, "{open:?}");
        assert!(open[0].starts_with("run: INSERT INTO x VALUES … would bring"));
        assert_eq!(left, ["orders: title: drop", "orders: gone: drop"]);
        let body = body(&text);
        assert!(body.starts_with("\n# It had a longer name.\ntable log\n  from old_log\n\ntable orders\n  name: from title  # shorter\n  currency: old rows 'eur'\n  # Nobody else could be it.\n  owner: up\n    (select id\n       from people\n      limit 1)\n  price: up price::numeric  # may fail\n  price: down price::text\n"), "{body}");
        assert!(body.contains("\nrun:\n  INSERT INTO x VALUES (1);\n\n  -- again:"));
        assert!(body.ends_with("\nundo:\n  DELETE FROM x;\n\n# The end\n"));
        assert!(text.starts_with("# Mine\nstep x\n"));
        // And again, it is the same.
        assert_eq!(run(OLD, NEW, &text).0, text);
    }

    #[test]
    fn nothing_to_ask() {
        let old = "a\n  x: int\n  y: str(5)\n  z: decimal(5, 2)?\n";
        let new = "a\n  x: bigint\n  y: str?\n  z: decimal(7, 3)?\n  n: int?\n  c: int = 0\n  i: int auto\n\nb\n  x: int\n";
        let (text, ..) = run(old, new, "");
        assert_eq!(body(&text), "");
        // A new table that was not the old one, and then that one goes.
        let (from, to) = ("a\n  x: int\n  y: int\n", "b\n  x: int\n  y: int\n");
        let (text, open, _) = run(from, to, &head("table b\n  new\n"));
        assert_eq!(open.len(), 1);
        assert!(body(&text).starts_with("\ntable a\n  ? the table goes"));
        let (_, open, _) = run(from, to, &head("table a\n  drop\n"));
        assert!(open.is_empty(), "{open:?}");
        // Each one goes with the one it is most like.
        let (from, to) = (
            "m\n  x: int\n  y: int\nn\n  x: int\n  z: int\n  w: int\n",
            "a\n  x: int\n  z: int\n  w: int\nx.m\n  x: int\n  y: int\n",
        );
        let (_, open, _) = run(from, to, "");
        assert!(open[0].contains("like n."), "{open:?}");
        assert!(open[1].contains("like m."), "{open:?}");
        // A new type of a column that also has a new name.
        let renamed = head("table a\n  z: from x\n");
        let (_, open, _) = run("a\n  x: str\n", "a\n  z: int\n", &renamed);
        assert!(open[0].contains("z: up x::integer"), "{open:?}");
    }

    #[test]
    fn names_of_steps() {
        let name = |a: &str, b: &str| name_of(&drn::parse(a).unwrap(), &drn::parse(b).unwrap());
        assert_eq!(
            name("a\n  x: int", "a\n  x: int\n  y_z: int\n  b: int"),
            "a-y-z"
        );
        assert_eq!(
            name("a\n  x: int", "a\n  x: str\napp.b\n  x: int\nc\n  x: int"),
            "c-b"
        );
        assert_eq!(name("", "schema \"ä\""), "change");
    }

    #[test]
    fn says_where() {
        let scope = Scope::default();
        for (text, message) in [
            ("", "s.drn: line 1, column 1: a step begins with"),
            (
                "step x\nfrom 1\nto 2\n  a: drop",
                "s.drn: line 4, column 3: this line belongs to nothing",
            ),
            (
                "step x\nfrom 1\nto 2\ntable a\n  b: what",
                "s.drn: line 5, column 6: expected up, down",
            ),
            (
                "step x\nfrom 1\nto 2\ntable a\n  b: up",
                "s.drn: line 5, column 8: expected SQL",
            ),
            (
                "step x\nfrom 1\nto 2\ntable a\ntable a",
                "s.drn: line 5, column 7: a is there twice",
            ),
            (
                "step x\nfrom 1\nto 2\nrun:\nundo:\n  x",
                "s.drn: line 4, column 5: expected SQL",
            ),
            (
                "step x\nfrom 1\nto 2\nwhat",
                "s.drn: line 4, column 5: expected step",
            ),
        ] {
            let e = Step::parse("s.drn", text, &scope).unwrap_err().to_string();
            assert!(e.starts_with(message), "{text:?}\n  {e}");
        }
        // No panics, wherever it is cut.
        let all = head("table a\n  from b\n  \"ü\": up\n    1\nrun after:\n  x\n? y\n");
        for (at, _) in all.char_indices() {
            let _ = Step::parse("", &all[..at], &scope);
            let _ = Step::parse("", &all[at..], &scope);
        }
    }
}
