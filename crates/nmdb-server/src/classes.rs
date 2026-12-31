//! The classes of the objects, which all databases of a server have. They are in the file `classes.json`.

use std::path::Path;

use nmdb_bridge::wire::{collection, flag, kind, tag, Message};
use serde::Deserialize;
use serde_json::Map;

use crate::error::{Error, Result};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// The [tag] of the values
    Simple(u8),
    /// A link to an object of the class with this index
    Link(usize),
    /// A part, of the class with this index
    Part(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Collection {
    None,
    List,
    Set,
    Map,
}

pub struct Property {
    pub name: String,
    pub kind: Kind,
    pub collection: Collection,
    pub is_optional: bool,
    old_name: String,
    flags: u8,
}

pub struct Class {
    pub name: String,
    pub properties: Vec<Property>,
    /// The index of the primary key. Only a part has none.
    key: Option<usize>,
}

impl Class {
    /// The primary key. The class must not be a part.
    pub fn key(&self) -> &Property {
        &self.properties[self.key.expect("only a part has no primary key")]
    }
}

pub struct Classes {
    pub all: Vec<Class>,
    version: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    version: u64,
    classes: Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassInFile {
    #[serde(default)]
    part: bool,
    properties: Map<String, serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct PropertyInFile {
    r#type: String,
    #[serde(default)]
    key: bool,
    #[serde(default)]
    optional: bool,
    #[serde(default)]
    index: bool,
    #[serde(default)]
    full_text: bool,
    #[serde(default)]
    list: bool,
    #[serde(default)]
    set: bool,
    #[serde(default)]
    map: bool,
    /// The name that it had in an older version
    #[serde(default)]
    was: String,
}

const TYPES: [(&str, u8); 10] = [
    ("int", tag::INT),
    ("bool", tag::BOOL),
    ("float", tag::FLOAT),
    ("double", tag::DOUBLE),
    ("string", tag::STRING),
    ("binary", tag::BINARY),
    ("date", tag::TIMESTAMP),
    ("objectId", tag::OBJECT_ID),
    ("uuid", tag::UUID),
    ("decimal", tag::DECIMAL),
];

fn simple_type(name: &str) -> Option<u8> {
    TYPES.iter().find(|(known, _)| *known == name).map(|(_, tag)| *tag)
}

impl Classes {
    pub fn load(folder: &Path) -> Result<Self> {
        let path = folder.join("classes.json");
        let text = std::fs::read_to_string(&path).map_err(|error| Error::invalid(format!("{}: {error}", path.display())))?;
        Self::parse(&text).map_err(|error| error.at(path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let invalid = |error: serde_json::Error| Error::invalid(error.to_string());
        let file: File = serde_json::from_str(text).map_err(invalid)?;
        let mut classes = Vec::new();
        for (name, class) in &file.classes {
            if simple_type(name).is_some() {
                return Err(Error::invalid(format!("A class cannot have the name {name}, which is a type")));
            }
            classes.push((name, ClassInFile::deserialize(class).map_err(|error| invalid(error).at(name))?));
        }
        let all = classes.iter().map(|(name, class)| parse_class(name, class, &classes).map_err(|error| error.at(name)));
        Ok(Classes { all: all.collect::<Result<_>>()?, version: file.version })
    }

    /// The class with this name, and its index. It must not be a part.
    pub fn find(&self, name: &str) -> Result<(u16, &Class)> {
        let index = self.all.iter().position(|class| class.name == name && class.key.is_some());
        let index = index.ok_or_else(|| Error::invalid(format!("There is no class {name:?} with objects of its own")))?;
        Ok((index as u16, &self.all[index]))
    }

    /// The message that opens a database with these classes.
    pub fn to_open(&self, path: &str, in_memory: bool) -> Result<Vec<u8>> {
        let mut message = Message::default();
        message.bytes(path.as_bytes())?;
        message.u8(in_memory.into());
        message.u8(0);
        message.u64(self.version);
        message.u16(count(self.all.len())?);
        for class in &self.all {
            message.bytes(class.name.as_bytes())?;
            message.u8(class.key.is_none().into());
            message.u16(count(class.properties.len())?);
            for property in &class.properties {
                message.bytes(property.name.as_bytes())?;
                message.bytes(property.old_name.as_bytes())?;
                let (number, target) = match property.kind {
                    Kind::Simple(tag) => (tag, ""),
                    Kind::Link(class) => (kind::LINK, &*self.all[class].name),
                    Kind::Part(class) => (kind::PART, &*self.all[class].name),
                };
                message.u8(number);
                message.u8(property.flags);
                message.u8(match property.collection {
                    Collection::None => collection::NONE,
                    Collection::List => collection::LIST,
                    Collection::Set => collection::SET,
                    Collection::Map => collection::MAP,
                });
                message.bytes(target.as_bytes())?;
            }
        }
        Ok(message.0)
    }
}

fn count(len: usize) -> Result<u16> {
    len.try_into().map_err(|_| Error::invalid("There are too many classes or properties"))
}

fn parse_class(name: &str, class: &ClassInFile, classes: &[(&String, ClassInFile)]) -> Result<Class> {
    let mut properties = Vec::new();
    let mut key = None;
    for (index, (name, property)) in class.properties.iter().enumerate() {
        let property = parse_property(name, property, classes).map_err(|error| error.at(name))?;
        if property.flags & flag::KEY != 0 && key.replace(index).is_some() {
            return Err(Error::invalid("It has two primary keys"));
        }
        properties.push(property);
    }
    if key.is_some() == class.part {
        return Err(Error::invalid(if class.part { "A part has no primary key" } else { "One property needs \"key\": true" }));
    }
    Ok(Class { name: name.into(), properties, key })
}

fn parse_property(name: &str, value: &serde_json::Value, classes: &[(&String, ClassInFile)]) -> Result<Property> {
    // A text is short for only a type.
    let short = value.as_str().map(|text| serde_json::json!({ "type": text }));
    let property = PropertyInFile::deserialize(short.as_ref().unwrap_or(value)).map_err(|error| Error::invalid(error.to_string()))?;
    let kind = match simple_type(&property.r#type) {
        Some(tag) => Kind::Simple(tag),
        None => match classes.iter().position(|(name, _)| **name == property.r#type) {
            Some(index) if classes[index].1.part => Kind::Part(index),
            Some(index) => Kind::Link(index),
            None => return Err(Error::invalid(format!("{:?} is not a type and not a class", property.r#type))),
        },
    };
    let collection = match (property.list, property.set, property.map) {
        (false, false, false) => Collection::None,
        (true, false, false) => Collection::List,
        (false, true, false) => Collection::Set,
        (false, false, true) => Collection::Map,
        _ => return Err(Error::invalid("It can be only one of a list, a set and a map")),
    };
    // A single link or part can always be missing.
    let is_optional = property.optional && matches!(kind, Kind::Simple(_));
    let flags = [
        (is_optional, flag::OPTIONAL),
        (property.index, flag::INDEX),
        (property.full_text, flag::FULL_TEXT),
        (property.key, flag::KEY),
    ];
    Ok(Property {
        name: name.into(),
        kind,
        collection,
        is_optional: is_optional || !matches!(kind, Kind::Simple(_)) && collection == Collection::None,
        old_name: property.was,
        flags: flags.iter().filter(|(has, _)| *has).map(|(_, flag)| flag).sum(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mistakes_in_the_file_are_explained() {
        let error = |text: &str| Classes::parse(text).err().unwrap().message;
        let class = |properties: &str| format!(r#"{{"classes": {{"A": {{"properties": {{{properties}}}}}}}}}"#);
        assert_eq!(error(&class(r#""id": "int""#)), "A: One property needs \"key\": true");
        assert_eq!(error(&class(r#""id": "integer""#)), "A: id: \"integer\" is not a type and not a class");
        assert_eq!(error(&class(r#""id": {"type": "int", "list": true, "set": true}"#)), "A: id: It can be only one of a list, a set and a map");
        assert!(error(&class(r#""id": {"type": "int", "kye": true}"#)).contains("unknown field `kye`"));
        assert_eq!(error(&class(r#""a": {"type": "int", "key": true}, "b": {"type": "int", "key": true}"#)), "A: It has two primary keys");
        assert!(error(r#"{"classes": {"int": {"properties": {}}}}"#).contains("which is a type"));
    }
}
