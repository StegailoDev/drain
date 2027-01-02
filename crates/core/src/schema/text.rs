//! Small work on SQL as text: its tokens, quotes, and one way to write an expression
//! that different versions of PostgreSQL print differently.

use super::model::{Type, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Also comments.
    Space,
    Word,
    /// `"Name"`
    Quoted,
    /// `'text'`, `E'text'`, `$$text$$`
    Text,
    Number,
    /// `::`, `.`, `>=`, or one of `()[],;`
    Symbol,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
}

impl Token<'_> {
    pub fn is(&self, text: &str) -> bool {
        matches!(self.kind, Kind::Word | Kind::Symbol) && self.text.eq_ignore_ascii_case(text)
    }

    /// The name that it stands for, if it is one.
    pub fn name(&self) -> Option<String> {
        match self.kind {
            Kind::Word => Some(self.text.to_lowercase()),
            Kind::Quoted => Some(self.text[1..self.text.len() - 1].replace("\"\"", "\"")),
            _ => None,
        }
    }
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// All of `sql` in pieces. It never fails: what has no end goes to the end.
pub fn tokens(sql: &str) -> Vec<Token<'_>> {
    let mut list = Vec::new();
    let mut rest = sql;
    while let Some(first) = rest.chars().next() {
        let until = |found: Option<usize>| found.unwrap_or(rest.len());
        let (kind, len) = match first {
            c if c.is_whitespace() => (Kind::Space, until(rest.find(|c: char| !c.is_whitespace()))),
            '-' if rest.starts_with("--") => (Kind::Space, until(rest.find('\n'))),
            '/' if rest.starts_with("/*") => (Kind::Space, until(rest.find("*/").map(|at| at + 2))),
            '\'' => (Kind::Text, closing(rest, 1, '\'', false)),
            'E' | 'e' if rest[1..].starts_with('\'') => (Kind::Text, closing(rest, 2, '\'', true)),
            '"' => (Kind::Quoted, closing(rest, 1, '"', false)),
            '$' if dollar(rest).is_some() => {
                let tag = dollar(rest).unwrap_or_default();
                let end = rest[tag.len()..].find(tag);
                (Kind::Text, until(end.map(|at| at + 2 * tag.len())))
            }
            c if c.is_ascii_digit() => {
                let part = |c: char| c.is_ascii_alphanumeric() || c == '.';
                (Kind::Number, until(rest.find(|c| !part(c))))
            }
            c if is_word(c) => (Kind::Word, until(rest.find(|c| !is_word(c)))),
            c if "()[],;.".contains(c) => (Kind::Symbol, 1),
            ':' if rest.starts_with("::") => (Kind::Symbol, 2),
            _ => {
                let part = |c: char| "+-*/<>=~!@#%^&|`?:".contains(c);
                let len = until(rest.find(|c| !part(c)));
                (Kind::Symbol, len.max(first.len_utf8()))
            }
        };
        let (text, next) = rest.split_at(len);
        list.push(Token { kind, text });
        rest = next;
    }
    list
}

/// The length of a text in quotes, which are doubled or escaped inside.
fn closing(text: &str, from: usize, quote: char, escapes: bool) -> usize {
    let mut chars = text[from..].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if escapes && c == '\\' {
            chars.next();
        } else if c == quote {
            match chars.peek() {
                Some((_, next)) if *next == quote => drop(chars.next()),
                _ => return from + at + 1,
            }
        }
    }
    text.len()
}

/// `$$` or `$tag$` at the beginning.
fn dollar(text: &str) -> Option<&str> {
    let end = text[1..].find(|c: char| !c.is_alphanumeric() && c != '_')? + 1;
    let digit = text[1..].starts_with(|c: char| c.is_ascii_digit());
    (text[end..].starts_with('$') && !digit).then(|| &text[..=end])
}

/// All names in an expression, as the database knows them.
pub fn names(sql: &str) -> Vec<String> {
    tokens(sql).iter().filter_map(Token::name).collect()
}

/// The same, also of SQL within texts, as in the body of a function.
pub fn all_names(sql: &str) -> Vec<String> {
    let mut all = Vec::new();
    for token in tokens(sql) {
        all.extend(token.name());
        if token.kind == Kind::Text {
            let quote = dollar(token.text).map_or(1, str::len);
            let inner = token
                .text
                .get(quote..token.text.len().saturating_sub(quote));
            all.extend(all_names(inner.unwrap_or_default()));
        }
    }
    all
}

/// The function that an expression consists of.
pub fn function_of(sql: &str) -> Option<&str> {
    let list: Vec<_> = solid(sql);
    let open = list.iter().position(|t| t.text == "(")?;
    let named = open > 0
        && list[..open]
            .iter()
            .all(|t| t.kind == Kind::Word || t.text == ".");
    (named && closes(&list, open) == Some(list.len() - 1)).then(|| list[open - 1].text)
}

/// Without spaces and comments.
pub fn solid(sql: &str) -> Vec<Token<'_>> {
    let mut list = tokens(sql);
    list.retain(|t| t.kind != Kind::Space);
    list
}

/// Where the bracket at `open` is closed.
fn closes(list: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (i, token) in list.iter().enumerate().skip(open) {
        match token.text {
            "(" | "[" if token.kind == Kind::Symbol => depth += 1,
            ")" | "]" if token.kind == Kind::Symbol => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The length of what is in brackets at the beginning of `sql`, with them.
pub fn enclosed(sql: &str) -> Option<usize> {
    let list = tokens(sql);
    let end = list
        .first()
        .filter(|t| t.text == "(")
        .and(closes(&list, 0))?;
    Some(list[..=end].iter().map(|t| t.text.len()).sum())
}

/// What a literal stands for.
pub fn value_of(literal: &str) -> Option<String> {
    if let Some(text) = literal.strip_prefix('\'') {
        return Some(text.strip_suffix('\'')?.replace("''", "'"));
    }
    let text = literal
        .strip_prefix(['E', 'e'])?
        .strip_prefix('\'')?
        .strip_suffix('\'')?;
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                c if c.is_ascii_digit() || c == 'x' || c == 'u' || c == 'U' => return None,
                c => out.push(c),
            },
            '\'' => {
                chars.next_if_eq(&'\'');
                out.push('\'');
            }
            c => out.push(c),
        }
    }
    Some(out)
}

/// A text as a literal, on one line.
pub fn literal(text: &str) -> String {
    let doubled = text.replace('\'', "''");
    if !text.contains(['\\', '\n', '\r', '\t']) {
        return format!("'{doubled}'");
    }
    let escaped = doubled
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t");
    format!("E'{escaped}'")
}

/// A name as SQL needs it.
pub fn quote(name: &str) -> String {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '$';
    let begins = name.starts_with(|c: char| c.is_ascii_lowercase() || c == '_');
    if begins && name.chars().all(plain) && !RESERVED.split(' ').any(|word| word == name) {
        return name.into();
    }
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Words of PostgreSQL that are no names without quotes, at least not everywhere.
const RESERVED: &str = "\
    all analyse analyze and any array as asc asymmetric authorization between bigint binary \
    bit boolean both case cast char character check coalesce collate collation column \
    concurrently constraint create cross current_catalog current_date current_role \
    current_schema current_time current_timestamp current_user dec decimal default deferrable \
    desc distinct do else end except exists extract false fetch float for foreign freeze from \
    full grant greatest group grouping having ilike in initially inner inout int integer \
    intersect interval into is isnull join json json_array json_arrayagg json_exists \
    json_object json_objectagg json_query json_scalar json_serialize json_table json_value \
    lateral leading least left like limit localtime localtimestamp merge_action national \
    natural nchar none normalize not notnull null nullif numeric offset on only or order out \
    outer overlaps overlay placing position precision primary real references returning right \
    row select session_user setof similar smallint some substring symmetric system_user table \
    tablesample then time timestamp to trailing treat trim true union unique user using values \
    varchar variadic verbose when where window with xmlattributes xmlconcat xmlelement \
    xmlexists xmlforest xmlnamespaces xmlparse xmlpi xmlroot xmlserialize xmltable";

/// An expression on one line, and without what versions of PostgreSQL see differently.
pub fn expression(sql: &str) -> String {
    let list = tokens(sql);
    let mut out: Vec<(Kind, String)> = Vec::new();
    for (i, token) in list.iter().enumerate() {
        let cast = list.get(i + 1).is_some_and(|next| next.text == "::");
        if token.kind == Kind::Text && cast && out.last().is_some_and(|(_, t)| t == "B") {
            // Bits, as old versions print them.
            out.pop();
        }
        let text = match token.kind {
            Kind::Space if out.is_empty() => continue,
            Kind::Space => " ".to_string(),
            Kind::Text if token.text.contains(['\n', '\r']) => match value_of(token.text) {
                Some(value) => literal(&value),
                None => token.text.to_string(),
            },
            _ => token.text.to_string(),
        };
        // It breaks lines after brackets, and not in every version.
        let after = |what: &[&str]| out.last().is_some_and(|(_, t)| what.contains(&t.as_str()));
        if token.kind == Kind::Space && after(&["(", "[", " "]) {
            continue;
        }
        if matches!(text.as_str(), ")" | "]" | ",") && after(&[" "]) {
            out.pop();
        }
        out.push((token.kind, text));
    }
    while out.last().is_some_and(|(_, text)| text == " ") {
        out.pop();
    }
    let text: String = out.into_iter().map(|(_, text)| text).collect();
    plain_list(bare(&text))
}

/// Without brackets around all of it.
pub fn bare(sql: &str) -> &str {
    let mut sql = sql.trim();
    loop {
        let list = tokens(sql);
        if list.first().is_none_or(|t| t.text != "(") || closes(&list, 0) != Some(list.len() - 1) {
            return sql;
        }
        sql = sql[1..sql.len() - 1].trim();
    }
}

/// `x IN ('a', 'b')` with `varchar` is printed in one way after it was made, and in
/// another one after it was restored from a dump. This makes one of both.
fn plain_list(sql: &str) -> String {
    const VARCHAR: &str = "::character varying";
    let quoted =
        |t: &Token| t.kind == Kind::Text && (t.text.contains("::") || t.text.contains('['));
    if tokens(sql).iter().any(quoted) {
        return sql.to_string();
    }
    let mut out = sql.replace(&format!("{VARCHAR}::text"), "::text");
    let mut from = 0;
    while let Some(at) = out[from..].find("ARRAY[").map(|at| at + from) {
        from = at + 6;
        let list = tokens(&out[at..]);
        let Some(end) = closes(&list, 1) else {
            break;
        };
        let len: usize = list[..=end].iter().map(|t| t.text.len()).sum();
        let inner = &out[at..at + len];
        let after = &out[at + len..];
        let strings = inner.matches('\'').count() / 2;
        if strings > 0 && after.starts_with("::text[]") && inner.matches(VARCHAR).count() == strings
        {
            let changed = inner.replace(VARCHAR, "::text");
            out = format!("{}{changed}{}", &out[..at], &after["::text[]".len()..]);
        }
    }
    out
}

/// What a default is, without what PostgreSQL adds to it or writes in several ways.
/// `None` if it is nothing.
pub fn default(sql: &str, ty: &Type) -> Option<Value> {
    let sql = expression(sql);
    let lower = sql.to_lowercase();
    match lower.as_str() {
        "now()" | "current_timestamp" | "transaction_timestamp()" => return Some(Value::Now),
        // Version 9.6 knows these words only when it reads them.
        "'now'::text::timestamp with time zone" => return Some(Value::Now),
        "'now'::text::date" => return Some(Value::Sql("CURRENT_DATE".into())),
        "gen_random_uuid()" => return Some(Value::RandomUuid),
        _ => {}
    }
    // `now() AT TIME ZONE 'utc'` was a call of a function up to version 13.
    if let Some(inside) = sql
        .strip_prefix("timezone(")
        .and_then(|s| s.strip_suffix(')'))
        && let Some((zone, time)) = inside.split_once(", ")
        && zone.starts_with('\'')
        && matches!(time, "now()" | "CURRENT_TIMESTAMP")
    {
        return Some(Value::Sql(format!("{time} AT TIME ZONE {zone}")));
    }
    let list = solid(&sql);
    let (sign, rest) = match list.split_first() {
        Some((first, rest)) if first.text == "-" => ("-", rest),
        _ => ("", &list[..]),
    };
    let (first, casts) = rest.split_first()?;
    // What it is cast to, if nothing else follows.
    let at = sql.find("::");
    let cast = at.map(|at| &sql[at + 2..]);
    let only = casts.is_empty() || casts[0].text == "::" && !cast.is_some_and(|c| c.contains("::"));
    let own = type_name(ty);
    let known = |cast: &str| {
        cast == own
            || matches!(ty, Type::Named { .. }) && matches!(cast, "text" | "character varying")
    };
    let number = |cast: &str| {
        [
            "integer",
            "bigint",
            "smallint",
            "numeric",
            "real",
            "double precision",
        ]
        .contains(&cast)
    };
    let value = match first.kind {
        _ if !only => None,
        Kind::Word if lower == "null" || lower.starts_with("null::") => return None,
        Kind::Word if lower == "true" => Some(Value::Bool(true)),
        Kind::Word if lower == "false" => Some(Value::Bool(false)),
        Kind::Number if cast.is_none_or(|c| number(c) || c == own) => {
            Some(Value::Number(format!("{sign}{}", first.text)))
        }
        Kind::Text if sign.is_empty() => {
            let fits = |c: &str| known(c) || ty.is_number() && number(c);
            value_of(first.text)
                .filter(|_| cast.is_none_or(fits))
                .map(Value::Text)
        }
        _ => None,
    };
    let empty = ty.is_list() && sql == format!("ARRAY[]::{own}");
    let value = value.or_else(|| constant_list(&list, ty).map(Value::Text));
    match value {
        Some(value) => Some(settle(value, ty)),
        None if empty => Some(Value::EmptyList),
        None => Some(Value::Sql(sql)),
    }
}

/// `ARRAY['a'::text, 'b'::text]` as the text `{a,b}`, which it is too.
fn constant_list(list: &[Token], ty: &Type) -> Option<String> {
    let Type::List(of) = ty else {
        return None;
    };
    let [array, open, inner @ .., close] = list else {
        return None;
    };
    if array.text != "ARRAY" || open.text != "[" || close.text != "]" || inner.is_empty() {
        return None;
    }
    let item = |part: &[Token]| {
        let (value, cast) = part.split_first()?;
        let cast = match cast {
            [] => None,
            [colons, cast @ ..] if colons.text == "::" => {
                let words: Vec<&str> = cast.iter().map(|t| t.text).collect();
                Some(words.join(" ").replace(" . ", "."))
            }
            _ => return None,
        };
        let own = type_name(of);
        match value.kind {
            Kind::Number if cast.is_none() && of.is_number() => Some(value.text.to_string()),
            Kind::Text if cast.as_ref().is_none_or(|c| *c == own) => {
                let text = value_of(value.text)?;
                let odd = |c: char| c.is_whitespace() || "{},\"\\".contains(c);
                match text.is_empty() || text.contains(odd) || text.eq_ignore_ascii_case("null") {
                    true => Some(format!(
                        "\"{}\"",
                        text.replace('\\', "\\\\").replace('"', "\\\"")
                    )),
                    false => Some(text),
                }
            }
            _ => None,
        }
    };
    let items: Option<Vec<String>> = inner.split(|t| t.text == ",").map(item).collect();
    items.map(|items| format!("{{{}}}", items.join(",")))
}

/// One form for values that are the same for a column of this type.
fn settle(value: Value, ty: &Type) -> Value {
    match value {
        Value::Text(t) if t == "{}" && ty.is_list() => Value::EmptyList,
        Value::Text(t) if ty.is_number() && is_number(&t) => Value::Number(t),
        Value::Number(n) if !ty.is_number() => Value::Text(n),
        Value::Bool(b) if *ty != Type::Bool => Value::Text(b.to_string()),
        Value::Text(t) if *ty == Type::Bool && t == "true" => Value::Bool(true),
        Value::Text(t) if *ty == Type::Bool && t == "false" => Value::Bool(false),
        other => other,
    }
}

/// The same for a value that somebody has written.
pub fn settled(value: Value, ty: &Type) -> Option<Value> {
    match value {
        Value::Sql(sql) => default(&sql, ty),
        other => Some(settle(other, ty)),
    }
}

fn is_number(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    digits.starts_with(|c: char| c.is_ascii_digit()) && text.parse::<f64>().is_ok()
}

/// A query without the name of its only table before the columns, which PostgreSQL has
/// printed up to version 15.
pub fn unprefixed(query: &str) -> String {
    let list = tokens(query);
    let solid: Vec<usize> = (0..list.len())
        .filter(|i| list[*i].kind != Kind::Space)
        .collect();
    let at = |n: usize| solid.get(n).map(|i| &list[*i]);
    let froms: Vec<usize> = (0..solid.len())
        .filter(|n| at(*n).is_some_and(|t| t.is("from")))
        .collect();
    let [from] = froms[..] else {
        return query.into();
    };
    // The last part of the name, or what it is called here.
    let mut n = from + 1;
    while at(n + 1).is_some_and(|t| t.text == ".") {
        n += 2;
    }
    let Some(mut name) = at(n).and_then(|t| t.name()) else {
        return query.into();
    };
    let ends = |n: usize| {
        at(n).is_none_or(|t| {
            let words = [
                "where", "group", "order", "limit", "having", "offset", "window", ";",
            ];
            words.iter().any(|w| t.is(w))
        })
    };
    if !ends(n + 1) {
        match at(n + 1).and_then(|t| t.name()) {
            Some(alias) if ends(n + 2) => name = alias,
            _ => return query.into(),
        }
    }
    let mut out = String::new();
    let mut i = 0;
    while i < list.len() {
        let qualifies = list[i].name().is_some_and(|n| n == name)
            && list.get(i + 1).is_some_and(|t| t.text == ".")
            && (i == 0 || list[i - 1].text != ".");
        match qualifies {
            true => i += 2,
            false => {
                out += list[i].text;
                i += 1;
            }
        }
    }
    out
}

/// The type of PostgreSQL that is called so in its catalog, with what `format_type` has
/// in brackets.
pub fn catalog_type(name: &str, args: Option<&str>) -> Type {
    let number: Option<u32> = args.and_then(|a| a.parse().ok());
    // Microseconds are what they have without a number too.
    let precision = number.filter(|n| *n != 6);
    let time = |zone| Type::Time { precision, zone };
    let timestamp = |zone| Type::Timestamp { precision, zone };
    match name {
        "bool" => Type::Bool,
        "int2" => Type::SmallInt,
        "int4" => Type::Int,
        "int8" => Type::BigInt,
        "float4" => Type::Real,
        "float8" => Type::Double,
        "numeric" => Type::Decimal(args.and_then(|a| {
            let (precision, scale) = a.split_once(',').unwrap_or((a, "0"));
            Some((precision.trim().parse().ok()?, scale.trim().parse().ok()?))
        })),
        "text" => Type::Text,
        "varchar" => Type::VarChar(number),
        "bpchar" => Type::Char(number),
        "bytea" => Type::Bytes,
        "uuid" => Type::Uuid,
        "json" => Type::Json,
        "jsonb" => Type::Jsonb,
        "date" => Type::Date,
        "time" => time(false),
        "timetz" => time(true),
        "timestamp" => timestamp(false),
        "timestamptz" => timestamp(true),
        _ => Type::Native {
            name: name.into(),
            args: args.map(str::to_string),
        },
    }
}

/// A type as `format_type` writes it, without what is in brackets.
pub fn type_name(ty: &Type) -> String {
    match ty {
        Type::Bool => "boolean".into(),
        Type::SmallInt => "smallint".into(),
        Type::Int => "integer".into(),
        Type::BigInt => "bigint".into(),
        Type::Real => "real".into(),
        Type::Double => "double precision".into(),
        Type::Decimal(_) => "numeric".into(),
        Type::Text => "text".into(),
        Type::VarChar(_) => "character varying".into(),
        Type::Char(_) => "bpchar".into(),
        Type::Bytes => "bytea".into(),
        Type::Uuid => "uuid".into(),
        Type::Json => "json".into(),
        Type::Jsonb => "jsonb".into(),
        Type::Date => "date".into(),
        Type::Time { zone, .. } => format!("time {} time zone", with(*zone)),
        Type::Timestamp { zone, .. } => format!("timestamp {} time zone", with(*zone)),
        Type::Native { name, .. } if name == "char" => "\"char\"".into(),
        Type::Native { name, .. } if name == "varbit" => "bit varying".into(),
        Type::Native { name, .. } => quote_type(name),
        Type::Named { name, .. } if name.is_public() => quote(&name.name),
        Type::Named { name, .. } => format!("{}.{}", quote(&name.schema), quote(&name.name)),
        Type::List(of) => format!("{}[]", type_name(of)),
    }
}

/// Names of types may be words that are reserved elsewhere, such as `interval`.
fn quote_type(name: &str) -> String {
    match name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    {
        true => name.into(),
        false => quote(name),
    }
}

fn with(zone: bool) -> &'static str {
    if zone { "with" } else { "without" }
}

#[cfg(test)]
mod tests {
    use super::super::model::Name;
    use super::*;

    #[test]
    fn finds_tokens() {
        let sql = "a.\"B\"\"c\" = E'it\\'s' || $x$ ' $x$ -- end\n AND 1.5e3>='x''y'::text";
        let list = tokens(sql);
        assert_eq!(list.iter().map(|t| t.text).collect::<String>(), sql);
        let solid: Vec<_> = solid(sql).iter().map(|t| t.text).collect();
        assert_eq!(
            solid,
            [
                "a",
                ".",
                "\"B\"\"c\"",
                "=",
                "E'it\\'s'",
                "||",
                "$x$ ' $x$",
                "AND",
                "1.5e3",
                ">=",
                "'x''y'",
                "::",
                "text"
            ]
        );
        assert_eq!(names(sql), ["a", "B\"c", "and", "text"]);
        for broken in ["'x", "\"", "$$ x", "/* x", "E'\\", "$", "ä'", "("] {
            assert_eq!(
                tokens(broken).iter().map(|t| t.text).collect::<String>(),
                broken
            );
        }
    }

    #[test]
    fn quotes() {
        for (name, quoted) in [
            ("users", "users"),
            ("user", "\"user\""),
            ("createdAt", "\"createdAt\""),
            ("a\"b", "\"a\"\"b\""),
            ("1st", "\"1st\""),
            ("größe", "\"größe\""),
            ("", "\"\""),
        ] {
            assert_eq!(quote(name), quoted);
        }
        assert!(!RESERVED.contains("  "));
        for text in ["", "it's", "a\\b", "two\nlines\t'"] {
            assert_eq!(value_of(&literal(text)).as_deref(), Some(text));
        }
        assert_eq!(value_of("E'\\x41'"), None);
    }

    #[test]
    fn one_form() {
        for (sql, expected) in [
            ("((a > 0))", "a > 0"),
            ("a = B'101'::\"bit\"", "a = '101'::\"bit\""),
            ("a = B'101'", "a = B'101'"),
            (
                "a = 'x::character varying::text'::text",
                "a = 'x::character varying::text'::text",
            ),
            ("(a) + (b)", "(a) + (b)"),
            (
                "\nCASE\n    WHEN a THEN 1\n    ELSE 2\nEND",
                "CASE WHEN a THEN 1 ELSE 2 END",
            ),
            ("a = 'x\ny'", "a = E'x\\ny'"),
            (
                "s::text = ANY (ARRAY['a'::character varying, 'b'::character varying]::text[])",
                "s::text = ANY (ARRAY['a'::text, 'b'::text])",
            ),
            (
                "s::text = ANY (ARRAY['a'::character varying::text, 'b'::character varying::text])",
                "s::text = ANY (ARRAY['a'::text, 'b'::text])",
            ),
        ] {
            assert_eq!(expression(sql), expected);
            assert_eq!(expression(expected), expected);
        }
        assert_eq!(function_of("lower(email)"), Some("lower"));
        assert_eq!(function_of("app.f(a, (b))"), Some("f"));
        assert_eq!(function_of("lower(a) || lower(b)"), None);
        assert_eq!(function_of("a + 1"), None);
    }

    #[test]
    fn defaults() {
        let text = |t: &str| Some(Value::Text(t.into()));
        let number = |t: &str| Some(Value::Number(t.into()));
        let sql = |t: &str| Some(Value::Sql(t.into()));
        let plan = Type::named(Name::new("app", "plan"));
        let strings = Type::List(Box::new(Type::Text));
        for (given, ty, expected) in [
            ("'free'::app.plan", plan.clone(), text("free")),
            ("'it''s'::text", Type::Text, text("it's")),
            ("'x'::character varying", Type::VarChar(Some(9)), text("x")),
            ("NULL::character varying", Type::VarChar(None), None),
            ("'-1'::integer", Type::Int, number("-1")),
            ("'-1'::integer", Type::Decimal(None), number("-1")),
            ("-1", Type::Int, number("-1")),
            ("0.50", Type::Decimal(Some((4, 2))), number("0.50")),
            ("0::numeric", Type::Decimal(None), number("0")),
            ("'5'::text", Type::Text, text("5")),
            ("'NaN'::double precision", Type::Double, text("NaN")),
            ("true", Type::Bool, Some(Value::Bool(true))),
            ("'{}'::text[]", strings.clone(), Some(Value::EmptyList)),
            ("ARRAY[]::text[]", strings.clone(), Some(Value::EmptyList)),
            ("'{a,b}'::text[]", strings.clone(), text("{a,b}")),
            (
                "ARRAY['a'::text, 'b c'::text]",
                strings.clone(),
                text("{a,\"b c\"}"),
            ),
            (
                "ARRAY[lower('A'::text)]",
                strings,
                sql("ARRAY[lower('A'::text)]"),
            ),
            ("'{}'::jsonb", Type::Jsonb, text("{}")),
            ("CURRENT_TIMESTAMP", Type::TIMESTAMPTZ, Some(Value::Now)),
            (
                "('now'::text)::date",
                Type::Date,
                sql("('now'::text)::date"),
            ),
            ("'now'::text::date", Type::Date, sql("CURRENT_DATE")),
            (
                "timezone('utc'::text, now())",
                Type::Date,
                sql("now() AT TIME ZONE 'utc'::text"),
            ),
            (
                "(now() AT TIME ZONE 'utc'::text)",
                Type::Date,
                sql("now() AT TIME ZONE 'utc'::text"),
            ),
            ("1 + 2", Type::Int, sql("1 + 2")),
            ("lower('X'::text)", Type::Text, sql("lower('X'::text)")),
            (
                "'a'::text || 'b'::text",
                Type::Text,
                sql("'a'::text || 'b'::text"),
            ),
            ("'1 day'::interval", Type::Text, sql("'1 day'::interval")),
        ] {
            assert_eq!(default(given, &ty), expected, "{given}");
            // It is the same after another turn.
            if let Some(value) = expected {
                let again = default(&super::super::sql::value_sql(&value), &ty);
                assert_eq!(again, Some(value), "{given}");
            }
        }
    }

    #[test]
    fn views_without_prefix() {
        let old = "SELECT items.id,\n    items.name\n   FROM app.items\n  WHERE items.id > 1";
        let new = "SELECT id,\n    name\n   FROM app.items\n  WHERE id > 1";
        assert_eq!(unprefixed(old), new);
        assert_eq!(
            unprefixed("SELECT i.id FROM items i"),
            "SELECT id FROM items i"
        );
        for kept in [
            "SELECT a.x, b.y FROM a JOIN b ON true",
            "SELECT a.x FROM a, b",
            "SELECT 1",
            "SELECT x.a FROM ( SELECT 1 AS a) x",
        ] {
            assert_eq!(unprefixed(kept), kept);
        }
    }
}
