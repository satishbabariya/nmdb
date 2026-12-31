//! The types that a field of a model can have.

use core::fmt;
use core::hash::{Hash, Hasher};
use core::marker::PhantomData;
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

use super::collections::{List, Map, Set};
use super::model::{Embedded, Entity, Model, Models};
use crate::api::error::{Error, Result};
use crate::api::object::{Object, ObjectKey, ObjectMut};
use crate::api::value::{Decimal, FromValue, Value};
use crate::api::{collections as dynamic, Property, Type};
use crate::error_codes::code;

/// A link to an object of the model `T`: what finds the object again. It is no promise that the object still exists.
///
/// It is a small value that borrows nothing, so it can stay in the program between transactions.
pub struct Key<T> {
    key: ObjectKey,
    model: PhantomData<fn() -> T>,
}

impl<T> Key<T> {
    /// The object must be one of the class of the model.
    pub(super) fn new(key: ObjectKey) -> Self {
        Key { key, model: PhantomData }
    }

    #[doc(hidden)]
    pub fn of(object: &Object) -> Self
    where
        T: Entity,
    {
        Key::new(object.key())
    }

    /// The key for the functions of [`Dynamic`](crate::api::Dynamic).
    pub fn object_key(self) -> ObjectKey {
        self.key
    }
}

// A derive would ask for the same of `T`.
impl<T> Clone for Key<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Key<T> {}

impl<T> PartialEq for Key<T> {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl<T> Eq for Key<T> {}

impl<T> PartialOrd for Key<T> {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Key<T> {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.key.cmp(&other.key)
    }
}

impl<T> Hash for Key<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.key.hash(state);
    }
}

impl<T: Model> fmt::Debug for Key<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", T::CLASS, self.key.key)
    }
}

/// The type of a field of a model.
#[diagnostic::on_unimplemented(
    message = "a field of a model cannot have the type `{Self}`",
    note = "a number is an `i64`, `i32`, `i16`, `u32`, `u16`, `f64`, `f32` or `Decimal`",
    note = "a link is an `Option<Key<Model>>`, because its object can be deleted",
    note = "a part of the object is an `Option<Model>` or a `Vec<Model>` of a model with `#[model(embedded)]`",
    note = "collections are `Vec<T>`, `BTreeSet<T>` and `BTreeMap<String, T>`"
)]
pub trait Field: Sized + 'static {
    /// What the field is without a copy, such as a `&str` for a `String`.
    type Read<'a>;
    /// What sets the field.
    type Write<'v>;

    /// The property for the field. Adds the models that it needs.
    fn property(name: &str, models: &mut Models) -> Property;
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<Self::Read<'a>>;
    fn write(object: &mut ObjectMut<'_>, name: &str, value: Self::Write<'_>) -> Result<()>;
    fn load(value: Self::Read<'_>) -> Result<Self>;
    fn as_write(&self) -> Self::Write<'_>;
}

#[diagnostic::on_unimplemented(
    message = "a collection or an `Option` in a model cannot have the type `{Self}` in it",
    note = "it can have a value, a link `Key<Model>`, or a model with `#[model(embedded)]`"
)]
/// The type of the elements of a collection, and of what an `Option` can have.
pub trait Element: Sized + 'static {
    type Read<'a>;
    type Write<'v>;

    fn property(name: &str, models: &mut Models) -> Property;
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<Option<Self::Read<'a>>>;
    fn write(object: &mut ObjectMut<'_>, name: &str, value: Option<Self::Write<'_>>) -> Result<()>;
    fn load(value: Self::Read<'_>) -> Result<Self>;
    fn as_write(&self) -> Self::Write<'_>;

    fn read_at<'a>(list: &dynamic::List<'a>, index: usize) -> Result<Self::Read<'a>>;
    fn insert_at(list: &mut dynamic::ListMut<'_>, index: usize, value: Self::Write<'_>) -> Result<()>;
    fn read_entry<'a>(map: &dynamic::Dictionary<'a>, key: &str) -> Result<Option<Self::Read<'a>>>;
    fn write_entry(map: &mut dynamic::DictionaryMut<'_>, key: &str, value: Self::Write<'_>) -> Result<()>;
}

/// An element that is a value or a link, and not a part of the object.
pub trait Scalar: Element {
    fn value<'v>(value: Self::Write<'v>) -> Value<'v>;
    /// `None` if the value has another type.
    fn from_value<'a>(value: Value<'a>) -> Option<Self::Read<'a>>;
}

fn wrong_type<T>(value: Value) -> Error {
    Error::new(code::TypeMismatch, format!("{value:?} cannot be read as {}", core::any::type_name::<T>()))
}

pub(super) fn read_scalar<'a, T: Scalar>(value: Value<'a>) -> Result<T::Read<'a>> {
    T::from_value(value).ok_or_else(|| wrong_type::<T>(value))
}

/// The functions of [`Element`] for a [`Scalar`].
macro_rules! scalar_element {
    () => {
        fn read<'a>(object: &Object<'a>, name: &str) -> Result<Option<Self::Read<'a>>> {
            match object.get(name)? {
                Value::Null => Ok(None),
                value => read_scalar::<Self>(value).map(Some),
            }
        }
        fn write(object: &mut ObjectMut<'_>, name: &str, value: Option<Self::Write<'_>>) -> Result<()> {
            object.set(name, value.map_or(Value::Null, <Self as Scalar>::value)).map(drop)
        }
        fn read_at<'a>(list: &dynamic::List<'a>, index: usize) -> Result<Self::Read<'a>> {
            read_scalar::<Self>(list.get(index)?)
        }
        fn insert_at(list: &mut dynamic::ListMut<'_>, index: usize, value: Self::Write<'_>) -> Result<()> {
            list.insert(index, <Self as Scalar>::value(value))
        }
        fn read_entry<'a>(map: &dynamic::Dictionary<'a>, key: &str) -> Result<Option<Self::Read<'a>>> {
            match map.get(key)? {
                // A link is null after its object was deleted.
                Some(Value::Null) => Ok(<Self as Scalar>::from_value(Value::Null)),
                value => value.map(read_scalar::<Self>).transpose(),
            }
        }
        fn write_entry(map: &mut dynamic::DictionaryMut<'_>, key: &str, value: Self::Write<'_>) -> Result<()> {
            map.insert(key, <Self as Scalar>::value(value)).map(drop)
        }
    };
}

/// Types with one value. `$read` is what is read and written, and the functions convert it from and to a [`Value`].
macro_rules! scalars {
    ($($type:ty, $read:ty, $kind:ident, $to_value:expr, $from_value:expr, $load:expr, $as_write:expr;)*) => {$(
        impl Element for $type {
            type Read<'a> = $read;
            type Write<'a> = $read;

            fn property(name: &str, _: &mut Models) -> Property {
                Property::new(name, Type::$kind)
            }
            fn load(value: Self::Read<'_>) -> Result<Self> {
                Ok($load(value))
            }
            fn as_write(&self) -> Self::Write<'_> {
                $as_write(self)
            }
            scalar_element!();
        }
        impl Scalar for $type {
            fn value<'a>(value: <Self as Element>::Write<'a>) -> Value<'a> {
                $to_value(value)
            }
            fn from_value<'a>(value: Value<'a>) -> Option<$read> {
                $from_value(value)
            }
        }
        impl Field for $type {
            type Read<'a> = $read;
            type Write<'a> = $read;

            fn property(name: &str, models: &mut Models) -> Property {
                <Self as Element>::property(name, models)
            }
            fn read<'a>(object: &Object<'a>, name: &str) -> Result<Self::Read<'a>> {
                read_scalar::<Self>(object.get(name)?)
            }
            fn write(object: &mut ObjectMut<'_>, name: &str, value: Self::Write<'_>) -> Result<()> {
                object.set(name, <Self as Scalar>::value(value)).map(drop)
            }
            fn load(value: Self::Read<'_>) -> Result<Self> {
                <Self as Element>::load(value)
            }
            fn as_write(&self) -> Self::Write<'_> {
                <Self as Element>::as_write(self)
            }
        }
    )*};
}

/// An integer of the file as a smaller one of the program. `None` if it does not fit.
fn small<T: TryFrom<i64>>(value: Value) -> Option<T> {
    <i64 as FromValue>::from_value(value)?.try_into().ok()
}

scalars! {
    i64, i64, Int, Value::Int, FromValue::from_value, |v| v, |v: &i64| *v;
    i32, i32, Int, |v: i32| Value::Int(v.into()), small, |v| v, |v: &i32| *v;
    i16, i16, Int, |v: i16| Value::Int(v.into()), small, |v| v, |v: &i16| *v;
    u32, u32, Int, |v: u32| Value::Int(v.into()), small, |v| v, |v: &u32| *v;
    u16, u16, Int, |v: u16| Value::Int(v.into()), small, |v| v, |v: &u16| *v;
    bool, bool, Bool, Value::Bool, FromValue::from_value, |v| v, |v: &bool| *v;
    f32, f32, Float, Value::Float, FromValue::from_value, |v| v, |v: &f32| *v;
    f64, f64, Double, Value::Double, FromValue::from_value, |v| v, |v: &f64| *v;
    String, &'a str, String, Value::String, FromValue::from_value, str::to_owned, String::as_str;
    Vec<u8>, &'a [u8], Binary, Value::Binary, FromValue::from_value, <[u8]>::to_vec, Vec::as_slice;
    SystemTime, SystemTime, Timestamp, Value::from, FromValue::from_value, |v| v, |v: &SystemTime| *v;
    Decimal, Decimal, Decimal, Value::Decimal, FromValue::from_value, |v| v, |v: &Decimal| *v;
    [u8; 16], [u8; 16], Uuid, Value::Uuid, uuid, |v| v, |v: &[u8; 16]| *v;
    [u8; 12], [u8; 12], ObjectId, Value::ObjectId, object_id, |v| v, |v: &[u8; 12]| *v;
}

fn uuid(value: Value) -> Option<[u8; 16]> {
    if let Value::Uuid(id) = value {
        Some(id)
    } else {
        None
    }
}

fn object_id(value: Value) -> Option<[u8; 12]> {
    if let Value::ObjectId(id) = value {
        Some(id)
    } else {
        None
    }
}

impl<T: Entity> Element for Key<T> {
    type Read<'a> = Key<T>;
    type Write<'v> = Key<T>;

    fn property(name: &str, models: &mut Models) -> Property {
        models.add::<T>();
        Property::new(name, Type::Link(T::CLASS.into()))
    }
    fn load(value: Key<T>) -> Result<Self> {
        Ok(value)
    }
    fn as_write(&self) -> Key<T> {
        *self
    }
    scalar_element!();
}

impl<T: Entity> Scalar for Key<T> {
    fn value<'v>(value: Key<T>) -> Value<'v> {
        Value::Link(value.key)
    }
    fn from_value(value: Value<'_>) -> Option<Key<T>> {
        ObjectKey::from_value(value).map(Key::new)
    }
}

/// An element that can be missing, in a list, a set or a map.
impl<T: Scalar> Element for Option<T> {
    type Read<'a> = Option<T::Read<'a>>;
    type Write<'v> = Option<T::Write<'v>>;

    fn property(name: &str, models: &mut Models) -> Property {
        T::property(name, models).optional()
    }
    fn load(value: Self::Read<'_>) -> Result<Self> {
        value.map(T::load).transpose()
    }
    fn as_write(&self) -> Self::Write<'_> {
        self.as_ref().map(T::as_write)
    }
    scalar_element!();
}

impl<T: Scalar> Scalar for Option<T> {
    fn value<'v>(value: Self::Write<'v>) -> Value<'v> {
        value.map_or(Value::Null, T::value)
    }
    fn from_value<'a>(value: Value<'a>) -> Option<Self::Read<'a>> {
        if value == Value::Null {
            Some(None)
        } else {
            T::from_value(value).map(Some)
        }
    }
}

/// A part of the object.
impl<T: Embedded> Element for T {
    type Read<'a> = T::Ref<'a>;
    type Write<'v> = &'v T;

    fn property(name: &str, models: &mut Models) -> Property {
        models.add::<T>();
        Property::new(name, Type::Link(T::CLASS.into()))
    }
    fn load(value: Self::Read<'_>) -> Result<Self> {
        T::load(value)
    }
    fn as_write(&self) -> &T {
        self
    }
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<Option<Self::Read<'a>>> {
        Ok(object.linked(name)?.map(Into::into))
    }
    fn write(object: &mut ObjectMut<'_>, name: &str, value: Option<&T>) -> Result<()> {
        match value {
            Some(value) => value.store(&mut object.create_embedded(name)?),
            None => object.set(name, Value::Null).map(drop),
        }
    }
    fn read_at<'a>(list: &dynamic::List<'a>, index: usize) -> Result<Self::Read<'a>> {
        list.object(index).map(Into::into)
    }
    fn insert_at(list: &mut dynamic::ListMut<'_>, index: usize, value: &T) -> Result<()> {
        value.store(&mut list.insert_embedded(index)?)
    }
    fn read_entry<'a>(map: &dynamic::Dictionary<'a>, key: &str) -> Result<Option<Self::Read<'a>>> {
        Ok(map.object(key)?.map(Into::into))
    }
    fn write_entry(map: &mut dynamic::DictionaryMut<'_>, key: &str, value: &T) -> Result<()> {
        value.store(&mut map.insert_embedded(key)?)
    }
}

impl<T: Element> Field for Option<T> {
    type Read<'a> = Option<T::Read<'a>>;
    type Write<'v> = Option<T::Write<'v>>;

    fn property(name: &str, models: &mut Models) -> Property {
        T::property(name, models).optional()
    }
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<Self::Read<'a>> {
        T::read(object, name)
    }
    fn write(object: &mut ObjectMut<'_>, name: &str, value: Self::Write<'_>) -> Result<()> {
        T::write(object, name, value)
    }
    fn load(value: Self::Read<'_>) -> Result<Self> {
        value.map(T::load).transpose()
    }
    fn as_write(&self) -> Self::Write<'_> {
        self.as_ref().map(T::as_write)
    }
}

impl<T: Element> Field for Vec<T> {
    type Read<'a> = List<'a, T>;
    type Write<'v> = &'v [T];

    fn property(name: &str, models: &mut Models) -> Property {
        T::property(name, models).list()
    }
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<List<'a, T>> {
        object.list(name).map(List::new)
    }
    fn write(object: &mut ObjectMut<'_>, name: &str, value: &[T]) -> Result<()> {
        let mut list = object.list(name)?;
        list.clear()?;
        value.iter().enumerate().try_for_each(|(index, element)| T::insert_at(&mut list, index, element.as_write()))
    }
    fn load(value: List<'_, T>) -> Result<Self> {
        value.iter().map(|element| T::load(element?)).collect()
    }
    fn as_write(&self) -> &[T] {
        self
    }
}

impl<T: Scalar + Ord> Field for BTreeSet<T> {
    type Read<'a> = Set<'a, T>;
    type Write<'v> = &'v BTreeSet<T>;

    fn property(name: &str, models: &mut Models) -> Property {
        T::property(name, models).set()
    }
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<Set<'a, T>> {
        object.set_of(name).map(Set::new)
    }
    fn write(object: &mut ObjectMut<'_>, name: &str, value: &Self) -> Result<()> {
        let mut set = object.set_of(name)?;
        set.clear()?;
        value.iter().try_for_each(|element| set.insert(T::value(element.as_write())).map(drop))
    }
    fn load(value: Set<'_, T>) -> Result<Self> {
        value.iter().map(|element| T::load(element?)).collect()
    }
    fn as_write(&self) -> &Self {
        self
    }
}

impl<T: Element> Field for BTreeMap<String, T> {
    type Read<'a> = Map<'a, T>;
    type Write<'v> = &'v BTreeMap<String, T>;

    fn property(name: &str, models: &mut Models) -> Property {
        T::property(name, models).dictionary()
    }
    fn read<'a>(object: &Object<'a>, name: &str) -> Result<Map<'a, T>> {
        object.dictionary(name).map(Map::new)
    }
    fn write(object: &mut ObjectMut<'_>, name: &str, value: &Self) -> Result<()> {
        let mut map = object.dictionary(name)?;
        map.clear()?;
        value.iter().try_for_each(|(key, element)| T::write_entry(&mut map, key, element.as_write()))
    }
    fn load(value: Map<'_, T>) -> Result<Self> {
        value.iter().map(|entry| entry.and_then(|(key, element)| Ok((key.to_owned(), T::load(element)?)))).collect()
    }
    fn as_write(&self) -> &Self {
        self
    }
}
