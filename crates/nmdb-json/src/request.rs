//! What a client asks for.

use nmdb_bridge::wire::{command, request, Message, Reader};
use nmdb_bridge::{Answer, Writer};
use serde::Deserialize;
use serde_json::{json, Map, Value as Json};

use crate::classes::{Classes, Kind};
use crate::error::{Error, Result, CONFLICT, NOT_FOUND};
use crate::values::{argument_from_json, changed_object, key_from_json, list_to_json, object_from_json, object_to_json, to_json};

/// The engine also has limits for what a condition can have in it.
const MAX_TEXT: usize = 64 << 10;

/// How many rows an answer can have.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Without a limit in the query
    pub default: u32,
    pub max: u32,
}

impl Limits {
    pub const NONE: Limits = Limits { default: u32::MAX, max: u32::MAX };
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Query {
    from: String,
    /// For the object with this primary key
    #[serde(default, deserialize_with = "present")]
    key: Option<Json>,
    #[serde(default)]
    r#where: String,
    #[serde(default)]
    arguments: Vec<Json>,
    #[serde(default)]
    sort: Vec<String>,
    #[serde(default)]
    skip: u32,
    limit: Option<u32>,
    #[serde(default)]
    count: bool,
    min: Option<String>,
    max: Option<String>,
    sum: Option<String>,
    average: Option<String>,
}

/// `null` is a value, and not the same as nothing.
fn present<'de, D: serde::Deserializer<'de>>(deserializer: D) -> core::result::Result<Option<Json>, D::Error> {
    Json::deserialize(deserializer).map(Some)
}

/// How to make JSON of an answer.
#[derive(Clone)]
pub enum Shape {
    Rows { class: usize, limit: usize },
    Row { class: usize },
    Count,
    Value,
}

impl Query {
    /// The request for the engine.
    pub fn compile(&self, classes: &Classes, limits: Limits) -> Result<(Vec<u8>, Shape)> {
        let (index, class) = classes.find(&self.from)?;
        let numbers = [
            (&self.min, request::MIN),
            (&self.max, request::MAX),
            (&self.sum, request::SUM),
            (&self.average, request::AVERAGE),
        ];
        let numbers: Vec<_> = numbers.iter().filter_map(|(name, number)| Some((name.as_ref()?, *number))).collect();
        let wants = numbers.len() + usize::from(self.count) + usize::from(self.key.is_some());
        if wants > 1 {
            return Err(Error::invalid("A query has only one of key, count, min, max, sum and average"));
        }
        let has_page = self.skip != 0 || self.limit.is_some() || !self.sort.is_empty();
        if wants == 1 && has_page {
            return Err(Error::invalid("Only a query for rows can have sort, skip and limit"));
        }
        let mut message = Message::default();
        if let Some(key) = &self.key {
            if !self.r#where.is_empty() || !self.arguments.is_empty() {
                return Err(Error::invalid("A query with a key cannot have a condition"));
            }
            message.u8(request::FIND);
            message.u16(index);
            key_from_json(&mut message, class, key).map_err(|error| error.at("key"))?;
            return Ok((message.0, Shape::Row { class: index.into() }));
        }
        let mut text = condition(&self.r#where)?.to_string();
        if !self.sort.is_empty() {
            if text.is_empty() {
                text = "TRUEPREDICATE".into();
            }
            let names = self.sort.iter().map(|name| sort_by(name)).collect::<Result<Vec<_>>>()?;
            text = format!("{text} SORT({})", names.join(", "));
        }
        let (limit, shape) = if let [(name, number)] = numbers[..] {
            message.u8(number);
            message.bytes(name.as_bytes())?;
            (u32::MAX, Shape::Value)
        } else if self.count {
            message.u8(request::COUNT);
            (u32::MAX, Shape::Count)
        } else {
            let limit = self.limit.unwrap_or(limits.default);
            if limit > limits.max {
                return Err(Error::invalid(format!("The limit can be at most {}", limits.max)));
            }
            message.u8(request::ROWS);
            // One more row than the client gets tells if there are more.
            (limit.saturating_add(1), Shape::Rows { class: index.into(), limit: limit as usize })
        };
        add_query(&mut message, index, &text, &self.arguments, self.skip, limit)?;
        Ok((message.0, shape))
    }
}

fn condition(text: &str) -> Result<&str> {
    let text = text.trim();
    if text.len() > MAX_TEXT {
        return Err(Error::invalid("The condition is too long. It can have arguments"));
    }
    Ok(text)
}

/// `-author.name` as `` `author`.`name` DESC ``
fn sort_by(name: &str) -> Result<String> {
    let (path, order) = match name.strip_prefix('-') {
        Some(path) => (path, "DESC"),
        None => (name, "ASC"),
    };
    if path.is_empty() || path.len() > MAX_TEXT || path.contains('`') {
        return Err(Error::invalid(format!("It is not possible to sort by {path:?}")));
    }
    Ok(format!("`{}` {order}", path.replace('.', "`.`")))
}

fn add_query(message: &mut Message, class: u16, text: &str, arguments: &[Json], skip: u32, limit: u32) -> Result<()> {
    message.u16(class);
    message.bytes(text.as_bytes())?;
    message.u16(arguments.len().try_into().map_err(|_| Error::invalid("There are too many arguments"))?);
    for (index, argument) in arguments.iter().enumerate() {
        argument_from_json(message, argument).map_err(|error| error.at(format!("arguments[{index}]")))?;
    }
    message.u32(skip);
    message.u32(limit);
    Ok(())
}

impl Shape {
    /// Adds what the client gets to a text.
    pub fn to_json(&self, text: &mut Answer, classes: &Classes, answer: &[u8]) -> Result<()> {
        let mut reader = Reader::new(answer);
        match *self {
            Shape::Rows { class, limit } => {
                let found = reader.u32()? as usize;
                text.add(b"{\"rows\":")?;
                list_to_json(text, b"[]", 0..found.min(limit), |text, _| object_to_json(text, &mut reader, classes, &classes.all[class]))?;
                text.add(format!(",\"more\":{}}}", found > limit).as_bytes())?;
            }
            Shape::Row { class } => {
                text.add(b"{\"row\":")?;
                match reader.u32()? {
                    0 => text.add(b"null")?,
                    _ => object_to_json(text, &mut reader, classes, &classes.all[class])?,
                }
                text.add(b"}")?;
            }
            Shape::Count => text.add(format!("{{\"count\":{}}}", reader.u64()?).as_bytes())?,
            Shape::Value => {
                text.add(b"{\"value\":")?;
                // The answer is never a link or a part.
                to_json(text, &mut reader, classes, Kind::Simple(0))?;
                text.add(b"}")?;
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Changes {
    pub changes: Vec<Change>,
}

/// It has one of the first six, which is the name of the class.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Change {
    insert: Option<String>,
    put: Option<String>,
    update: Option<String>,
    delete: Option<String>,
    delete_where: Option<String>,
    expect: Option<String>,

    value: Option<Map<String, Json>>,
    #[serde(default, deserialize_with = "present")]
    key: Option<Json>,
    r#where: Option<String>,
    #[serde(default)]
    arguments: Vec<Json>,
    count: Option<u64>,
}

impl Change {
    /// Makes the change, and returns what the client gets.
    pub fn apply(&self, writer: &mut Writer, classes: &Classes) -> Result<Json> {
        let whats = [&self.insert, &self.put, &self.update, &self.delete, &self.delete_where, &self.expect];
        if whats.iter().filter(|what| what.is_some()).count() != 1 {
            return Err(Error::invalid("It needs one of insert, put, update, delete, deleteWhere and expect"));
        }
        // What is there for another change is a mistake, such as a condition for `delete`.
        let has = [self.value.is_some(), self.key.is_some(), self.r#where.is_some() || !self.arguments.is_empty(), self.count.is_some()];
        let only = |allowed: [bool; 4]| match has == allowed {
            true => Ok(()),
            false => Err(Error::invalid(
                "insert, put and update have a value, delete has a key, deleteWhere has where and arguments, and expect has those and a count",
            )),
        };
        let mut message = Message::default();
        match whats.map(Option::as_ref) {
            [insert, put, None, None, None, None] => {
                only([true, false, false, false])?;
                let (index, class) = classes.find(insert.or(put).expect("one is there"))?;
                message.u8(if insert.is_some() { command::INSERT } else { command::PUT });
                message.u16(index);
                object_from_json(&mut message, classes, class, self.value.as_ref().expect("it was checked"))?;
                Ok(json!({ "new": writer.apply(&message.0)? == [1] }))
            }
            [_, _, Some(name), ..] => {
                only([true, false, false, false])?;
                let (index, class) = classes.find(name)?;
                let changes = self.value.as_ref().expect("it was checked");
                let key = changes.get(&class.key().name).ok_or_else(|| Error::invalid("The value needs the primary key"))?;
                let mut find = Message(vec![request::FIND]);
                find.u16(index);
                key_from_json(&mut find, class, key).map_err(|error| error.at(&class.key().name))?;
                let old = writer.read(&find.0)?;
                let mut old = Reader::new(&old);
                if old.u32()? == 0 {
                    return Err(Error::new(NOT_FOUND, "notFound", format!("There is no {name} with this primary key")));
                }
                message.u8(command::UPDATE);
                message.u16(index);
                changed_object(&mut message, classes, class, old, changes)?;
                writer.apply(&message.0)?;
                Ok(json!({}))
            }
            [_, _, _, Some(name), ..] => {
                only([false, true, false, false])?;
                let (index, class) = classes.find(name)?;
                message.u8(command::DELETE);
                message.u16(index);
                key_from_json(&mut message, class, self.key.as_ref().expect("it was checked")).map_err(|error| error.at("key"))?;
                Ok(json!({ "deleted": u8::from(writer.apply(&message.0)? == [1]) }))
            }
            [_, _, _, _, Some(name), _] => {
                only([false, false, true, false])?;
                message.u8(command::DELETE_WHERE);
                self.add_condition(&mut message, classes, name)?;
                Ok(json!({ "deleted": Reader::new(&writer.apply(&message.0)?).u64()? }))
            }
            [_, _, _, _, _, expect] => {
                only([false, false, true, true])?;
                message.u8(request::COUNT);
                self.add_condition(&mut message, classes, expect.expect("one is there"))?;
                let (found, expected) = (Reader::new(&writer.read(&message.0)?).u64()?, self.count.expect("it was checked"));
                if found != expected {
                    let text = format!("{found} objects have the condition, and not {expected}");
                    return Err(Error::new(CONFLICT, "notAsExpected", text));
                }
                Ok(json!({}))
            }
        }
    }

    fn add_condition(&self, message: &mut Message, classes: &Classes, class: &str) -> Result<()> {
        let text = condition(self.r#where.as_deref().unwrap_or_default())?;
        // To delete all objects takes the condition `TRUEPREDICATE`, so that it does not happen by an empty variable.
        if text.is_empty() {
            return Err(Error::invalid("The condition is empty"));
        }
        add_query(message, classes.find(class)?.0, text, &self.arguments, 0, u32::MAX)
    }
}
