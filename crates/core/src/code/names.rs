//! Names in the style of a language, made of those in a database.

use std::collections::HashSet;

/// `userID`, `user_id` and `user id` are all `user` and `id`.
fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    let mut open = false;
    let chars: Vec<char> = name.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            open = false;
            continue;
        }
        let before = i.checked_sub(1).map(|i| chars[i]);
        let next = chars.get(i + 1);
        let begins = c.is_uppercase()
            && (before.is_some_and(|b| b.is_lowercase() || b.is_numeric())
                || before.is_some_and(char::is_uppercase)
                    && next.is_some_and(|n| n.is_lowercase()));
        if !open || begins {
            words.push(String::new());
            open = true;
        }
        if let Some(word) = words.last_mut() {
            word.extend(c.to_lowercase());
        }
    }
    words
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    let first = chars.next().map(|c| c.to_uppercase().to_string());
    first.unwrap_or_default() + chars.as_str()
}

/// No language has names that begin with a digit, or are empty.
fn valid(name: String, before: &str) -> String {
    match name.starts_with(|c: char| !c.is_numeric()) {
        true => name,
        false => format!("{before}{name}"),
    }
}

/// `UserName`
pub fn pascal(name: &str) -> String {
    let all: String = words(name).iter().map(|w| capital(w)).collect();
    valid(all, "N")
}

/// `userName`
pub fn camel(name: &str) -> String {
    let all = words(name);
    let rest: String = all.iter().skip(1).map(|w| capital(w)).collect();
    valid(all.first().cloned().unwrap_or_default() + &rest, "n")
}

/// `user_name`
pub fn snake(name: &str) -> String {
    valid(words(name).join("_"), "n_")
}

/// `UserID`: in Go, some words are written in capitals as a whole.
pub fn go(name: &str) -> String {
    const CAPITALS: &str = " acl api ascii cpu css dns eof guid html http https id ip json \
         ram rpc sla smtp sql ssh tcp tls ttl udp ui uid uri url utf8 uuid vm xml xsrf xss ";
    let word = |w: &String| match CAPITALS.contains(&format!(" {w} ")) {
        true => w.to_uppercase(),
        false => capital(w),
    };
    valid(words(name).iter().map(word).collect(), "N")
}

/// One of what a table has many of. Its last word is what counts: `order_items` is
/// `order_item`. Only the common rules of English; a wrong guess is only a less pretty
/// name.
pub fn singular(name: &str) -> String {
    const IRREGULAR: &[(&str, &str)] = &[
        ("people", "person"),
        ("children", "child"),
        ("men", "man"),
        ("women", "woman"),
        ("movies", "movie"),
        ("cookies", "cookie"),
        ("caches", "cache"),
        ("heroes", "hero"),
        ("indices", "index"),
        ("quizzes", "quiz"),
        ("news", "news"),
        ("series", "series"),
        ("species", "species"),
    ];
    let lower = name.to_lowercase();
    if lower.len() != name.len() {
        return name.into();
    }
    for (many, one) in IRREGULAR {
        if let Some(before) = lower.strip_suffix(many)
            && !before.ends_with(char::is_alphabetic)
        {
            let first = &name[before.len()..before.len() + 1];
            let rest = &one[1..];
            let begin = if one.as_bytes()[0] == many.as_bytes()[0] {
                first
            } else {
                &one[..1]
            };
            return format!("{}{begin}{rest}", &name[..before.len()]);
        }
    }
    let without = |letters: usize| name[..name.len() - letters].to_string();
    let ends = |all: &[&str]| all.iter().any(|end| lower.ends_with(end));
    match () {
        () if lower.len() < 4 || !name.is_ascii() || ends(&["ss", "us", "is"]) => name.into(),
        () if ends(&["ies"]) => without(3) + "y",
        () if ends(&["sses", "shes", "ches", "xes", "tuses", "ruses", "buses"]) => without(2),
        () if ends(&["s"]) => without(1),
        () => name.into(),
    }
}

/// More than one of something, for names that drain makes up.
pub fn plural(name: &str) -> String {
    if name.ends_with('s') && singular(name) != name {
        return name.into();
    }
    let consonant = |c: char| c.is_ascii_alphabetic() && !"aeiou".contains(c);
    match name.strip_suffix('y') {
        Some(before) if before.ends_with(consonant) => format!("{before}ies"),
        _ if ["s", "x", "ch", "sh"].iter().any(|end| name.ends_with(end)) => format!("{name}es"),
        _ => format!("{name}s"),
    }
}

/// Names that are taken, and a way out if one is.
#[derive(Clone, Default)]
pub struct Taken(HashSet<String>);

impl Taken {
    /// `words` has spaces between them.
    pub fn new(words: &str) -> Self {
        Self(words.split_whitespace().map(str::to_string).collect())
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    /// The first of `names` that is free, or the last one with a number.
    pub fn take<const N: usize>(&mut self, names: [String; N]) -> String {
        let free = names.iter().find(|n| !self.has(n)).cloned();
        let last = names.last().cloned().unwrap_or_default();
        let name = free.unwrap_or_else(|| {
            let mut numbers = (2..).map(|n| format!("{last}{n}"));
            numbers.find(|n| !self.has(n)).unwrap_or(last)
        });
        self.0.insert(name.clone());
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles() {
        for (name, as_pascal, as_camel, as_snake, as_go) in [
            ("user_id", "UserId", "userId", "user_id", "UserID"),
            (
                "displayName",
                "DisplayName",
                "displayName",
                "display_name",
                "DisplayName",
            ),
            (
                "HTTPServer url",
                "HttpServerUrl",
                "httpServerUrl",
                "http_server_url",
                "HTTPServerURL",
            ),
            ("My Table", "MyTable", "myTable", "my_table", "MyTable"),
            ("2fa", "N2fa", "n2fa", "n_2fa", "N2fa"),
            ("größe", "Größe", "größe", "größe", "Größe"),
            ("address2", "Address2", "address2", "address2", "Address2"),
            ("-", "N", "n", "n_", "N"),
        ] {
            assert_eq!(pascal(name), as_pascal);
            assert_eq!(camel(name), as_camel);
            assert_eq!(snake(name), as_snake);
            assert_eq!(go(name), as_go);
        }
    }

    #[test]
    fn one_and_many() {
        for (many, one) in [
            ("users", "user"),
            ("order_items", "order_item"),
            ("categories", "category"),
            ("addresses", "address"),
            ("statuses", "status"),
            ("boxes", "box"),
            ("branches", "branch"),
            ("houses", "house"),
            ("people", "person"),
            ("team_people", "team_person"),
            ("Children", "Child"),
        ] {
            assert_eq!(singular(many), one);
        }
        for same in [
            "status", "analysis", "data", "bus", "news", "class", "staff", "straße",
        ] {
            assert_eq!(singular(same), same);
        }
        for (one, many) in [
            ("item", "items"),
            ("entry", "entries"),
            ("box", "boxes"),
            ("users", "users"),
        ] {
            assert_eq!(plural(one), many);
        }
    }

    #[test]
    fn finds_free_ones() {
        let mut taken = Taken::new("text int");
        let mut take = |a: &str, b: &str| taken.take([a.to_string(), b.to_string()]);
        assert_eq!(take("user", "appUser"), "user");
        assert_eq!(take("user", "appUser"), "appUser");
        assert_eq!(take("user", "appUser"), "appUser2");
        assert_eq!(take("text", "textTable"), "textTable");
    }
}
