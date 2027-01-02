//! Whether two people, or a person and a database, have written the same thing.
//!
//! A database does not keep an expression as it was written: `price > 0` may come back
//! as `(price > (0)::numeric)`. Here both become one form. It is only for comparing:
//! types are not in it any more.

use crate::schema::text::{self, Kind, Token, value_of};
use crate::schema::*;

/// One form for an expression. What is not understood stays as it is written.
pub fn expression(sql: &str) -> String {
    let mut reader = Reader {
        list: text::solid(sql),
        at: 0,
    };
    match reader.expression(0) {
        Some(form) if reader.at == reader.list.len() => form,
        _ => sql.into(),
    }
}

struct Reader<'a> {
    list: Vec<Token<'a>>,
    at: usize,
}

/// How strongly words and symbols hold together what is beside them.
const OR: u8 = 1;
const AND: u8 = 2;
const NOT: u8 = 3;
const IS: u8 = 4;
const COMPARE: u8 = 5;
const LIKE: u8 = 6;
const OTHER: u8 = 7;
const PLUS: u8 = 8;
const TIMES: u8 = 9;
const POWER: u8 = 10;
const SIGN: u8 = 12;

/// Types of more than one word.
const LONG: [(&str, &[&str]); 4] = [
    ("character", &["varying"]),
    ("double", &["precision"]),
    ("timestamp", &["without", "with", "time", "zone"]),
    ("time", &["without", "with", "time", "zone"]),
];

impl<'a> Reader<'a> {
    fn peek(&self, word: &str) -> bool {
        self.list.get(self.at).is_some_and(|t| t.is(word))
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.peek(word);
        self.at += usize::from(found);
        found
    }

    fn need(&mut self, word: &str) -> Option<()> {
        self.eat(word).then_some(())
    }

    fn next(&mut self) -> Option<Token<'a>> {
        let token = self.list.get(self.at).copied();
        self.at += 1;
        token
    }

    fn list(&mut self, end: &str) -> Option<String> {
        let mut all = Vec::new();
        if !self.peek(end) {
            loop {
                all.push(self.expression(0)?);
                if !self.eat(",") {
                    break;
                }
            }
        }
        self.need(end)?;
        Some(all.join(","))
    }

    /// Reads over the name of a type.
    fn ty(&mut self) -> Option<()> {
        let first = self.next()?;
        first.name()?;
        while self.eat(".") {
            self.next()?.name()?;
        }
        if let Some((_, more)) = LONG.iter().find(|(word, _)| first.is(word)) {
            if self.peek("(") {
                self.at += 1;
                self.list(")")?;
            }
            while more.iter().any(|w| self.peek(w)) {
                self.at += 1;
            }
        }
        if self.eat("(") {
            self.list(")")?;
        }
        while self.eat("[") {
            if !self.peek("]") {
                self.next()?;
            }
            self.need("]")?;
        }
        Some(())
    }

    fn first(&mut self) -> Option<String> {
        if self.eat("(") {
            let inside = self.expression(0)?;
            if self.eat(",") {
                return Some(format!("row({inside},{})", self.list(")")?));
            }
            self.need(")")?;
            return Some(inside);
        }
        if self.eat("not") {
            return Some(format!("not({})", self.expression(NOT)?));
        }
        if self.eat("case") {
            let mut out = String::from("case(");
            if !self.peek("when") {
                out += &self.expression(0)?;
            }
            while self.eat("when") {
                out += &format!(";{}", self.expression(0)?);
                self.need("then")?;
                out += &format!(":{}", self.expression(0)?);
            }
            // Without `else`, it is nothing.
            let rest = match self.eat("else") {
                true => self.expression(0)?,
                false => text::quote("null"),
            };
            self.need("end")?;
            return Some(format!("{out};{rest})"));
        }
        if self.eat("cast") {
            self.need("(")?;
            let inside = self.expression(0)?;
            self.need("as")?;
            self.ty()?;
            self.need(")")?;
            return Some(inside);
        }
        if self.eat("array") {
            self.need("[")?;
            return Some(format!("[{}]", self.list("]")?));
        }
        let token = self.next()?;
        match token.kind {
            Kind::Number => Some(token.text.to_lowercase()),
            Kind::Text => Some(text::literal(&value_of(token.text)?)),
            Kind::Symbol if matches!(token.text, "-" | "+") => {
                let inside = self.expression(SIGN)?;
                Some(match token.text {
                    "-" => format!("-{inside}"),
                    _ => inside,
                })
            }
            Kind::Word | Kind::Quoted => {
                const NOT_HERE: [&str; 6] =
                    ["select", "exists", "with", "from", "distinct", "over"];
                if NOT_HERE.iter().any(|w| token.is(w)) {
                    return None;
                }
                // A literal of a type: `date '2026-01-01'`
                let next = self.list.get(self.at);
                if next.is_some_and(|t| t.kind == Kind::Text) {
                    return self.first();
                }
                let mut name = text::quote(&token.name()?);
                while self.eat(".") {
                    name = text::quote(&self.next()?.name()?);
                }
                if self.eat("(") {
                    // Some functions are words of SQL, such as `any`.
                    let name = name.trim_matches('"');
                    return Some(format!("{name}({})", self.list(")")?));
                }
                Some(name)
            }
            _ => None,
        }
    }

    fn expression(&mut self, least: u8) -> Option<String> {
        let mut left = self.first()?;
        loop {
            // What comes behind a value, and is a part of it.
            if self.eat("::") {
                self.ty()?;
                continue;
            }
            if self.eat("[") {
                left = format!("{left}[{}", self.expression(0)?);
                if self.eat(":") {
                    left = format!("{left}:{}", self.expression(0)?);
                }
                self.need("]")?;
                left += "]";
                continue;
            }
            let Some(token) = self.list.get(self.at).copied() else {
                return Some(left);
            };
            let symbol = token.kind == Kind::Symbol;
            let begin = self.at;
            if token.is("collate") {
                self.at += 1;
                let mut name = self.next()?.name()?;
                while self.eat(".") {
                    name = self.next()?.name()?;
                }
                left = format!("{left} collate {}", text::quote(&name));
                continue;
            }
            if token.is("at") {
                self.at += 1;
                self.need("time")?;
                self.need("zone")?;
                left = format!("timezone({},{left})", self.expression(SIGN)?);
                continue;
            }
            if token.is("and") || token.is("or") {
                let (strength, word) = match token.is("and") {
                    true => (AND, "and"),
                    false => (OR, "or"),
                };
                if strength <= least {
                    return Some(left);
                }
                let mut all = vec![left];
                while self.eat(word) {
                    all.push(self.expression(strength)?);
                }
                // `a and (b and c)` is the same as without brackets.
                let begins = format!("{word}(");
                let all = all.iter().map(|x| {
                    let inside = x.strip_prefix(&begins).and_then(|x| x.strip_suffix(')'));
                    inside.unwrap_or(x).to_string()
                });
                left = format!("{word}({})", all.collect::<Vec<_>>().join("&"));
                continue;
            }
            if token.is("is") {
                if IS <= least {
                    return Some(left);
                }
                self.at += 1;
                let not = self.eat("not");
                let what = match self.eat("distinct") {
                    true => {
                        self.need("from")?;
                        format!("distinct {}", self.expression(IS)?)
                    }
                    false => self.next()?.name()?,
                };
                left = match not {
                    true => format!("not(is({left},{what}))"),
                    false => format!("is({left},{what})"),
                };
                continue;
            }
            let not = self.eat("not");
            let like = [("like", "~~"), ("ilike", "~~*")];
            if let Some((word, sign)) = like.iter().find(|(w, _)| self.peek(w)) {
                if LIKE <= least {
                    self.at = begin;
                    return Some(left);
                }
                self.need(word)?;
                let sign = if not {
                    format!("!{sign}")
                } else {
                    (*sign).into()
                };
                left = format!("({left}{sign}{})", self.expression(LIKE)?);
                continue;
            }
            if self.peek("between") {
                if LIKE <= least {
                    self.at = begin;
                    return Some(left);
                }
                self.at += 1;
                let low = self.expression(LIKE)?;
                self.need("and")?;
                let high = self.expression(LIKE)?;
                left = match not {
                    true => format!("or(({left}<{low})&({left}>{high}))"),
                    false => format!("and(({left}>={low})&({left}<={high}))"),
                };
                continue;
            }
            if self.peek("in") {
                if LIKE <= least {
                    self.at = begin;
                    return Some(left);
                }
                self.at += 1;
                self.need("(")?;
                let list = self.list(")")?;
                left = match not {
                    true => format!("({left}<>all([{list}]))"),
                    false => format!("({left}=any([{list}]))"),
                };
                continue;
            }
            if not || !symbol || [")", "]", ",", ";", ":", ".", "("].contains(&token.text) {
                self.at = begin;
                return Some(left);
            }
            let strength = match token.text {
                "=" | "<" | ">" | "<=" | ">=" | "<>" | "!=" => COMPARE,
                "+" | "-" => PLUS,
                "*" | "/" | "%" => TIMES,
                "^" => POWER,
                _ => OTHER,
            };
            if strength <= least {
                return Some(left);
            }
            self.at += 1;
            let sign = if token.text == "!=" { "<>" } else { token.text };
            left = format!("({left}{sign}{})", self.expression(strength)?);
        }
    }
}

/// A query or a statement without what databases add or leave out when they print it.
fn statement(sql: &str) -> String {
    let list = text::solid(sql);
    let mut out: Vec<String> = Vec::new();
    let mut at = 0;
    while let Some(token) = list.get(at) {
        at += 1;
        if token.text == "::" {
            let mut reader = Reader {
                list: list[at..].to_vec(),
                at: 0,
            };
            if reader.ty().is_some() {
                at += reader.at;
            }
            continue;
        }
        if list.get(at).is_some_and(|t| t.text == ".") && token.name().is_some() {
            at += 1;
            continue;
        }
        if ["(", ")", ";"].contains(&token.text) || token.is("as") {
            continue;
        }
        out.push(match token.kind {
            Kind::Text => value_of(token.text).unwrap_or_else(|| {
                let tag = token.text[1..].find('$').map_or(0, |at| at + 2);
                let end = token.text.len().saturating_sub(tag);
                token.text.get(tag..end).unwrap_or(token.text).into()
            }),
            Kind::Word => token.text.to_lowercase(),
            Kind::Quoted => token.name().unwrap_or_default(),
            _ => token.text.replace("!=", "<>"),
        });
    }
    out.join(" ")
}

/// The words of a function may be in another order.
fn function(sql: &str) -> String {
    let text = statement(sql);
    let mut words: Vec<&str> = text.split(' ').collect();
    words.retain(|w| !["or", "replace", "create", "volatile"].contains(w));
    words.sort_unstable();
    words.join(" ")
}

pub fn value(v: &Value) -> Value {
    match v {
        Value::Sql(sql) => Value::Sql(expression(sql)),
        other => other.clone(),
    }
}

pub fn index(i: &Index) -> Index {
    let mut i = i.clone();
    for part in &mut i.parts {
        if let IndexOf::Expression(sql) = &part.of {
            part.of = IndexOf::Expression(expression(sql));
        }
    }
    i.predicate = i.predicate.map(|sql| expression(&sql));
    i
}

pub fn check(c: &Check) -> Check {
    Check {
        expression: expression(&c.expression),
        ..c.clone()
    }
}

pub fn column(c: &Column) -> Column {
    let mut c = c.clone();
    c.default = c.default.as_ref().map(value);
    if let Some(computed) = &mut c.computed {
        computed.expression = expression(&computed.expression);
    }
    c
}

pub fn view(v: &View) -> View {
    View {
        definition: statement(&v.definition),
        indexes: v.indexes.iter().map(index).collect(),
        ..v.clone()
    }
}

pub fn same_function(a: &Function, b: &Function) -> bool {
    a.definition == b.definition || function(&a.definition) == function(&b.definition)
}

pub fn same_other(a: &Other, b: &Other) -> bool {
    a.definition == b.definition || statement(&a.definition) == statement(&b.definition)
}

/// A schema in which all of this has one form.
fn formed(s: &Schema) -> Schema {
    let mut s = s.clone();
    for t in &mut s.tables {
        t.columns = t.columns.iter().map(column).collect();
        t.checks = t.checks.iter().map(check).collect();
        t.indexes = t.indexes.iter().map(index).collect();
        for c in &mut t.constraints {
            c.definition = statement(&c.definition);
        }
    }
    for d in &mut s.domains {
        d.checks = d.checks.iter().map(check).collect();
        d.default = d.default.as_ref().map(value);
    }
    s.views = s.views.iter().map(view).collect();
    for f in &mut s.functions {
        f.definition = function(&f.definition);
    }
    for t in &mut s.triggers {
        t.definition = statement(&t.definition).replace("execute procedure", "execute function");
    }
    for o in &mut s.other {
        o.definition = statement(&o.definition);
    }
    s
}

/// What is different in two schemas beyond the way in which it is written.
pub fn changes(a: &Schema, b: &Schema) -> Vec<Change> {
    let all = a.changes(b);
    if all.is_empty() {
        return all;
    }
    let (x, y) = (formed(a), formed(b));
    let key = |c: &Change| (c.kind.clone(), c.table.clone(), c.name.clone());
    let real: Vec<_> = x.changes(&y).iter().map(key).collect();
    all.into_iter().filter(|c| real.contains(&key(c))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions() {
        for (a, b) in [
            ("price > 0", "(price > (0)::numeric)"),
            ("a>0 and b<1 AND c", "((a > 0) AND (b < 1) AND c)"),
            (
                "kind in ('a', 'b')",
                "((kind)::text = ANY ((ARRAY['a'::character varying, 'b'::character varying])::text[]))",
            ),
            ("x not like 'a%'", "(x !~~ 'a%'::text)"),
            ("x between 1 and 2", "((x >= 1) AND (x <= 2))"),
            ("lower(name) <> ''", "(lower((name)::text) <> ''::text)"),
            ("a is not null or not b", "((a IS NOT NULL) OR (NOT b))"),
            ("at > date '2026-01-01'", "(at > '2026-01-01'::date)"),
            ("books.price != 1", "(price <> 1)"),
            (
                "case when a then 1 end",
                "CASE WHEN a THEN 1 ELSE NULL::integer END",
            ),
            ("-1", "'-1'::integer"),
        ] {
            let same = expression(a) == expression(b);
            assert_eq!(same, a != "-1", "{} {}", expression(a), expression(b));
        }
        for (a, b) in [
            ("(a or b) and c", "a or b and c"),
            ("(a + b) * c", "a + b * c"),
            ("a - (b - c)", "a - b - c"),
            ("a > 0", "a >= 0"),
            ("not (a and b)", "not a and b"),
            ("a = 'x'", "a = 'X'"),
        ] {
            assert_ne!(expression(a), expression(b), "{a}");
        }
    }

    #[test]
    fn statements() {
        let a = "select id, title from books where price > 0";
        let b = " SELECT books.id,\n    books.title\n   FROM books\n  WHERE (books.price > (0)::numeric);";
        assert_eq!(statement(a), statement(b));
        let a = "create function f(a int) returns trigger language plpgsql as $$begin return new; end$$";
        let b = "CREATE OR REPLACE FUNCTION public.f(a int)\n RETURNS trigger\n LANGUAGE plpgsql\nAS $function$begin return new; end$function$\n";
        assert_eq!(function(a), function(b));
    }
}
