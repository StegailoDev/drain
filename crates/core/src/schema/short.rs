//! Short forms of things that are SQL in the model: `free | pro` and `int(> 0)` are
//! checks, and `before insert: f()` is a trigger.
//!
//! All of them work in the same way: what the short form stands for is written out, and
//! only if that is exactly what the database has, the short form is used.

use super::model::*;
use super::sql::full;
use super::text::{self, Kind, Token};

/// What a column may hold, written within its type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Narrow {
    /// `free | pro`
    Words(Vec<String>),
    /// `> 0`, `<= 80`
    Side { operator: String, number: String },
    /// `1..80`
    Between(String, String),
}

const OPERATORS: [&str; 4] = [">=", ">", "<=", "<"];

/// Digits, and maybe a sign and a point. PostgreSQL prints others in another way.
fn is_plain(number: &str) -> bool {
    let digits = number.strip_prefix('-').unwrap_or(number);
    let all = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
    match digits.split_once('.') {
        Some((before, after)) => all(before) && all(after),
        None => all(digits),
    }
}

/// A number as PostgreSQL prints it in a comparison with a column of this type.
fn number_sql(number: &str, ty: &Type) -> Option<String> {
    let cast = match ty {
        Type::Decimal(_) => "::numeric",
        Type::Real | Type::Double => "::double precision",
        _ => "",
    };
    let negative = number.starts_with('-');
    if number.contains('.') {
        let plain = match negative {
            true => format!("'{number}'::numeric"),
            false => number.into(),
        };
        return match ty {
            Type::Decimal(_) => Some(plain),
            _ if cast.is_empty() => None,
            _ => Some(plain + cast),
        };
    }
    let plain = match (number.parse::<i32>(), number.parse::<i64>()) {
        (Ok(_), _) if negative => format!("'{number}'::integer"),
        (Ok(_), _) => number.into(),
        (_, Ok(_)) => format!("'{number}'::bigint"),
        _ => return None,
    };
    Some(plain + cast)
}

impl Narrow {
    /// `> 0`, `1..80`
    pub fn range(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(operator) = OPERATORS.iter().find(|o| text.starts_with(**o)) {
            let number = text[operator.len()..].trim();
            return is_plain(number).then(|| Self::Side {
                operator: operator.to_string(),
                number: number.into(),
            });
        }
        let (low, high) = text.split_once("..")?;
        let (low, high) = (low.trim(), high.trim());
        (is_plain(low) && is_plain(high)).then(|| Self::Between(low.into(), high.into()))
    }

    /// Whether a column of this type can have it.
    pub fn fits(&self, ty: &Type) -> bool {
        self.expression("x", ty).is_some()
    }

    /// The check that it stands for.
    pub fn expression(&self, column: &str, ty: &Type) -> Option<String> {
        let column = text::quote(column);
        let of = match ty {
            Type::Text => format!("length({column})"),
            Type::SmallInt | Type::Int | Type::BigInt => column.clone(),
            Type::Decimal(_) | Type::Real | Type::Double => column.clone(),
            _ => return None,
        };
        match self {
            Self::Words(words) => {
                let words = words.iter().map(|w| format!("{}::text", text::literal(w)));
                let words = words.collect::<Vec<_>>().join(", ");
                (*ty == Type::Text).then(|| format!("{column} = ANY (ARRAY[{words}])"))
            }
            Self::Side { operator, number } => {
                Some(format!("{of} {operator} {}", number_sql(number, ty)?))
            }
            Self::Between(low, high) => {
                let (low, high) = (number_sql(low, ty)?, number_sql(high, ty)?);
                Some(format!("{of} >= {low} AND {of} <= {high}"))
            }
        }
    }

    /// The short form of a check, if it has one.
    pub fn of(expression: &str, column: &str, ty: &Type) -> Option<Self> {
        let list = text::solid(expression);
        let found = if list.get(1).is_some_and(|t| t.text == "=") {
            let texts = list.iter().filter(|t| t.kind == Kind::Text);
            let words: Option<Vec<String>> = texts.map(|t| text::value_of(t.text)).collect();
            let words = words?;
            let twice = (1..words.len()).any(|i| words[..i].contains(&words[i]));
            if words.len() < 2 || twice {
                return None;
            }
            Self::Words(words)
        } else {
            let operators: Vec<&str> = list
                .iter()
                .map(|t| t.text)
                .filter(|t| OPERATORS.contains(t))
                .collect();
            let numbers: Vec<String> = list
                .iter()
                .filter_map(|t| match t.kind {
                    Kind::Number => Some(t.text.to_string()),
                    Kind::Text => text::value_of(t.text),
                    _ => None,
                })
                .collect();
            match (&operators[..], &numbers[..]) {
                ([operator], [number]) => Self::Side {
                    operator: operator.to_string(),
                    number: number.clone(),
                },
                ([">=", "<="], [low, high]) => Self::Between(low.clone(), high.clone()),
                _ => return None,
            }
        };
        let plain = match &found {
            Self::Words(_) => true,
            Self::Side { number, .. } => is_plain(number),
            Self::Between(low, high) => is_plain(low) && is_plain(high),
        };
        (plain && found.expression(column, ty)? == expression).then_some(found)
    }
}

/// What a trigger does, without its name and its table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Runs {
    pub before: bool,
    /// In the order of PostgreSQL: see [`EVENTS`].
    pub events: [bool; 4],
    /// `update of` these.
    pub columns: Vec<String>,
    pub constraint: Option<Timing>,
    pub per_statement: bool,
    /// Without brackets around it.
    pub when: Option<String>,
    pub function: Name,
    pub arguments: String,
}

pub const EVENTS: [&str; 4] = ["insert", "delete", "update", "truncate"];
const UPDATE: usize = 2;

impl Runs {
    /// The whole statement.
    pub fn definition(&self, name: &str, on: &Name) -> String {
        let events = EVENTS.iter().zip(self.events).filter(|(_, is)| *is);
        let events = events.map(|(event, _)| {
            let mut out = event.to_uppercase();
            if *event == EVENTS[UPDATE] && !self.columns.is_empty() {
                let columns = self.columns.iter().map(|c| text::quote(c));
                out += &format!(" OF {}", columns.collect::<Vec<_>>().join(", "));
            }
            out
        });
        let constraint = match self.constraint {
            None => ("", ""),
            Some(Timing::Immediate) => ("CONSTRAINT ", "NOT DEFERRABLE INITIALLY IMMEDIATE "),
            Some(Timing::Deferrable) => ("CONSTRAINT ", "DEFERRABLE INITIALLY IMMEDIATE "),
            Some(Timing::Deferred) => ("CONSTRAINT ", "DEFERRABLE INITIALLY DEFERRED "),
        };
        let when = match &self.when {
            Some(when) => format!("WHEN ({when}) "),
            None => String::new(),
        };
        format!(
            "CREATE {}TRIGGER {} {} {} ON {} {}FOR EACH {} {when}EXECUTE FUNCTION {}({})",
            constraint.0,
            text::quote(name),
            if self.before { "BEFORE" } else { "AFTER" },
            events.collect::<Vec<_>>().join(" OR "),
            full(on),
            constraint.1,
            if self.per_statement {
                "STATEMENT"
            } else {
                "ROW"
            },
            full(&self.function),
            self.arguments,
        )
    }

    /// What the statement of a trigger says, if a line can say all of it.
    pub fn of(trigger: &Trigger) -> Option<Self> {
        let sql = &trigger.definition;
        let list = text::solid(sql);
        let has = |word: &str| list.iter().position(|t| t.text == word);
        let mut runs = Self {
            before: has("BEFORE").is_some(),
            per_statement: has("STATEMENT").is_some(),
            ..Self::default()
        };
        if has("CONSTRAINT").is_some() {
            runs.constraint = Some(match () {
                () if has("DEFERRED").is_some() => Timing::Deferred,
                () if has("NOT").is_some_and(|at| has("FOR") > Some(at)) => Timing::Immediate,
                () => Timing::Deferrable,
            });
        }
        let begin = has("BEFORE").or(has("AFTER"))?;
        let end = begin + list[begin..].iter().position(|t| t.text == "ON")?;
        for (i, event) in EVENTS.iter().enumerate() {
            let events = &list[begin..end];
            let word = events.iter().find(|t| t.text == event.to_uppercase());
            runs.events[i] = word.is_some();
        }
        if let Some(of) = list[begin..end].iter().position(|t| t.text == "OF") {
            for token in &list[begin + of + 1..end] {
                match token.text {
                    "," => {}
                    "OR" => break,
                    _ => runs.columns.push(token.name()?),
                }
            }
        }
        // Behind the condition, which may hold any word.
        let execute = list.iter().rposition(|t| t.text == "EXECUTE")?;
        let (name, rest) = name_at(list.get(execute + 2..)?)?;
        runs.function = name;
        let call = rest.first().filter(|t| t.text == "(")?;
        let at = call.text.as_ptr() as usize - sql.as_ptr() as usize;
        let length = text::enclosed(&sql[at..])?;
        runs.arguments = sql[at + 1..at + length - 1].to_string();
        if let Some(when) = sql.find(" WHEN (") {
            let from = when + " WHEN ".len();
            let length = text::enclosed(&sql[from..])?;
            runs.when = Some(sql[from + 1..from + length - 1].to_string());
        }
        let one_line = !sql.contains(['\n', '\r']);
        (one_line && runs.definition(&trigger.name, &trigger.on) == *sql).then_some(runs)
    }
}

/// `items` or `app.items`, and what follows.
fn name_at<'a, 'b>(list: &'b [Token<'a>]) -> Option<(Name, &'b [Token<'a>])> {
    let first = list.first()?.name()?;
    match list.get(1).is_some_and(|t| t.text == ".") {
        true => Some((Name::new(first, list.get(2)?.name()?), &list[3..])),
        false => Some((Name::public(first), &list[1..])),
    }
}

/// Where the first `:` is that belongs to no cast and is in no brackets.
pub fn colon(text: &str) -> Option<usize> {
    let (mut at, mut depth) = (0, 0);
    for token in text::tokens(text) {
        if token.kind == Kind::Symbol {
            match token.text {
                "(" | "[" => depth += 1,
                ")" | "]" => depth -= 1,
                ":" if depth == 0 => return Some(at),
                _ => {}
            }
        }
        at += token.text.len();
    }
    None
}

/// A long condition in lines, each of which but the first begins with `AND` or `OR`.
/// With one space between them, they are what they were.
pub fn lines(condition: &str) -> Vec<&str> {
    let split = |word: &str| {
        let list = text::tokens(condition);
        let (mut parts, mut from, mut at, mut depth) = (Vec::new(), 0, 0, 0);
        for (i, token) in list.iter().enumerate() {
            match token.text {
                "(" | "[" | "CASE" if token.kind != Kind::Text => depth += 1,
                ")" | "]" | "END" if token.kind != Kind::Text => depth -= 1,
                text if text == word
                    && token.kind == Kind::Word
                    && depth == 0
                    && i > 0
                    && list[i - 1].text == " " =>
                {
                    parts.push(&condition[from..at - 1]);
                    from = at;
                }
                _ => {}
            }
            at += token.text.len();
        }
        parts.push(&condition[from..]);
        parts
    };
    let or = split("OR");
    if or.len() > 1 { or } else { split("AND") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_and_back() {
        let decimal = Type::Decimal(Some((12, 2)));
        for (sql, ty, short) in [
            ("n > 0", Type::BigInt, Some("> 0")),
            ("n >= '-5'::integer", Type::Int, Some(">= -5")),
            (
                "n < '9999999999'::bigint",
                Type::BigInt,
                Some("< 9999999999"),
            ),
            ("n >= 0 AND n <= 100", Type::SmallInt, Some("0..100")),
            ("n >= 0::numeric", decimal.clone(), Some(">= 0")),
            ("n > 0.5", decimal.clone(), Some("> 0.5")),
            ("n > '-0.5'::numeric", decimal, Some("> -0.5")),
            ("n > 0::double precision", Type::Double, Some("> 0")),
            (
                "n >= '-0.5'::numeric::double precision AND n <= 1.5::double precision",
                Type::Real,
                Some("-0.5..1.5"),
            ),
            ("length(n) <= 80", Type::Text, Some("<= 80")),
            (
                "length(n) >= 1 AND length(n) <= 80",
                Type::Text,
                Some("1..80"),
            ),
            // Something else is meant by each of these.
            ("m > 0", Type::Int, None),
            ("n > 0 AND m <= 5", Type::Int, None),
            ("n >= 0 OR n <= 5", Type::Int, None),
            ("n > 0", Type::Double, None),
            ("n > 0", Type::Text, None),
            ("n <> 0", Type::Int, None),
            ("length(n) > 0", Type::VarChar(Some(5)), None),
        ] {
            let found = Narrow::of(sql, "n", &ty);
            assert_eq!(found, short.and_then(Narrow::range), "{sql}");
        }
        let sql = "\"Plan\" = ANY (ARRAY['a'::text, 'it''s'::text])";
        let words = Narrow::Words(vec!["a".into(), "it's".into()]);
        assert_eq!(Narrow::of(sql, "Plan", &Type::Text), Some(words));
        for sql in [
            "n = ANY (ARRAY['a'::text])",
            "n = ANY (ARRAY['a'::text, 'a'::text])",
            "n = ANY (ARRAY['a'::text, lower('B'::text)])",
            "n = 'a'::text",
        ] {
            assert_eq!(Narrow::of(sql, "n", &Type::Text), None, "{sql}");
        }
        for text in ["", ">", "> x", "1..", "..5", "1e5..2", "> 0x1", "1.5.2"] {
            assert_eq!(Narrow::range(text), None, "{text}");
        }
        assert!(!Narrow::range("> 0.5").unwrap().fits(&Type::Int));
    }

    #[test]
    fn triggers_and_back() {
        let trigger = |sql: &str| Trigger {
            name: "t".into(),
            on: Name::new("app", "items"),
            definition: sql.into(),
            fires: Fires::Usually,
            comment: None,
        };
        for sql in [
            "CREATE TRIGGER t BEFORE INSERT ON app.items FOR EACH ROW EXECUTE FUNCTION f()",
            "CREATE TRIGGER t AFTER INSERT OR DELETE OR UPDATE OF a, \"B c\" OR TRUNCATE ON app.items FOR EACH STATEMENT EXECUTE FUNCTION app.f('x, y', '1')",
            "CREATE CONSTRAINT TRIGGER t AFTER INSERT ON app.items DEFERRABLE INITIALLY DEFERRED FOR EACH ROW WHEN (new.a IS NOT NULL AND (new.b <> 'ON'::text OR f(new.c))) EXECUTE FUNCTION f()",
            "CREATE CONSTRAINT TRIGGER t AFTER INSERT ON app.items NOT DEFERRABLE INITIALLY IMMEDIATE FOR EACH ROW WHEN (new.a IS NOT NULL) EXECUTE FUNCTION f()",
            "CREATE CONSTRAINT TRIGGER t AFTER INSERT ON app.items DEFERRABLE INITIALLY IMMEDIATE FOR EACH ROW WHEN (NOT new.a) EXECUTE FUNCTION f()",
        ] {
            let found = Runs::of(&trigger(sql));
            let found = found.unwrap_or_else(|| panic!("{sql}"));
            assert_eq!(found.definition("t", &Name::new("app", "items")), sql);
        }
        for sql in [
            "CREATE TRIGGER t …",
            "CREATE TRIGGER other BEFORE INSERT ON app.items FOR EACH ROW EXECUTE FUNCTION f()",
            "CREATE TRIGGER t AFTER INSERT ON app.items REFERENCING NEW TABLE AS n FOR EACH STATEMENT EXECUTE FUNCTION f()",
            "CREATE TRIGGER t INSTEAD OF INSERT ON app.items FOR EACH ROW EXECUTE FUNCTION f()",
            "CREATE TRIGGER t BEFORE INSERT ON app.items FOR EACH ROW EXECUTE",
            "",
        ] {
            assert_eq!(Runs::of(&trigger(sql)), None, "{sql}");
        }
    }

    #[test]
    fn lines_and_colons() {
        let sql = "a > 0 AND (b OR c) OR d = ' OR ' OR CASE WHEN x OR y THEN z END";
        let found = lines(sql);
        assert_eq!(found.len(), 3, "{found:?}");
        assert_eq!(found.join(" "), sql);
        assert_eq!(lines("a AND b"), ["a", "AND b"]);
        assert_eq!(colon("a::text <> ':' AND (b: c): f()"), Some(25));
        assert_eq!(colon("a::text"), None);
    }
}
