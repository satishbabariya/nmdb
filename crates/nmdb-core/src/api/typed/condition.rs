//! Conditions of queries, made with the fields of a model: `|note| note.pinned & note.title.starts_with("A")`.
//!
//! A condition becomes the text of a query with its arguments, so it means the same as the text.

use core::fmt::Write;
use core::marker::PhantomData;
use core::ops::{BitAnd, BitOr, Not};
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use super::field::{Element, Field, Key, Scalar};
use super::model::{Embedded, Entity, Model};
use crate::api::config::name_in_queries;
use crate::api::{Decimal, Error, Result, Value};
use crate::error_codes::code;

/// A field of a model in a condition or an order. `F` is the type of the field.
pub struct Column<F> {
    path: Path,
    /// The name of the property. Empty if this is something else, or not a property of the object itself.
    name: String,
    field: PhantomData<fn() -> F>,
}

impl<F> Column<F> {
    /// `name` is the name of the property, and `prefix` what leads to its object: empty, or with a dot at the end.
    #[doc(hidden)]
    pub fn new(prefix: &str, name: &str) -> Self {
        let path = format!("{prefix}{}", name_in_queries(name)).into();
        let name = if prefix.is_empty() { name.to_owned() } else { String::new() };
        Column { path, name, field: PhantomData }
    }

    fn compare(&self, operator: &'static str, value: Argument) -> Condition {
        Condition(Node::Compare { path: self.path.clone(), operator, value })
    }

    fn any(&self, operator: &'static str, value: Argument) -> Condition {
        Condition(Node::Compare { path: format!("ANY {}", self.path.text).into(), operator, value })
    }

    /// The smallest values first.
    pub fn asc(&self) -> Order {
        Order(vec![(self.path.clone(), "ASC")])
    }

    /// The largest values first.
    pub fn desc(&self) -> Order {
        Order(vec![(self.path.clone(), "DESC")])
    }

    pub(super) fn into_path(self) -> Path {
        self.path
    }

    /// The name of the property. Fails if it is not one of the object itself.
    pub(super) fn into_name(self) -> Result<String> {
        if self.name.is_empty() {
            return Err(Error::new(code::InvalidProperty, format!("{} is not a field of the objects", self.path.text)));
        }
        Ok(self.name)
    }
}

/// What leads to a value in the text of a query.
#[derive(Clone, Debug)]
pub(super) struct Path {
    text: String,
    /// The path ends with this key of a map. It is an argument, so no key can be read as a part of the query.
    key: Option<String>,
}

impl Path {
    pub(super) fn write<'c>(&'c self, text: &mut String, arguments: &mut Vec<Value<'c>>) {
        text.push_str(&self.text);
        if let Some(key) = &self.key {
            write_text(text, format_args!("[${}]", arguments.len()));
            arguments.push(Value::String(key));
        }
    }
}

impl From<String> for Path {
    fn from(text: String) -> Self {
        Path { text, key: None }
    }
}

/// A value in a condition, which the condition owns.
#[derive(Clone, Debug)]
enum Argument {
    Text(String),
    Bytes(Vec<u8>),
    /// Any other value. It borrows nothing.
    Other(Value<'static>),
}

impl Argument {
    fn of(value: Value) -> Self {
        Argument::Other(match value {
            Value::String(text) => return Argument::Text(text.to_owned()),
            Value::Binary(bytes) => return Argument::Bytes(bytes.to_owned()),
            Value::Null => Value::Null,
            Value::Int(value) => Value::Int(value),
            Value::Bool(value) => Value::Bool(value),
            Value::Float(value) => Value::Float(value),
            Value::Double(value) => Value::Double(value),
            Value::Timestamp(seconds, nanoseconds) => Value::Timestamp(seconds, nanoseconds),
            Value::ObjectId(id) => Value::ObjectId(id),
            Value::Uuid(id) => Value::Uuid(id),
            Value::Decimal(value) => Value::Decimal(value),
            Value::Link(key) => Value::Link(key),
            Value::List => Value::List,
            Value::Dictionary => Value::Dictionary,
        })
    }

    fn value(&self) -> Value<'_> {
        match self {
            Argument::Text(text) => Value::String(text),
            Argument::Bytes(bytes) => Value::Binary(bytes),
            Argument::Other(value) => *value,
        }
    }
}

/// Which objects a query finds. Conditions are joined with `&` and `|`, and `!` is the opposite of one.
#[derive(Clone, Debug)]
#[must_use]
pub struct Condition(Node);

#[derive(Clone, Debug)]
enum Node {
    Compare {
        path: Path,
        operator: &'static str,
        value: Argument,
    },
    /// A text of a query
    Raw(String, Vec<Argument>),
    And(Box<[Node; 2]>),
    Or(Box<[Node; 2]>),
    Not(Box<Node>),
    /// An object of a list or a set has the condition. It is `variable` there.
    Any {
        path: String,
        variable: String,
        condition: Box<Node>,
    },
    /// As `Any`, but the condition also has fields of another object, which the language of queries cannot do.
    OtherObject,
}

impl Condition {
    /// A condition in the language of [`Dynamic::query`](crate::api::Dynamic::query), for what has no function. `$0` stands for the first
    /// of the arguments, and so on.
    pub fn raw(text: &str, arguments: &[Value]) -> Self {
        Condition(Node::Raw(text.to_owned(), arguments.iter().copied().map(Argument::of).collect()))
    }

    /// Adds the text and its arguments.
    pub(super) fn write<'c>(&'c self, text: &mut String, arguments: &mut Vec<Value<'c>>) -> Result<()> {
        self.0.write(text, arguments)
    }
}

impl Node {
    fn write<'c>(&'c self, text: &mut String, arguments: &mut Vec<Value<'c>>) -> Result<()> {
        match self {
            Node::Compare { path, operator, value } => {
                path.write(text, arguments);
                write_text(text, format_args!(" {operator} ${}", arguments.len()));
                arguments.push(value.value());
            }
            Node::Raw(raw, values) => {
                text.push('(');
                push_raw(text, raw, arguments.len());
                text.push(')');
                arguments.extend(values.iter().map(Argument::value));
            }
            Node::And(both) => write_both(both, " AND ", text, arguments)?,
            Node::Or(both) => write_both(both, " OR ", text, arguments)?,
            Node::Not(condition) => {
                text.push_str("NOT (");
                condition.write(text, arguments)?;
                text.push(')');
            }
            Node::Any { path, variable, condition } => {
                write_text(text, format_args!("SUBQUERY({path}, {variable}, "));
                condition.write(text, arguments)?;
                text.push_str(").@count > 0");
            }
            Node::OtherObject => {
                let message = "a condition in any_is or any_part can only have fields of the object that it gets";
                return Err(Error::new(code::InvalidQuery, message.to_owned()));
            }
        }
        Ok(())
    }

    /// Whether all fields in the condition start at `root`.
    fn is_about(&self, root: &str) -> bool {
        let starts_at_root = |path: &str| path.strip_prefix("ANY ").unwrap_or(path).starts_with(root);
        match self {
            Node::Compare { path, .. } => starts_at_root(&path.text),
            Node::And(both) | Node::Or(both) => both.iter().all(|node| node.is_about(root)),
            Node::Not(condition) => condition.is_about(root),
            // The condition of this one was checked when it was made.
            Node::Any { path, .. } => starts_at_root(path),
            // The program knows what it writes there.
            Node::Raw(..) => true,
            Node::OtherObject => false,
        }
    }
}

fn write_text(text: &mut String, arguments: core::fmt::Arguments) {
    text.write_fmt(arguments).expect("a String takes every text");
}

fn write_both<'c>(
    both: &'c [Node; 2],
    operator: &str,
    text: &mut String,
    arguments: &mut Vec<Value<'c>>,
) -> Result<()> {
    text.push('(');
    both[0].write(text, arguments)?;
    text.push_str(operator);
    both[1].write(text, arguments)?;
    text.push(')');
    Ok(())
}

/// Adds the text of a query whose arguments come after `count` others.
fn push_raw(text: &mut String, raw: &str, count: usize) {
    let mut quote = None;
    let mut rest = raw.chars().peekable();
    while let Some(c) = rest.next() {
        text.push(c);
        match quote {
            Some(_) if c == '\\' => text.extend(rest.next()),
            Some(end) if c == end => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == '$' => {
                let mut digits = String::new();
                while let Some(digit) = rest.next_if(char::is_ascii_digit) {
                    digits.push(digit);
                }
                match digits.parse::<usize>() {
                    Ok(number) => write_text(text, format_args!("{}", number.saturating_add(count))),
                    // It is a variable, or a mistake that the parser finds.
                    Err(_) => text.push_str(&digits),
                }
            }
            None => {}
        }
    }
}

/// A field with a `bool` is a condition itself.
impl From<Column<bool>> for Condition {
    fn from(column: Column<bool>) -> Self {
        column.eq(true)
    }
}

macro_rules! operators {
    ($($type:ty),*) => {$(
        impl<C: Into<Condition>> BitAnd<C> for $type {
            type Output = Condition;

            fn bitand(self, other: C) -> Condition {
                Condition(Node::And(Box::new([Condition::from(self).0, other.into().0])))
            }
        }

        impl<C: Into<Condition>> BitOr<C> for $type {
            type Output = Condition;

            fn bitor(self, other: C) -> Condition {
                Condition(Node::Or(Box::new([Condition::from(self).0, other.into().0])))
            }
        }

        impl Not for $type {
            type Output = Condition;

            fn not(self) -> Condition {
                Condition(Node::Not(Box::new(Condition::from(self).0)))
            }
        }
    )*};
}
operators!(Condition, Column<bool>);

/// A field that is compared with a value of the type `Value`: a value, a link, or one of these in an `Option`.
pub trait Comparable: Field {
    /// The type without the `Option`
    type Value: Scalar;
}

/// A field with an order: a number or a time.
pub trait Ordered: Comparable {}

/// A field with a text.
pub trait Text: Comparable {}

/// A number, which has a sum and an average.
pub trait Number: Comparable {
    type Sum: Scalar;
    type Average: Scalar;
}

macro_rules! kinds {
    ($($type:ty: $($kind:ident $({$($of:tt)*})?),*;)*) => {$(
        impl Comparable for $type {
            type Value = $type;
        }
        impl Comparable for Option<$type> {
            type Value = $type;
        }
        $(
            impl $kind for $type { $($($of)*)? }
            impl $kind for Option<$type> { $($($of)*)? }
        )*
    )*};
}
kinds! {
    i64: Ordered, Number { type Sum = i64; type Average = f64; };
    i32: Ordered, Number { type Sum = i64; type Average = f64; };
    i16: Ordered, Number { type Sum = i64; type Average = f64; };
    u32: Ordered, Number { type Sum = i64; type Average = f64; };
    u16: Ordered, Number { type Sum = i64; type Average = f64; };
    f32: Ordered, Number { type Sum = f64; type Average = f64; };
    f64: Ordered, Number { type Sum = f64; type Average = f64; };
    Decimal: Ordered, Number { type Sum = Decimal; type Average = Decimal; };
    SystemTime: Ordered;
    bool: ;
    String: Text;
    Vec<u8>: ;
    [u8; 16]: ;
    [u8; 12]: ;
}

impl<T: Entity> Comparable for Option<Key<T>> {
    type Value = Key<T>;
}

/// What a value is compared with.
type Operand<'v, F> = <<F as Comparable>::Value as Element>::Write<'v>;

fn argument<T: Scalar>(value: T::Write<'_>) -> Argument {
    Argument::of(T::value(value))
}

impl<F: Comparable> Column<F> {
    pub fn eq(&self, value: Operand<'_, F>) -> Condition {
        self.compare("==", argument::<F::Value>(value))
    }

    pub fn ne(&self, value: Operand<'_, F>) -> Condition {
        self.compare("!=", argument::<F::Value>(value))
    }

    /// The value is one of these.
    pub fn one_of<'v>(&self, values: impl IntoIterator<Item = Operand<'v, F>>) -> Condition {
        let equal = |value| {
            let value = argument::<F::Value>(value);
            Node::Compare { path: self.path.clone(), operator: "==", value }
        };
        let any = values.into_iter().map(equal).reduce(|all, next| Node::Or(Box::new([all, next])));
        Condition(any.unwrap_or_else(|| Node::Raw("FALSEPREDICATE".into(), Vec::new())))
    }
}

impl<F: Ordered> Column<F> {
    pub fn lt(&self, value: Operand<'_, F>) -> Condition {
        self.compare("<", argument::<F::Value>(value))
    }

    pub fn le(&self, value: Operand<'_, F>) -> Condition {
        self.compare("<=", argument::<F::Value>(value))
    }

    pub fn gt(&self, value: Operand<'_, F>) -> Condition {
        self.compare(">", argument::<F::Value>(value))
    }

    pub fn ge(&self, value: Operand<'_, F>) -> Condition {
        self.compare(">=", argument::<F::Value>(value))
    }
}

impl<F: Text> Column<F> {
    pub fn contains(&self, text: &str) -> Condition {
        self.compare("CONTAINS", Argument::Text(text.into()))
    }

    pub fn starts_with(&self, text: &str) -> Condition {
        self.compare("BEGINSWITH", Argument::Text(text.into()))
    }

    pub fn ends_with(&self, text: &str) -> Condition {
        self.compare("ENDSWITH", Argument::Text(text.into()))
    }

    /// `?` in the pattern is any character, and `*` any text.
    pub fn like(&self, pattern: &str) -> Condition {
        self.compare("LIKE", Argument::Text(pattern.into()))
    }

    /// The functions that follow see no difference between capital and small letters.
    pub fn ignore_case(&self) -> IgnoreCase {
        IgnoreCase(self.path.clone())
    }

    /// The text has all of these words. `word*` is the start of one, and `-word` must not be there. The field must have `#[full_text]`.
    pub fn has_words(&self, words: &str) -> Condition {
        self.compare("TEXT", Argument::Text(words.into()))
    }
}

/// A text whose capital letters count as small ones. It is made by [`Column::ignore_case`].
pub struct IgnoreCase(Path);

impl IgnoreCase {
    fn compare(&self, operator: &'static str, text: &str) -> Condition {
        Condition(Node::Compare { path: self.0.clone(), operator, value: Argument::Text(text.into()) })
    }

    pub fn eq(&self, text: &str) -> Condition {
        self.compare("==[c]", text)
    }

    pub fn contains(&self, text: &str) -> Condition {
        self.compare("CONTAINS[c]", text)
    }

    pub fn starts_with(&self, text: &str) -> Condition {
        self.compare("BEGINSWITH[c]", text)
    }

    pub fn ends_with(&self, text: &str) -> Condition {
        self.compare("ENDSWITH[c]", text)
    }

    pub fn like(&self, pattern: &str) -> Condition {
        self.compare("LIKE[c]", pattern)
    }
}

impl<T: Element> Column<Option<T>> {
    pub fn is_none(&self) -> Condition {
        // A key that a map does not have has no value, which is not the same as null.
        if self.path.key.is_some() {
            return !self.is_some();
        }
        self.compare("==", Argument::Other(Value::Null))
    }

    pub fn is_some(&self) -> Condition {
        self.compare("!=", Argument::Other(Value::Null))
    }
}

fn dot(path: &str) -> String {
    format!("{path}.")
}

impl<T: Entity> Column<Option<Key<T>>> {
    /// The fields of the object that the link is to. A condition for them is false if there is no link.
    pub fn linked(&self) -> T::Fields {
        T::fields(&dot(&self.path.text))
    }
}

impl<T: Embedded> Column<Option<T>> {
    /// The fields of the part.
    pub fn part(&self) -> T::Fields {
        T::fields(&dot(&self.path.text))
    }
}

/// The condition that one of the objects at `path` has another condition.
fn any_object<T: Model, C: Into<Condition>>(path: String, condition: impl FnOnce(T::Fields) -> C) -> Condition {
    // A condition in this one has another variable.
    let depth = path.strip_prefix("$x").and_then(|rest| rest.split('.').next()?.parse().ok()).unwrap_or(0);
    let variable = format!("$x{}", depth + 1);
    let root = dot(&variable);
    let condition = Box::new(condition(T::fields(&root)).into().0);
    if !condition.is_about(&root) {
        return Condition(Node::OtherObject);
    }
    Condition(Node::Any { path, variable, condition })
}

macro_rules! collection_columns {
    ($($type:ident $(+ $bound:ident)?),*) => {$(
        impl<T: Scalar $(+ $bound)?> Column<$type<T>> {
            pub fn contains(&self, value: T::Write<'_>) -> Condition {
                self.any("==", argument::<T>(value))
            }
        }

        impl<T: Entity> Column<$type<Key<T>>> {
            /// One of the objects has the condition, which can only have fields of that object. The query fails otherwise.
            pub fn any_is<C: Into<Condition>>(&self, condition: impl FnOnce(T::Fields) -> C) -> Condition {
                any_object::<T, C>(self.path.text.clone(), condition)
            }
        }

        impl<T> Column<$type<T>> {
            /// The number of elements.
            pub fn count(&self) -> Column<i64> {
                Column { path: format!("{}.@count", self.path.text).into(), name: String::new(), field: PhantomData }
            }
        }
    )*};
}
collection_columns!(Vec, BTreeSet + Ord);

impl<T: Embedded> Column<Vec<T>> {
    /// One of the parts has the condition, which can only have fields of that part. The query fails otherwise.
    pub fn any_part<C: Into<Condition>>(&self, condition: impl FnOnce(T::Fields) -> C) -> Condition {
        any_object::<T, C>(self.path.text.clone(), condition)
    }
}

impl<T: Element> Column<BTreeMap<String, T>> {
    /// The map has this key.
    pub fn contains_key(&self, key: &str) -> Condition {
        let path = format!("ANY {}.@keys", self.path.text).into();
        Condition(Node::Compare { path, operator: "==", value: Argument::Text(key.into()) })
    }

    pub fn count(&self) -> Column<i64> {
        Column { path: format!("{}.@count", self.path.text).into(), name: String::new(), field: PhantomData }
    }
}

impl<T: Scalar> Column<BTreeMap<String, T>>
where
    Option<T>: Field,
{
    /// The value for a key, which can be missing.
    pub fn key(&self, key: &str) -> Column<Option<T>> {
        Column {
            path: Path { text: self.path.text.clone(), key: Some(key.to_owned()) },
            name: String::new(),
            field: PhantomData,
        }
    }
}

/// In which order a query returns what it finds.
#[derive(Clone, Debug)]
#[must_use]
pub struct Order(Vec<(Path, &'static str)>);

impl Order {
    /// The order of objects that are the same in this one.
    pub fn then(mut self, next: Order) -> Self {
        self.0.extend(next.0);
        self
    }

    pub(super) fn write<'o>(&'o self, text: &mut String, arguments: &mut Vec<Value<'o>>) {
        for (index, (path, direction)) in self.0.iter().enumerate() {
            text.push_str(if index == 0 { " SORT(" } else { ", " });
            path.write(text, arguments);
            write_text(text, format_args!(" {direction}"));
        }
        text.push(')');
    }
}
