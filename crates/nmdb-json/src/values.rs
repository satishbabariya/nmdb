//! Objects and values as JSON, and as the bytes of [`nmdb_bridge::wire`].

use base64::prelude::{Engine, BASE64_STANDARD};
use chrono::{DateTime, SecondsFormat};
use nmdb::dynamic::Value;
use nmdb_bridge::wire::{tag, Message, Reader};
use nmdb_bridge::Answer;
use serde_json::{Map, Value as Json};

use crate::classes::{Class, Classes, Collection, Kind, Property};
use crate::error::{Error, Result};

const NANOSECONDS: i32 = 1_000_000_000;

/// Takes an object from a message, and adds it to a text. The JSON is made as a text at once, because a tree of it would need many times the memory.
pub fn object_to_json(text: &mut Answer, reader: &mut Reader, classes: &Classes, class: &Class) -> Result<()> {
    list_to_json(text, b"{}", &class.properties, |text, property| {
        string_to_json(text, &property.name)?;
        text.add(b":")?;
        to_json(text, reader, classes, property.kind)
    })
}

/// Adds the elements with commas between them, in these brackets.
pub fn list_to_json<T>(
    text: &mut Answer,
    brackets: &[u8; 2],
    elements: impl IntoIterator<Item = T>,
    mut add: impl FnMut(&mut Answer, T) -> Result<()>,
) -> Result<()> {
    text.add(&brackets[..1])?;
    for (index, element) in elements.into_iter().enumerate() {
        if index > 0 {
            text.add(b",")?;
        }
        add(text, element)?;
    }
    Ok(text.add(&brackets[1..])?)
}

/// Takes a value from a message, and adds it to a text. The kind is that of the property.
pub fn to_json(text: &mut Answer, reader: &mut Reader, classes: &Classes, kind: Kind) -> Result<()> {
    match reader.rest().first() {
        Some(&tag::LIST) => {
            reader.u8()?;
            list_to_json(text, b"[]", 0..reader.u32()?, |text, _| to_json(text, reader, classes, kind))
        }
        Some(&tag::MAP) => {
            reader.u8()?;
            list_to_json(text, b"{}", 0..reader.u32()?, |text, _| {
                string_to_json(text, reader.text()?)?;
                text.add(b":")?;
                to_json(text, reader, classes, kind)
            })
        }
        Some(&tag::PART) => {
            reader.u8()?;
            let Kind::Part(class) = kind else { return Err(Error::internal("a property has a part of no class")) };
            object_to_json(text, reader, classes, &classes.all[class])
        }
        _ => simple_to_json(text, reader.value()?),
    }
}

fn simple_to_json(text: &mut Answer, value: Value) -> Result<()> {
    let mut quoted = |value: &str| string_to_json(text, value);
    match value {
        Value::Null => Ok(text.add(b"null")?),
        Value::Int(value) => Ok(text.add(value.to_string().as_bytes())?),
        Value::Bool(value) => Ok(text.add(value.to_string().as_bytes())?),
        // The shortest text for the number, which has fewer digits than that of the same number as an `f64`.
        Value::Float(value) => number_to_json(text, value.to_string().parse().unwrap_or(value.into())),
        Value::Double(value) => number_to_json(text, value),
        Value::String(value) => quoted(value),
        Value::Binary(bytes) => {
            text.add(b"\"")?;
            // Three bytes are four characters, so no part but the last has padding.
            bytes.chunks(3 << 10).try_for_each(|part| text.add(BASE64_STANDARD.encode(part).as_bytes()))?;
            Ok(text.add(b"\"")?)
        }
        Value::Timestamp(seconds, nanoseconds) => {
            let (seconds, nanoseconds) = if nanoseconds < 0 { (seconds - 1, nanoseconds + NANOSECONDS) } else { (seconds, nanoseconds) };
            let date = DateTime::from_timestamp(seconds, nanoseconds as u32).ok_or_else(|| Error::internal("a date is out of range"))?;
            quoted(&date.to_rfc3339_opts(SecondsFormat::AutoSi, true))
        }
        Value::ObjectId(id) => quoted(&hex(&id)),
        Value::Uuid(id) => {
            let hex = hex(&id);
            quoted(&[&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-"))
        }
        Value::Decimal(value) => quoted(&value.to_string()),
        other => Err(Error::internal(format!("{other:?} is not a simple value"))),
    }
}

/// JSON has no numbers for the three others.
fn number_to_json(text: &mut Answer, value: f64) -> Result<()> {
    match serde_json::Number::from_f64(value) {
        Some(number) => Ok(text.add(number.to_string().as_bytes())?),
        None if value.is_nan() => string_to_json(text, "NaN"),
        None if value > 0.0 => string_to_json(text, "Infinity"),
        None => string_to_json(text, "-Infinity"),
    }
}

fn string_to_json(text: &mut Answer, value: &str) -> Result<()> {
    text.add(b"\"")?;
    let mut rest = value.as_bytes();
    while let Some(index) = rest.iter().position(|byte| matches!(byte, b'"' | b'\\' | ..0x20)) {
        text.add(&rest[..index])?;
        match rest[index] {
            byte @ (b'"' | b'\\') => text.add(&[b'\\', byte])?,
            b'\n' => text.add(b"\\n")?,
            byte => text.add(format!("\\u{byte:04x}").as_bytes())?,
        }
        rest = &rest[index + 1..];
    }
    text.add(rest)?;
    Ok(text.add(b"\"")?)
}

/// Takes a value from a message, and does nothing with it.
fn skip(reader: &mut Reader, classes: &Classes, kind: Kind) -> Result<()> {
    match (reader.rest().first(), kind) {
        (Some(&tag::LIST), _) => {
            reader.u8()?;
            (0..reader.u32()?).try_for_each(|_| skip(reader, classes, kind))
        }
        (Some(&tag::MAP), _) => {
            reader.u8()?;
            (0..reader.u32()?).try_for_each(|_| {
                reader.text()?;
                skip(reader, classes, kind)
            })
        }
        (Some(&tag::PART), Kind::Part(class)) => {
            reader.u8()?;
            classes.all[class].properties.iter().try_for_each(|property| skip(reader, classes, property.kind))
        }
        _ => Ok(reader.value().map(drop)?),
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn from_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    if text.len() != 2 * N || !text.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(bytes)
}

/// Adds an object to a message. A property that is missing is null or empty.
pub fn object_from_json(message: &mut Message, classes: &Classes, class: &Class, object: &Map<String, Json>) -> Result<()> {
    check_names(class, object)?;
    class.properties.iter().try_for_each(|property| property_from_json(message, classes, property, object.get(&property.name)))
}

fn check_names(class: &Class, object: &Map<String, Json>) -> Result<()> {
    match object.keys().find(|name| !class.properties.iter().any(|property| property.name == **name)) {
        Some(name) => Err(Error::invalid(format!("{} has no property {name:?}", class.name))),
        None => Ok(()),
    }
}

/// Adds the object of `old`, with the properties that `changes` has.
pub fn changed_object(message: &mut Message, classes: &Classes, class: &Class, mut old: Reader, changes: &Map<String, Json>) -> Result<()> {
    check_names(class, changes)?;
    for property in &class.properties {
        let start = old.rest();
        skip(&mut old, classes, property.kind)?;
        match changes.get(&property.name) {
            Some(value) => property_from_json(message, classes, property, Some(value))?,
            None => message.0.extend_from_slice(&start[..start.len() - old.rest().len()]),
        }
    }
    Ok(old.end()?)
}

fn property_from_json(message: &mut Message, classes: &Classes, property: &Property, json: Option<&Json>) -> Result<()> {
    let result = (|| match (property.collection, json) {
        (Collection::None, None | Some(Json::Null)) if property.is_optional => {
            message.u8(tag::NULL);
            Ok(())
        }
        (Collection::None, None | Some(Json::Null)) => Err(Error::invalid("It needs a value")),
        (Collection::None, Some(json)) => element_from_json(message, classes, property.kind, json),
        (Collection::Map, json) => {
            let empty = Map::new();
            let elements = match json {
                None => &empty,
                Some(Json::Object(elements)) => elements,
                Some(_) => return Err(Error::invalid("It needs an object")),
            };
            message.u8(tag::MAP);
            message.len(elements.len())?;
            elements.iter().try_for_each(|(name, json)| {
                message.bytes(name.as_bytes())?;
                optional_from_json(message, classes, property, json)
            })
        }
        (_, json) => {
            let elements = match json {
                None => &[][..],
                Some(Json::Array(elements)) => elements,
                Some(_) => return Err(Error::invalid("It needs an array")),
            };
            message.u8(tag::LIST);
            message.len(elements.len())?;
            elements.iter().try_for_each(|json| optional_from_json(message, classes, property, json))
        }
    })();
    result.map_err(|error| error.at(&property.name))
}

/// An element of a collection.
fn optional_from_json(message: &mut Message, classes: &Classes, property: &Property, json: &Json) -> Result<()> {
    match json {
        Json::Null if property.is_optional => {
            message.u8(tag::NULL);
            Ok(())
        }
        Json::Null => Err(Error::invalid("An element is null")),
        _ => element_from_json(message, classes, property.kind, json),
    }
}

fn element_from_json(message: &mut Message, classes: &Classes, kind: Kind, json: &Json) -> Result<()> {
    match kind {
        Kind::Simple(tag) => simple_from_json(message, tag, json),
        Kind::Link(class) => key_from_json(message, &classes.all[class], json),
        Kind::Part(class) => {
            let class = &classes.all[class];
            let object = json.as_object().ok_or_else(|| Error::invalid(format!("It needs an object, for {}", class.name)))?;
            message.u8(tag::PART);
            object_from_json(message, classes, class, object)
        }
    }
}

/// Adds the primary key of an object.
pub fn key_from_json(message: &mut Message, class: &Class, json: &Json) -> Result<()> {
    let property = class.key();
    match (property.kind, json) {
        (_, Json::Null) if property.is_optional => {
            message.u8(tag::NULL);
            Ok(())
        }
        (Kind::Simple(tag), json) => simple_from_json(message, tag, json),
        _ => Err(Error::internal("a primary key is a link")),
    }
}

/// Adds a value of the type with this tag.
fn simple_from_json(message: &mut Message, tag: u8, json: &Json) -> Result<()> {
    let text = json.as_str();
    let bytes;
    let (what, value) = match tag {
        tag::INT => {
            // JavaScript has the exact integers only up to 2^53, so a larger one can be a text.
            let whole = |number: f64| (number.fract() == 0.0 && number.abs() <= 9_007_199_254_740_992.0).then_some(number as i64);
            let int = json.as_i64().or_else(|| text?.parse().ok()).or_else(|| json.as_f64().and_then(whole));
            ("an integer", int.map(Value::Int))
        }
        tag::BOOL => ("true or false", json.as_bool().map(Value::Bool)),
        tag::FLOAT => ("a number", {
            let float = json_to_number(json).map(|number| (number, number as f32));
            // A number that is too large would become infinity.
            float.filter(|(number, float)| float.is_infinite() == number.is_infinite()).map(|(_, float)| Value::Float(float))
        }),
        tag::DOUBLE => ("a number", json_to_number(json).map(Value::Double)),
        tag::STRING => ("a text", text.map(Value::String)),
        tag::BINARY => {
            bytes = text.and_then(|text| BASE64_STANDARD.decode(text).ok());
            ("bytes in Base64", bytes.as_deref().map(Value::Binary))
        }
        tag::TIMESTAMP => ("a date such as \"2027-01-31T12:00:00Z\"", text.and_then(parse_date)),
        tag::OBJECT_ID => ("24 hexadecimal digits", text.and_then(from_hex).map(Value::ObjectId)),
        tag::UUID => {
            let is_dash = |(index, c): (usize, char)| (c == '-') == matches!(index, 8 | 13 | 18 | 23);
            let text = text.filter(|text| text.len() == 36 && text.char_indices().all(is_dash));
            ("a UUID", text.and_then(|text| from_hex(&text.replace('-', ""))).map(Value::Uuid))
        }
        tag::DECIMAL => {
            let number = json.as_number().map(ToString::to_string);
            ("a decimal number as a text", text.or(number.as_deref()).and_then(|text| text.parse().ok()).map(Value::Decimal))
        }
        _ => ("another type", None),
    };
    Ok(message.value(value.ok_or_else(|| Error::invalid(format!("It needs {what}")))?)?)
}

fn json_to_number(json: &Json) -> Option<f64> {
    match json.as_str() {
        Some("NaN") => Some(f64::NAN),
        Some("Infinity") => Some(f64::INFINITY),
        Some("-Infinity") => Some(f64::NEG_INFINITY),
        _ => json.as_f64(),
    }
}

fn parse_date(text: &str) -> Option<Value<'static>> {
    let date = DateTime::parse_from_rfc3339(text).ok()?;
    let (seconds, nanoseconds) = (date.timestamp(), date.timestamp_subsec_nanos() as i32);
    // In the file, both have the same sign.
    Some(if seconds < 0 && nanoseconds > 0 {
        Value::Timestamp(seconds + 1, nanoseconds - NANOSECONDS)
    } else {
        Value::Timestamp(seconds, nanoseconds)
    })
}

/// Adds an argument of a query. No property says which type it has, so those that JSON does not have are like `{"date": "…"}`.
pub fn argument_from_json(message: &mut Message, json: &Json) -> Result<()> {
    match json {
        Json::Null => message.u8(tag::NULL),
        Json::Bool(_) => return simple_from_json(message, tag::BOOL, json),
        Json::Number(number) if number.is_i64() => return simple_from_json(message, tag::INT, json),
        Json::Number(_) => return simple_from_json(message, tag::DOUBLE, json),
        Json::String(_) => return simple_from_json(message, tag::STRING, json),
        Json::Array(_) => return Err(Error::invalid("An argument cannot be an array. A condition can be \"id IN {$0, $1}\"")),
        Json::Object(object) => {
            let types = [
                ("int", tag::INT),
                ("double", tag::DOUBLE),
                ("binary", tag::BINARY),
                ("date", tag::TIMESTAMP),
                ("objectId", tag::OBJECT_ID),
                ("uuid", tag::UUID),
                ("decimal", tag::DECIMAL),
            ];
            let found = types.iter().find_map(|(name, tag)| Some((*tag, object.get(*name)?))).filter(|_| object.len() == 1);
            let (tag, json) = found.ok_or_else(|| {
                Error::invalid("An argument that is an object has one of int, double, binary, date, objectId, uuid and decimal, and its value")
            })?;
            return simple_from_json(message, tag, json);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use nmdb_bridge::Memory;

    use super::*;

    #[test]
    fn texts_are_valid_json() {
        for value in ["", "a", "\"", "\\\"\n\r\t\0\u{1f}x\u{7f}", "ü\u{2028}😀\\", "\n\na\n"] {
            let mut text = Answer::new(&Memory::new(1000), 1000);
            string_to_json(&mut text, value).unwrap();
            assert_eq!(serde_json::from_slice::<String>(&text).unwrap(), value);
        }
        for len in [0, 1, 3071, 3072, 3073, 9000] {
            let bytes = vec![b'x'; len];
            let mut text = Answer::new(&Memory::new(100_000), 100_000);
            simple_to_json(&mut text, Value::Binary(&bytes)).unwrap();
            assert_eq!(BASE64_STANDARD.decode(serde_json::from_slice::<String>(&text).unwrap()).unwrap(), bytes);
        }
    }
}
