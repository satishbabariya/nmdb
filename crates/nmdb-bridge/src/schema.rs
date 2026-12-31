//! The classes that the program declares.

use std::path::PathBuf;

use nmdb::dynamic::{Class, Property, Type};
use nmdb::Config;

use crate::wire::{collection, flag, invalid, kind, tag, Reader};
use crate::Result;

/// What a property has, or each element of its collection.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Scalar,
    /// A link to an object of this class.
    Link(usize),
    /// An object of this class that is a part of the one with the property.
    Part(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Collection {
    None,
    List,
    Set,
    Map,
}

pub(crate) struct Field {
    pub name: String,
    pub kind: Kind,
    pub collection: Collection,
}

pub(crate) struct Declared {
    pub name: String,
    pub is_part: bool,
    /// The index of the primary key. Only a part has none.
    key: Option<usize>,
    pub fields: Vec<Field>,
}

impl Declared {
    /// The index of the primary key.
    pub fn key_index(&self) -> Result<usize> {
        self.key.ok_or_else(|| invalid(format!("The class {:?} has no primary key", self.name)))
    }

    pub fn key(&self) -> Result<&Field> {
        Ok(&self.fields[self.key_index()?])
    }
}

pub(crate) struct Classes {
    pub all: Vec<Declared>,
    /// The bytes that an answer can have, and all answers together that the live requests keep.
    pub max_answer: usize,
}

impl Classes {
    /// The class with this number, which must not be a part.
    pub fn get(&self, index: u16) -> Result<&Declared> {
        let class = self.all.get(usize::from(index)).ok_or_else(|| invalid("The database was opened without this class"))?;
        class.key_index()?;
        Ok(class)
    }

    /// Whether more than `depth` parts can be inside each other in an object.
    pub fn has_parts_below(&self, class: usize, depth: usize) -> bool {
        self.all[class].fields.iter().any(|field| match field.kind {
            Kind::Part(part) => depth == 0 || self.has_parts_below(part, depth - 1),
            _ => false,
        })
    }
}

/// A property that had another name.
struct Renamed {
    class: String,
    old: String,
    new: String,
}

/// Reads how to open a database, and the path of its file.
pub(crate) fn parse(message: &[u8]) -> Result<(PathBuf, Config, Classes)> {
    let mut reader = Reader::new(message);
    let path = PathBuf::from(reader.text()?);
    let mut config = Config::new(&path);
    if reader.u8()? != 0 {
        config = config.in_memory();
    }
    if reader.u8()? != 0 {
        config = config.encryption_key(reader.slice(64)?.try_into().expect("the slice has 64 bytes"));
    }
    config = config.schema_version(reader.u64()?);

    // The numbers of the classes are only known when all their names are.
    let mut unresolved = Vec::new();
    let mut renamed = Vec::new();
    let mut classes = Vec::new();
    for _ in 0..reader.u16()? {
        let name = reader.text()?;
        let is_part = reader.u8()? != 0;
        let mut class = Class::new(name);
        if is_part {
            class = class.embedded();
        }
        let mut declared = Declared { name: name.into(), is_part, key: None, fields: Vec::new() };
        for index in 0..reader.u16()? {
            let property_name = reader.text()?;
            let old_name = reader.text()?;
            let (number, flags, collection, target) = (reader.u8()?, reader.u8()?, reader.u8()?, reader.text()?);
            let mut property = Property::new(property_name, type_of(number, target)?);
            if flags & flag::OPTIONAL != 0 {
                property = property.optional();
            }
            if flags & flag::INDEX != 0 {
                property = property.indexed();
            }
            if flags & flag::FULL_TEXT != 0 {
                property = property.full_text();
            }
            let collection = match collection {
                collection::NONE => Collection::None,
                collection::LIST => Collection::List,
                collection::SET => Collection::Set,
                collection::MAP => Collection::Map,
                other => return Err(invalid(format!("There is no collection with the number {other}"))),
            };
            property = match collection {
                Collection::None => property,
                Collection::List => property.list(),
                Collection::Set => property.set(),
                Collection::Map => property.dictionary(),
            };
            if flags & flag::KEY != 0 {
                if declared.key.replace(index.into()).is_some() {
                    return Err(invalid(format!("The class {name:?} has two primary keys")));
                }
                class = class.key(property);
            } else {
                class = class.property(property);
            }
            if !old_name.is_empty() {
                renamed.push(Renamed { class: name.into(), old: old_name.into(), new: property_name.into() });
            }
            if matches!(number, kind::LINK | kind::PART) {
                unresolved.push((classes.len(), declared.fields.len(), number, target));
            }
            declared.fields.push(Field { name: property_name.into(), kind: Kind::Scalar, collection });
        }
        if !is_part {
            declared.key_index()?;
        }
        classes.push(declared);
        config = config.class(class);
    }
    reader.end()?;

    for (class, field, number, target) in unresolved {
        let Some(index) = classes.iter().position(|class| class.name == target) else {
            let (class, field) = (&classes[class].name, &classes[class].fields[field].name);
            return Err(invalid(format!("The property {field:?} of {class:?} is to {target:?}, which is not one of the classes")));
        };
        if classes[index].is_part != (number == kind::PART) {
            let what = if number == kind::PART { "not a part" } else { "a part, which cannot have links" };
            return Err(invalid(format!("The class {target:?} is {what}")));
        }
        classes[class].fields[field].kind = if number == kind::PART { Kind::Part(index) } else { Kind::Link(index) };
    }
    if !renamed.is_empty() {
        config = with_renamed(config, renamed);
    }
    Ok((path, config, Classes { all: classes, max_answer: usize::MAX }))
}

fn type_of(number: u8, target: &str) -> Result<Type> {
    Ok(match number {
        tag::INT => Type::Int,
        tag::BOOL => Type::Bool,
        tag::FLOAT => Type::Float,
        tag::DOUBLE => Type::Double,
        tag::STRING => Type::String,
        tag::BINARY => Type::Binary,
        tag::TIMESTAMP => Type::Timestamp,
        tag::OBJECT_ID => Type::ObjectId,
        tag::UUID => Type::Uuid,
        tag::DECIMAL => Type::Decimal,
        kind::LINK | kind::PART => Type::Link(target.into()),
        other => return Err(invalid(format!("There is no type with the number {other}"))),
    })
}

/// Properties of an old file that have the old name keep their values.
fn with_renamed(config: Config, renamed: Vec<Renamed>) -> Config {
    config.migration(move |old, new| {
        let classes = old.dynamic().classes();
        for Renamed { class, old: old_name, new: new_name } in &renamed {
            if !classes.contains(class) {
                continue;
            }
            let properties = old.dynamic().properties(class)?;
            if properties.contains(old_name) && !properties.contains(new_name) {
                new.rename_property(class, old_name, new_name)?;
            }
        }
        Ok(())
    })
}
