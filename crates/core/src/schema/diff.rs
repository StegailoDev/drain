//! What is different between two schemas.

use super::drn::{self, Item};
use super::fingerprint as form;
use super::model::*;
use serde_json::Value as Json;

/// One thing that is not the same in two schemas.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Change {
    /// `table`, `column`, `index` and so on.
    pub kind: String,
    /// The table it belongs to, if it is not the table itself.
    pub table: Option<String>,
    pub name: String,
    /// How it is written in the first schema. `None` if it is not there.
    pub before: Option<String>,
    /// The same in the second one.
    pub after: Option<String>,
}

impl Change {
    /// `added`, `removed` or `changed`.
    pub fn what(&self) -> &'static str {
        match (&self.before, &self.after) {
            (None, _) => "added",
            (_, None) => "removed",
            _ => "changed",
        }
    }
}

/// Compares lists of one kind.
struct Compare<'a> {
    from: &'a Schema,
    to: &'a Schema,
    changes: Vec<Change>,
}

impl<'a> Compare<'a> {
    fn lists<T>(
        &mut self,
        kind: &str,
        table: Option<&Name>,
        (from, to): (&'a [T], &'a [T]),
        name: impl Fn(&T) -> String,
        form: impl Fn(&T) -> Json,
        item: [&dyn Fn(&'a T) -> Item<'a>; 2],
    ) {
        let mut add = |name: String, before: Option<String>, after: Option<String>| {
            self.changes.push(Change {
                kind: kind.into(),
                table: table.map(Name::to_string),
                name,
                before,
                after,
            });
        };
        for old in from {
            let found = to.iter().find(|new| name(new) == name(old));
            if found.is_none_or(|new| form(new) != form(old)) {
                let before = drn::snippet(self.from, &item[0](old));
                let after = found.map(|new| drn::snippet(self.to, &item[1](new)));
                add(name(old), Some(before), after);
            }
        }
        for new in to {
            if !from.iter().any(|old| name(old) == name(new)) {
                add(name(new), None, Some(drn::snippet(self.to, &item[1](new))));
            }
        }
    }

    fn table(&mut self, a: &'a Table, b: &'a Table) {
        let table = Some(&a.name);
        let (own, other) = (form::table_itself(a), form::table_itself(b));
        if own != other {
            self.changes.push(Change {
                kind: "table".into(),
                table: None,
                name: a.name.to_string(),
                before: Some(drn::snippet(self.from, &Item::Table(a))),
                after: Some(drn::snippet(self.to, &Item::Table(b))),
            });
        }
        macro_rules! parts {
            ($kind:literal, $list:ident, $form:ident, $item:ident) => {
                self.lists(
                    $kind,
                    table,
                    (&a.$list[..], &b.$list[..]),
                    |x| x.name.clone(),
                    form::$form,
                    [&|x| Item::$item(a, x), &|x| Item::$item(b, x)],
                )
            };
        }
        parts!("column", columns, column, Column);
        self.lists(
            "key",
            table,
            (a.primary_key.as_slice(), b.primary_key.as_slice()),
            |k| k.name.clone(),
            form::key,
            [&|k| Item::PrimaryKey(a, k), &|k| Item::PrimaryKey(b, k)],
        );
        parts!("unique", uniques, key, Unique);
        parts!("check", checks, check, Check);
        parts!("foreign_key", foreign_keys, foreign_key, ForeignKey);
        parts!("index", indexes, index, Index);
        self.lists(
            "constraint",
            table,
            (&a.constraints[..], &b.constraints[..]),
            |c| c.name.clone(),
            form::constraint,
            [&Item::Constraint, &Item::Constraint],
        );
    }
}

impl Schema {
    /// What has to change to make `other` of this schema. It is empty exactly if both
    /// have the same [fingerprint](Schema::fingerprint).
    pub fn changes(&self, other: &Schema) -> Vec<Change> {
        let mut c = Compare {
            from: self,
            to: other,
            changes: Vec::new(),
        };
        macro_rules! things {
            ($kind:literal, $list:ident, $name:expr, $form:ident, $item:ident) => {
                c.lists(
                    $kind,
                    None,
                    (&self.$list[..], &other.$list[..]),
                    $name,
                    form::$form,
                    [&Item::$item, &Item::$item],
                )
            };
        }
        things!(
            "extension",
            extensions,
            |x| x.name.clone(),
            extension,
            Extension
        );
        things!("schema", schemas, |x| x.name.clone(), namespace, Namespace);
        things!("enum", enums, |x| x.name.to_string(), words, Enum);
        things!("domain", domains, |x| x.name.to_string(), domain, Domain);
        things!(
            "sequence",
            sequences,
            |x| x.name.to_string(),
            sequence,
            Sequence
        );
        // Those that are in both are compared piece by piece below.
        c.lists(
            "table",
            None,
            (&self.tables[..], &other.tables[..]),
            |t| t.name.to_string(),
            |_| Json::Null,
            [&Item::WholeTable, &Item::WholeTable],
        );
        for a in &self.tables {
            if let Some(b) = other.table(&a.name) {
                c.table(a, b);
            }
        }
        things!("view", views, |x| x.name.to_string(), view, View);
        things!(
            "function",
            functions,
            |x| format!("{}({})", x.name, x.arguments),
            function,
            Function
        );
        things!(
            "trigger",
            triggers,
            |x| format!("{} on {}", x.name, x.on),
            trigger,
            Trigger
        );
        things!(
            "other",
            other,
            |x| format!("{} {}", x.kind, x.name),
            other,
            Other
        );
        c.changes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changes(a: &str, b: &str) -> Vec<(String, String, &'static str)> {
        let (a, b) = (Schema::parse(a).unwrap(), Schema::parse(b).unwrap());
        let changes = a.changes(&b);
        assert_eq!(changes.is_empty(), a.fingerprint() == b.fingerprint());
        assert_eq!(b.changes(&a).len(), changes.len());
        let row = |c: &Change| (c.kind.clone(), c.name.clone(), c.what());
        changes.iter().map(row).collect()
    }

    #[test]
    fn finds_changes() {
        let a = "users\n  id: int key\n  name: str unique\n  mood: a | b\nold\n  x: int\n";
        let b =
            "users\n  mood: a | b | c\n  id: bigint key\n  name: str\n  age: int?\nnew\n  x: int\n";
        let found = changes(a, b);
        let expected = [
            ("enum", "users_mood", "changed"),
            ("table", "old", "removed"),
            ("table", "new", "added"),
            ("column", "id", "changed"),
            ("column", "age", "added"),
            ("unique", "users_name_key", "removed"),
        ];
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for ((kind, name, what), expected) in found.iter().zip(expected) {
            assert_eq!((kind.as_str(), name.as_str(), *what), expected);
        }
        // Another order of the columns is no difference.
        assert!(changes("t\n  a: int\n  b: int", "t\n  b: int\n  a: int").is_empty());
        assert!(!changes("t\n  a: int\n  key: a", "t\n  a: int\n  key k: a").is_empty());
    }

    #[test]
    fn shows_both_sides() {
        let a = Schema::parse("t\n  a: str? unique").unwrap();
        let b = Schema::parse("t\n  a: str unique\n    note: x").unwrap();
        let changes = a.changes(&b);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].table.as_deref(), Some("t"));
        assert_eq!(changes[0].before.as_deref(), Some("a: str?"));
        assert_eq!(changes[0].after.as_deref(), Some("a: str\n  note: x"));
    }
}
