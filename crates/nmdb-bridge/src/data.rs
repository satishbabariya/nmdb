//! Whole objects: from the file to bytes, and back.

use std::collections::BTreeMap;

use nmdb::dynamic::{Object, ObjectMut, Value};
use nmdb::{ErrorKind, View};

use crate::schema::{Classes, Collection, Field, Kind};
use crate::wire::{invalid, tag, Reader};
use crate::{Answer, Error, Reserved, Result};

/// What a property has.
#[derive(Clone, Debug)]
pub(crate) enum Data<'a> {
    /// Also a link, or null.
    Value(Value<'a>),
    /// A list or a set.
    List(Vec<Data<'a>>),
    Map(BTreeMap<&'a str, Data<'a>>),
    /// The properties of a part.
    Part(Vec<Data<'a>>),
}

impl PartialEq for Data<'_> {
    /// Whether the file would be the same.
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Data::Value(Value::Float(a)), Data::Value(Value::Float(b))) => a.to_bits() == b.to_bits(),
            (Data::Value(Value::Double(a)), Data::Value(Value::Double(b))) => a.to_bits() == b.to_bits(),
            // 1.0 and 1 are equal numbers.
            (Data::Value(Value::Decimal(a)), Data::Value(Value::Decimal(b))) => a.to_string() == b.to_string(),
            (Data::Value(a), Data::Value(b)) => a == b,
            (Data::List(a), Data::List(b)) | (Data::Part(a), Data::Part(b)) => a == b,
            (Data::Map(a), Data::Map(b)) => a == b,
            _ => false,
        }
    }
}

/// The bytes for this many elements. The number is not known when a `Vec` gets them, so it has more room than it needs.
fn size_of(count: usize) -> usize {
    count.saturating_mul(2 * core::mem::size_of::<Data>())
}

/// Reads all properties of an object. They count as `used`, as long as that is there.
fn read_object<'a>(object: &Object<'a>, classes: &Classes, class: usize, used: &mut Reserved) -> Result<Vec<Data<'a>>> {
    let fields = &classes.all[class].fields;
    used.add(size_of(fields.len()))?;
    fields.iter().map(|field| read_field(object, classes, field, used)).collect()
}

fn read_field<'a>(object: &Object<'a>, classes: &Classes, field: &Field, used: &mut Reserved) -> Result<Data<'a>> {
    let name = &field.name;
    let part = |object: &Object<'a>, class, used: &mut Reserved| read_object(object, classes, class, used).map(Data::Part);
    Ok(match (field.collection, field.kind) {
        (Collection::None, Kind::Part(class)) => match object.linked(name)? {
            Some(object) => part(&object, class, used)?,
            None => Data::Value(Value::Null),
        },
        (Collection::None, _) => Data::Value(object.get(name)?),
        (Collection::List, Kind::Part(class)) => {
            let list = object.list(name)?;
            used.add(size_of(list.len()?))?;
            Data::List(list.objects().map(|object| part(&object?, class, used)).collect::<Result<_>>()?)
        }
        (Collection::List, _) => {
            let list = object.list(name)?;
            used.add(size_of(list.len()?))?;
            Data::List(simple(list.iter())?)
        }
        (Collection::Set, _) => {
            let set = object.set_of(name)?;
            used.add(size_of(set.len()?))?;
            Data::List(simple(set.iter())?)
        }
        (Collection::Map, kind) => {
            let map = object.dictionary(name)?;
            // Each element also has a key.
            used.add(size_of(map.len()?).saturating_mul(2))?;
            let mut read = BTreeMap::new();
            for element in map.iter::<Value>() {
                let (key, value) = element?;
                // The link is null if its object was deleted. That is no value for a program.
                if kind != Kind::Scalar && value == Value::Null {
                    continue;
                }
                let value = match kind {
                    Kind::Part(class) => match map.object(key)? {
                        Some(object) => part(&object, class, used)?,
                        None => continue,
                    },
                    _ => Data::Value(value),
                };
                read.insert(key, value);
            }
            Data::Map(read)
        }
    })
}

fn simple<'a>(values: impl Iterator<Item = nmdb::Result<Value<'a>>>) -> Result<Vec<Data<'a>>> {
    values.map(|value| Ok(Data::Value(value?))).collect()
}

/// Adds an object to an answer.
pub(crate) fn send_object(answer: &mut Answer, view: &View, classes: &Classes, class: usize, object: &Object) -> Result<()> {
    let mut used = Reserved::new(&classes.limits.memory);
    send_fields(answer, view, classes, class, &read_object(object, classes, class, &mut used)?)
}

fn send_fields(answer: &mut Answer, view: &View, classes: &Classes, class: usize, data: &[Data]) -> Result<()> {
    data.iter().zip(&classes.all[class].fields).try_for_each(|(data, field)| send(answer, view, classes, field.kind, data))
}

fn send(answer: &mut Answer, view: &View, classes: &Classes, kind: Kind, data: &Data) -> Result<()> {
    /// A tag and a number
    const START: usize = 5;
    match (data, kind) {
        (Data::Value(Value::Link(key)), Kind::Link(class)) => {
            let Some(object) = view.dynamic().get(*key)? else {
                return Err(Error::new(ErrorKind::NotFound, "A link is to an object that does not exist"));
            };
            answer.value(object.get(&classes.all[class].key()?.name)?)
        }
        (Data::Value(value), _) => answer.value(*value),
        (Data::List(elements), _) => {
            answer.room(START)?;
            answer.message.u8(tag::LIST);
            answer.message.len(elements.len())?;
            elements.iter().try_for_each(|element| send(answer, view, classes, kind, element))
        }
        (Data::Map(elements), _) => {
            answer.room(START)?;
            answer.message.u8(tag::MAP);
            answer.message.len(elements.len())?;
            elements.iter().try_for_each(|(key, element)| {
                answer.room(START + key.len())?;
                answer.message.bytes(key.as_bytes())?;
                send(answer, view, classes, kind, element)
            })
        }
        (Data::Part(fields), Kind::Part(class)) => {
            answer.add(&[tag::PART])?;
            send_fields(answer, view, classes, class, fields)
        }
        (Data::Part(_), _) => unreachable!("only a property for parts was read as one"),
    }
}

/// Reads an object from a message. The links are to objects of `view`.
pub(crate) fn receive_object<'a>(reader: &mut Reader<'a>, view: &View, classes: &Classes, class: usize) -> Result<Vec<Data<'a>>> {
    let receive_field = |field: &Field| {
        let element = |reader: &mut Reader<'a>| receive(reader, view, classes, field.kind);
        let expected = |what: &str| invalid(format!("The property {:?} needs {what}", field.name));
        Ok(match field.collection {
            Collection::None => element(reader)?,
            Collection::List | Collection::Set => {
                if reader.u8()? != tag::LIST {
                    return Err(expected("a list"));
                }
                Data::List((0..reader.u32()?).map(|_| element(reader)).collect::<Result<_>>()?)
            }
            Collection::Map => {
                if reader.u8()? != tag::MAP {
                    return Err(expected("a map"));
                }
                Data::Map((0..reader.u32()?).map(|_| Ok((reader.text()?, element(reader)?))).collect::<Result<_>>()?)
            }
        })
    };
    classes.all[class].fields.iter().map(receive_field).collect()
}

fn receive<'a>(reader: &mut Reader<'a>, view: &View, classes: &Classes, kind: Kind) -> Result<Data<'a>> {
    if let Kind::Part(class) = kind {
        return match reader.u8()? {
            tag::NULL => Ok(Data::Value(Value::Null)),
            tag::PART => receive_object(reader, view, classes, class).map(Data::Part),
            _ => Err(invalid("A part has another value")),
        };
    }
    let value = reader.value()?;
    let Kind::Link(class) = kind else { return Ok(Data::Value(value)) };
    if value == Value::Null {
        return Ok(Data::Value(value));
    }
    let class = &classes.all[class].name;
    match view.dynamic().find(class, value)? {
        Some(object) => Ok(Data::Value(Value::Link(object.key()))),
        None => Err(Error::new(ErrorKind::NotFound, format!("There is no {class:?} with the primary key {value:?} for a link"))),
    }
}

/// Changes the properties that are not as in `data`. The primary key must be the same.
pub(crate) fn write_object(object: &mut ObjectMut, classes: &Classes, class: usize, data: &[Data]) -> Result<()> {
    for (field, new) in classes.all[class].fields.iter().zip(data) {
        let mut used = Reserved::new(&classes.limits.memory);
        let old = read_field(object.view(), classes, field, &mut used)?;
        if old == *new {
            continue;
        }
        let name = &field.name;
        match (field.collection, old, new) {
            (Collection::None, _, new) => write_single(object, classes, field, new)?,
            (Collection::List, Data::List(old), Data::List(new)) => {
                // Only the part in the middle that is not the same changes, so a longer list is not written again.
                let start = old.iter().zip(new).take_while(|(old, new)| old == new).count();
                let (old, new) = (&old[start..], &new[start..]);
                let end = old.iter().rev().zip(new.iter().rev()).take_while(|(old, new)| old == new).count();
                let (gone, new) = (old.len() - end, &new[..new.len() - end]);
                write_list(object, classes, field, start, gone, new)?;
            }
            (Collection::Set, _, Data::List(new)) => {
                let mut set = object.set_of(name)?;
                set.clear()?;
                for element in new {
                    set.insert(simple_value(element)?)?;
                }
            }
            (Collection::Map, Data::Map(old), Data::Map(new)) => {
                let gone: Vec<_> = old.keys().filter(|key| !new.contains_key(*key)).map(|key| key.to_string()).collect();
                let changed: Vec<_> = new.iter().filter(|(key, value)| old.get(*key) != Some(value)).collect();
                let mut map = object.dictionary(name)?;
                for key in gone {
                    map.remove(&key)?;
                }
                for (key, value) in changed {
                    match (field.kind, value) {
                        (Kind::Part(class), Data::Part(fields)) => {
                            write_object(&mut map.insert_embedded(key)?, classes, class, fields)?;
                        }
                        _ => {
                            map.insert(key, simple_value(value)?)?;
                        }
                    }
                }
            }
            _ => return Err(invalid(format!("The property {name:?} has another collection"))),
        }
    }
    Ok(())
}

fn write_single(object: &mut ObjectMut, classes: &Classes, field: &Field, new: &Data) -> Result<()> {
    match (field.kind, new) {
        (Kind::Part(class), Data::Part(fields)) => {
            write_object(&mut object.create_embedded(&field.name)?, classes, class, fields)
        }
        _ => {
            object.set(&field.name, simple_value(new)?)?;
            Ok(())
        }
    }
}

/// Puts `new` in the place of the `gone` elements at `start`.
fn write_list(object: &mut ObjectMut, classes: &Classes, field: &Field, start: usize, gone: usize, new: &[Data]) -> Result<()> {
    let mut list = object.list(&field.name)?;
    for index in (start + new.len().min(gone)..start + gone).rev() {
        list.remove(index)?;
    }
    for (offset, element) in new.iter().enumerate() {
        let (index, is_there) = (start + offset, offset < gone);
        match (field.kind, element) {
            (Kind::Part(class), Data::Part(fields)) => {
                let mut part = if is_there { list.object(index)? } else { list.insert_embedded(index)? };
                write_object(&mut part, classes, class, fields)?;
            }
            _ if is_there => list.set(index, simple_value(element)?)?,
            _ => list.insert(index, simple_value(element)?)?,
        }
    }
    Ok(())
}

fn simple_value<'a>(data: &Data<'a>) -> Result<Value<'a>> {
    match data {
        Data::Value(value) => Ok(*value),
        _ => Err(invalid("A property has a value of another kind")),
    }
}
