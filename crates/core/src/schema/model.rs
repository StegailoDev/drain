//! What a database looks like, apart from its rows. Nothing here knows how a schema is
//! written down.

use super::text;
use std::fmt;

/// The schema of a database.
///
/// Lists of things with names are sorted by them, so that two equal schemas are equal
/// whatever the order is in which they were made. [`Schema::sort`] does that. Columns
/// stay in the order of the table, which [`Schema::fingerprint`] does not look at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Schema {
    /// All but `public`, which is only here if it has a comment of its own.
    pub schemas: Vec<Namespace>,
    pub extensions: Vec<Extension>,
    pub enums: Vec<Enum>,
    pub domains: Vec<Domain>,
    /// Those that belong to an [`Auto`] column are described there.
    pub sequences: Vec<Sequence>,
    pub tables: Vec<Table>,
    pub views: Vec<View>,
    pub functions: Vec<Function>,
    pub triggers: Vec<Trigger>,
    /// What the model has no word for, as SQL.
    pub other: Vec<Other>,
}

/// A name, and the schema of PostgreSQL it is in.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name {
    pub schema: String,
    pub name: String,
}

impl Name {
    pub fn new(schema: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: schema.into(),
            name: name.into(),
        }
    }

    pub fn public(name: impl Into<String>) -> Self {
        Self::new("public", name)
    }

    pub fn is_public(&self) -> bool {
        self.schema == "public"
    }

    /// Things in `public` come first.
    fn rank(&self) -> (bool, &str, &str) {
        (!self.is_public(), &self.schema, &self.name)
    }
}

/// `items`, or `app.items` outside of `public`.
impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.is_public() {
            write!(f, "{}.", self.schema)?;
        }
        f.write_str(&self.name)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Namespace {
    pub name: String,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extension {
    pub name: String,
    /// Where its things are.
    pub schema: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Enum {
    pub name: Name,
    pub values: Vec<String>,
    pub comment: Option<String>,
}

/// A type with rules of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Domain {
    pub name: Name,
    pub ty: Type,
    pub nullable: bool,
    pub default: Option<Value>,
    pub collation: Option<Name>,
    pub checks: Vec<Check>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    pub name: Name,
    pub ty: Type,
    pub options: SequenceOptions,
    /// A table and its column: the sequence goes when they do.
    pub owned_by: Option<(Name, String)>,
    pub comment: Option<String>,
}

/// `None` is what PostgreSQL takes by itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SequenceOptions {
    pub start: Option<i64>,
    pub step: Option<i64>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub cache: Option<i64>,
    pub cycle: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Type {
    Bool,
    SmallInt,
    Int,
    BigInt,
    /// 4 bytes.
    Real,
    /// 8 bytes.
    Double,
    /// Digits in all, and behind the point.
    Decimal(Option<(u32, i32)>),
    Text,
    VarChar(Option<u32>),
    Char(Option<u32>),
    Bytes,
    Uuid,
    Json,
    Jsonb,
    Date,
    Time {
        precision: Option<u32>,
        zone: bool,
    },
    Timestamp {
        precision: Option<u32>,
        zone: bool,
    },
    /// Another type of PostgreSQL itself, such as `tsvector`, with what is in
    /// brackets behind it.
    Native {
        name: String,
        args: Option<String>,
    },
    /// An enum, a domain, or a type of an extension.
    Named {
        name: Name,
        args: Option<String>,
    },
    List(Box<Type>),
}

impl Type {
    pub const TIMESTAMPTZ: Self = Self::Timestamp {
        precision: None,
        zone: true,
    };

    pub fn named(name: Name) -> Self {
        Self::Named { name, args: None }
    }

    /// What a list has in it; the type itself if it is none.
    pub fn element(&self) -> &Self {
        match self {
            Self::List(of) => of.element(),
            other => other,
        }
    }

    pub fn is_list(&self) -> bool {
        matches!(self, Self::List(_))
    }

    pub fn is_integer(&self) -> bool {
        matches!(self, Self::SmallInt | Self::Int | Self::BigInt)
    }

    pub(crate) fn is_number(&self) -> bool {
        self.is_integer() || matches!(self, Self::Real | Self::Double | Self::Decimal(_))
    }
}

/// A default. Expressions are written as PostgreSQL prints them.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Value {
    Bool(bool),
    Number(String),
    /// A literal of the column's type, such as a word of an enum.
    Text(String),
    EmptyList,
    /// The time at the beginning of the transaction.
    Now,
    /// `gen_random_uuid()`
    RandomUuid,
    Sql(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: Name,
    pub columns: Vec<Column>,
    pub primary_key: Option<Key>,
    pub uniques: Vec<Key>,
    pub checks: Vec<Check>,
    pub foreign_keys: Vec<ForeignKey>,
    pub indexes: Vec<Index>,
    /// Constraints that the model has no word for, such as `EXCLUDE`.
    pub constraints: Vec<Constraint>,
    pub unlogged: bool,
    /// Storage parameters: `fillfactor=70`.
    pub options: Vec<String>,
    /// `RANGE (created)`
    pub partition_by: Option<String>,
    /// The table this is a part of, and which rows it has. Then it has no columns
    /// here, as they are those of the whole.
    pub partition_of: Option<(Name, String)>,
    pub inherits: Vec<Name>,
    pub comment: Option<String>,
}

impl Table {
    /// Whether one of its rules for rows, other than the primary key, has this name.
    pub fn has_rule(&self, name: &str) -> bool {
        self.uniques.iter().any(|k| k.name == name)
            || self.checks.iter().any(|c| c.name == name)
            || self.indexes.iter().any(|i| i.name == name)
    }

    pub fn new(name: Name) -> Self {
        Self {
            name,
            columns: Vec::new(),
            primary_key: None,
            uniques: Vec::new(),
            checks: Vec::new(),
            foreign_keys: Vec::new(),
            indexes: Vec::new(),
            constraints: Vec::new(),
            unlogged: false,
            options: Vec::new(),
            partition_by: None,
            partition_of: None,
            inherits: Vec::new(),
            comment: None,
        }
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// Whether this column alone is the primary key.
    pub fn is_key(&self, column: &str) -> bool {
        let key = self.primary_key.as_ref();
        key.is_some_and(|k| k.columns.len() == 1 && k.columns[0] == column)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: Type,
    pub nullable: bool,
    pub default: Option<Value>,
    /// The database counts.
    pub auto: Option<Auto>,
    pub computed: Option<Computed>,
    /// If it is not that of the type.
    pub collation: Option<Name>,
    pub comment: Option<String>,
}

impl Column {
    pub fn new(name: impl Into<String>, ty: Type) -> Self {
        Self {
            name: name.into(),
            ty,
            nullable: false,
            default: None,
            auto: None,
            computed: None,
            collation: None,
            comment: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Auto {
    pub kind: AutoKind,
    pub sequence: Name,
    pub options: SequenceOptions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoKind {
    /// `GENERATED BY DEFAULT AS IDENTITY`
    ByDefault,
    /// `GENERATED ALWAYS AS IDENTITY`
    Always,
    /// A default from a sequence that belongs to the column.
    Serial,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Computed {
    pub expression: String,
    /// Otherwise it is computed when it is read.
    pub stored: bool,
}

/// A primary key, or a unique constraint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    pub name: String,
    pub columns: Vec<String>,
    pub include: Vec<String>,
    /// Two rows without a value count as the same.
    pub nulls_equal: bool,
    pub timing: Timing,
    pub comment: Option<String>,
}

impl Key {
    pub fn new(name: impl Into<String>, columns: Vec<String>) -> Self {
        Self {
            name: name.into(),
            columns,
            include: Vec::new(),
            nulls_equal: false,
            timing: Timing::Immediate,
            comment: None,
        }
    }
}

/// When a constraint is checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Timing {
    #[default]
    Immediate,
    /// At once, but a transaction may put it off.
    Deferrable,
    /// At the end of the transaction.
    Deferred,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub expression: String,
    pub no_inherit: bool,
    /// Rows from before the constraint may break it.
    pub not_valid: bool,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub table: Name,
    pub target: Vec<String>,
    pub on_delete: Action,
    pub on_update: Action,
    /// Only these columns are changed by `on_delete`, if there are any.
    pub on_delete_columns: Vec<String>,
    pub match_full: bool,
    pub timing: Timing,
    pub not_valid: bool,
    pub comment: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Action {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl Action {
    pub(crate) const ALL: [(Self, &str); 5] = [
        (Self::NoAction, "no action"),
        (Self::Restrict, "restrict"),
        (Self::Cascade, "cascade"),
        (Self::SetNull, "set null"),
        (Self::SetDefault, "set default"),
    ];

    /// In the words of SQL, in small letters.
    pub fn as_str(self) -> &'static str {
        let found = Self::ALL.iter().find(|(action, _)| *action == self);
        found.map_or("no action", |(_, name)| name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Index {
    pub name: String,
    pub unique: bool,
    pub nulls_equal: bool,
    /// `btree`, `gin`, …
    pub method: String,
    pub parts: Vec<IndexPart>,
    pub include: Vec<String>,
    pub options: Vec<String>,
    /// Only rows for which this is true are in it.
    pub predicate: Option<String>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexPart {
    pub of: IndexOf,
    pub collation: Option<Name>,
    /// If it is not the usual one of the type, as SQL.
    pub class: Option<String>,
    pub descending: bool,
    /// `None` is the usual place: last, or first if it is descending.
    pub nulls_first: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexOf {
    Column(String),
    Expression(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Constraint {
    pub name: String,
    pub definition: String,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub name: Name,
    pub materialized: bool,
    /// The query.
    pub definition: String,
    /// `security_invoker=true`
    pub options: Vec<String>,
    /// Only materialized ones have any.
    pub indexes: Vec<Index>,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Function {
    pub name: Name,
    /// Their types; functions may differ in nothing else.
    pub arguments: String,
    pub procedure: bool,
    /// The whole `CREATE OR REPLACE …`.
    pub definition: String,
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trigger {
    pub name: String,
    /// A table or a view.
    pub on: Name,
    pub definition: String,
    pub fires: Fires,
    pub comment: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fires {
    #[default]
    Usually,
    Never,
    OnReplicas,
    Always,
}

/// Something that the model has no word for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Other {
    /// One word, such as `policy`.
    pub kind: String,
    pub name: String,
    /// Statements that make it.
    pub definition: String,
}

/// The longest name that PostgreSQL has room for, in bytes.
const LONGEST: usize = 63;

/// The name that PostgreSQL gives to something without one: `users_email_key`.
pub(crate) fn default_name(table: &str, columns: &[impl AsRef<str>], suffix: &str) -> String {
    let middle = columns.iter().map(AsRef::as_ref).collect::<Vec<_>>();
    let middle = middle.join("_");
    let (mut a, mut b) = (table.len(), middle.len());
    let more = suffix.len() + 1 + usize::from(b > 0);
    while a + b + more > LONGEST {
        match a > b {
            true => a -= 1,
            false => b -= 1,
        }
    }
    let cut = |s: &str, mut n: usize| {
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        s[..n].to_string()
    };
    let (a, b) = (cut(table, a), cut(&middle, b));
    match b.is_empty() {
        true => format!("{a}_{suffix}"),
        false => format!("{a}_{b}_{suffix}"),
    }
}

impl Auto {
    /// One with a sequence that is called and counts as PostgreSQL has it by itself.
    pub(crate) fn usual(kind: AutoKind, table: &Name, column: &str) -> Self {
        Self {
            kind,
            sequence: Name::new(
                table.schema.clone(),
                default_name(&table.name, &[column], "seq"),
            ),
            options: SequenceOptions::default(),
        }
    }
}

impl ForeignKey {
    pub(crate) fn usual_name(&self, table: &str) -> String {
        default_name(table, &self.columns, "fkey")
    }
}

impl Index {
    /// PostgreSQL calls expressions after their function, and then counts.
    pub(crate) fn usual_name(&self, table: &str) -> String {
        let mut names: Vec<String> = Vec::new();
        let included = self.include.iter().cloned();
        let parts = self.parts.iter().map(|p| match &p.of {
            IndexOf::Column(name) => name.clone(),
            IndexOf::Expression(sql) => text::function_of(sql).unwrap_or("expr").to_string(),
        });
        for name in parts.chain(included) {
            let mut numbered = name.clone();
            let mut n = 0;
            while names.contains(&numbered) {
                n += 1;
                numbered = format!("{name}{n}");
            }
            names.push(numbered);
        }
        default_name(table, &names, "idx")
    }
}

impl Check {
    pub(crate) fn usual_name(&self, table: &str, columns: &[Column]) -> String {
        // It has the name of the column if there is just one in it.
        let words = text::names(&self.expression);
        let mut used = columns.iter().filter(|c| words.contains(&c.name));
        match (used.next(), used.next()) {
            (Some(column), None) => default_name(table, &[&column.name], "check"),
            _ => default_name(table, &[] as &[&str], "check"),
        }
    }
}

impl Schema {
    pub fn table(&self, name: &Name) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == *name)
    }

    pub fn find_enum(&self, name: &Name) -> Option<&Enum> {
        self.enums.iter().find(|e| e.name == *name)
    }

    pub fn find_domain(&self, name: &Name) -> Option<&Domain> {
        self.domains.iter().find(|d| d.name == *name)
    }

    /// Brings everything into its order: by name, and `public` first.
    pub fn sort(&mut self) {
        fn by_name<T>(list: &mut [T], name: impl Fn(&T) -> &Name) {
            list.sort_by(|a, b| name(a).rank().cmp(&name(b).rank()));
        }
        self.schemas.sort_by(|a, b| a.name.cmp(&b.name));
        self.extensions.sort_by(|a, b| a.name.cmp(&b.name));
        by_name(&mut self.enums, |e| &e.name);
        by_name(&mut self.domains, |d| &d.name);
        by_name(&mut self.sequences, |s| &s.name);
        by_name(&mut self.tables, |t| &t.name);
        by_name(&mut self.views, |v| &v.name);
        self.functions.sort_by(|a, b| {
            let key = |f: &Function| f.arguments.clone();
            (a.name.rank(), key(a)).cmp(&(b.name.rank(), key(b)))
        });
        self.triggers
            .sort_by(|a, b| (a.on.rank(), &a.name).cmp(&(b.on.rank(), &b.name)));
        self.other
            .sort_by(|a, b| (&a.kind, &a.name).cmp(&(&b.kind, &b.name)));
        for domain in &mut self.domains {
            domain.checks.sort_by(|a, b| a.name.cmp(&b.name));
        }
        for table in &mut self.tables {
            table.uniques.sort_by(|a, b| a.name.cmp(&b.name));
            table.checks.sort_by(|a, b| a.name.cmp(&b.name));
            table.foreign_keys.sort_by(|a, b| a.name.cmp(&b.name));
            table.indexes.sort_by(|a, b| a.name.cmp(&b.name));
            table.constraints.sort_by(|a, b| a.name.cmp(&b.name));
            table.options.sort();
        }
        for view in &mut self.views {
            view.indexes.sort_by(|a, b| a.name.cmp(&b.name));
            view.options.sort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_postgres_does() {
        assert_eq!(default_name("users", &["email"], "key"), "users_email_key");
        assert_eq!(default_name("users", &[] as &[&str], "pkey"), "users_pkey");
        // Tried with PostgreSQL 18.
        let (table, column) = ("t".repeat(50), "c".repeat(40));
        let name = default_name(&table, &[&column], "fkey");
        assert_eq!(name, format!("{}_{}_fkey", "t".repeat(29), "c".repeat(28)));
        assert!(default_name(&"ä".repeat(40), &["x"], "idx").len() <= LONGEST);
    }
}
