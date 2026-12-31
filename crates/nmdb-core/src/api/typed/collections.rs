//! Lists, sets and maps of a model.

use core::marker::PhantomData;

use super::field::{read_scalar, Element, Key, Scalar};
use super::model::{Embedded, Entity};
use crate::api::{collections as dynamic, Changes, KeyChanges, Result, Value, Watch};

macro_rules! collection {
    ($name:ident, $mut:ident, $dynamic:ident, $dynamic_mut:ident, $changes:ident, $text:literal) => {
        #[doc = concat!("The ", $text, " of an object, for reading. It borrows the database.")]
        pub struct $name<'a, T> {
            inner: dynamic::$dynamic<'a>,
            element: PhantomData<fn() -> T>,
        }

        impl<'a, T> $name<'a, T> {
            pub(super) fn new(inner: dynamic::$dynamic<'a>) -> Self {
                $name { inner, element: PhantomData }
            }

            pub fn len(&self) -> Result<usize> {
                self.inner.len()
            }

            pub fn is_empty(&self) -> Result<bool> {
                self.inner.is_empty()
            }

            #[doc = concat!("Finds what changes in the ", $text, ".")]
            pub fn watch(&self) -> Result<Watch<$changes>> {
                self.inner.watch()
            }
        }

        #[doc = concat!("The ", $text, " of an object, for changes. It borrows the object, and with it the transaction.")]
        pub struct $mut<'a, T> {
            inner: dynamic::$dynamic_mut<'a>,
            element: PhantomData<fn() -> T>,
        }

        impl<'a, T> $mut<'a, T> {
            #[doc(hidden)]
            pub fn new(inner: dynamic::$dynamic_mut<'a>) -> Self {
                $mut { inner, element: PhantomData }
            }

            pub fn len(&self) -> Result<usize> {
                self.inner.view().len()
            }

            pub fn is_empty(&self) -> Result<bool> {
                self.inner.view().is_empty()
            }

            /// Removes all elements.
            pub fn clear(&mut self) -> Result<()> {
                self.inner.clear()
            }
        }
    };
}
collection!(List, ListMut, List, ListMut, Changes, "list");
collection!(Set, SetMut, Set, SetMut, Changes, "set");
collection!(Map, MapMut, Dictionary, DictionaryMut, KeyChanges, "map");

impl<'a, T: Element> List<'a, T> {
    /// The element at `index`. Fails if there is none.
    pub fn get(&self, index: usize) -> Result<T::Read<'a>> {
        T::read_at(&self.inner, index)
    }

    pub fn iter(&self) -> impl Iterator<Item = Result<T::Read<'a>>> + '_ {
        elements(self.len(), |index| self.get(index))
    }
}

impl<T: Scalar> List<'_, T> {
    /// Where a value is for the first time.
    pub fn index_of(&self, value: T::Write<'_>) -> Result<Option<usize>> {
        self.inner.index_of(T::value(value))
    }

    pub fn contains(&self, value: T::Write<'_>) -> Result<bool> {
        self.index_of(value).map(|index| index.is_some())
    }
}

macro_rules! objects {
    ($($name:ident),*) => {$(
        impl<'a, T: Entity> $name<'a, Key<T>> {
            /// The objects that the elements are links to.
            pub fn objects(&self) -> impl Iterator<Item = Result<T::Ref<'a>>> + '_ {
                self.inner.objects().map(|object| object.map(Into::into))
            }
        }
    )*};
}
objects!(List, Set);

impl<T: Element> ListMut<'_, T> {
    /// The element at `index`. Fails if there is none.
    pub fn get(&self, index: usize) -> Result<T::Read<'_>> {
        T::read_at(self.inner.view(), index)
    }

    pub fn iter(&self) -> impl Iterator<Item = Result<T::Read<'_>>> + '_ {
        elements(self.len(), |index| self.get(index))
    }

    /// Adds an element at the end.
    pub fn push(&mut self, value: T::Write<'_>) -> Result<()> {
        let end = self.len()?;
        self.insert(end, value)
    }

    pub fn insert(&mut self, index: usize, value: T::Write<'_>) -> Result<()> {
        T::insert_at(&mut self.inner, index, value)
    }

    pub fn remove(&mut self, index: usize) -> Result<()> {
        self.inner.remove(index)
    }
}

impl<T: Scalar> ListMut<'_, T> {
    pub fn set(&mut self, index: usize, value: T::Write<'_>) -> Result<()> {
        self.inner.set(index, T::value(value))
    }

    /// Where a value is for the first time.
    pub fn index_of(&self, value: T::Write<'_>) -> Result<Option<usize>> {
        self.inner.view().index_of(T::value(value))
    }

    pub fn contains(&self, value: T::Write<'_>) -> Result<bool> {
        self.index_of(value).map(|index| index.is_some())
    }
}

impl<T: Embedded> ListMut<'_, T> {
    /// The part at `index`, for changes.
    pub fn get_mut(&mut self, index: usize) -> Result<T::Mut<'_>> {
        self.inner.object(index).map(Into::into)
    }
}

impl<'a, T: Scalar> Set<'a, T> {
    pub fn contains(&self, value: T::Write<'_>) -> Result<bool> {
        self.inner.contains(T::value(value))
    }

    /// The elements, in the order of the file.
    pub fn iter(&self) -> impl Iterator<Item = Result<T::Read<'a>>> + '_ {
        self.inner.iter::<Value<'a>>().map(|value| read_scalar::<T>(value?))
    }
}

impl<T: Scalar> SetMut<'_, T> {
    pub fn contains(&self, value: T::Write<'_>) -> Result<bool> {
        self.inner.view().contains(T::value(value))
    }

    /// Adds a value. False if the set has it already.
    pub fn insert(&mut self, value: T::Write<'_>) -> Result<bool> {
        self.inner.insert(T::value(value))
    }

    /// Removes a value. False if the set does not have it.
    pub fn remove(&mut self, value: T::Write<'_>) -> Result<bool> {
        self.inner.remove(T::value(value))
    }
}

impl<'a, T: Element> Map<'a, T> {
    /// The value for a key. There is none if it was an object that is deleted.
    pub fn get(&self, key: &str) -> Result<Option<T::Read<'a>>> {
        T::read_entry(&self.inner, key)
    }

    pub fn contains_key(&self, key: &str) -> Result<bool> {
        self.inner.contains_key(key)
    }

    /// The keys and their values, in the order of the file. A key whose object is deleted is not there, though it counts in
    /// [`len`](Self::len).
    pub fn iter(&self) -> impl Iterator<Item = Result<(&'a str, T::Read<'a>)>> + '_ {
        self.inner.iter::<Value<'a>>().filter_map(|entry| {
            let value = entry.and_then(|(key, _)| Ok(self.get(key)?.map(|value| (key, value))));
            value.transpose()
        })
    }
}

impl<T: Element> MapMut<'_, T> {
    /// The value for a key.
    pub fn get(&self, key: &str) -> Result<Option<T::Read<'_>>> {
        T::read_entry(self.inner.view(), key)
    }

    pub fn contains_key(&self, key: &str) -> Result<bool> {
        self.inner.view().contains_key(key)
    }

    /// Sets the value for a key.
    pub fn insert(&mut self, key: &str, value: T::Write<'_>) -> Result<()> {
        T::write_entry(&mut self.inner, key, value)
    }

    /// Removes a key with its value. False if the map does not have it.
    pub fn remove(&mut self, key: &str) -> Result<bool> {
        self.inner.remove(key)
    }
}

/// The elements from 0 to `len`. An error is the last one.
fn elements<T>(len: Result<usize>, get: impl Fn(usize) -> Result<T>) -> impl Iterator<Item = Result<T>> {
    let (len, error) = match len {
        Ok(len) => (len, None),
        Err(error) => (0, Some(Err(error))),
    };
    let mut is_done = false;
    error
        .into_iter()
        .chain((0..len).map(get))
        .take_while(move |element| !core::mem::replace(&mut is_done, element.is_err()))
}
