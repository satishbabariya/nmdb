//! Finding and changing objects of a model.

use core::marker::PhantomData;

use super::condition::{Column, Comparable, Condition, Number, Order, Ordered, Path};
use super::field::{Element, Key};
use super::model::{Entity, Keyed, Model};
use crate::api::typed::field::{read_scalar, Scalar};
use crate::api::{results as dynamic, Changes, Object, Result, Transaction, Value, View, Watch};

/// What the primary key of a model is written as.
type Primary<'v, T> = <<T as Keyed>::Primary as Element>::Write<'v>;

fn primary_value<T: Keyed>(key: Primary<'_, T>) -> Value<'_> {
    <T::Primary as Scalar>::value(key)
}

impl View {
    /// All objects of a model.
    pub fn all<T: Entity>(&self) -> Result<Results<'_, T>> {
        self.dynamic().all(T::CLASS).map(Results::new)
    }

    /// A query for objects of a model. It finds all of them until [`filter`](Query::filter) is called.
    pub fn query<T: Entity>(&self) -> Query<'_, T> {
        Query { view: self, condition: None, order: None, distinct: Vec::new(), limit: None, model: PhantomData }
    }

    /// The object with this key, if it still exists.
    pub fn get<T: Entity>(&self, key: Key<T>) -> Result<Option<T::Ref<'_>>> {
        Ok(self.dynamic().get(key.object_key())?.map(Into::into))
    }

    /// The object with this primary key.
    pub fn find<T: Keyed>(&self, primary_key: Primary<'_, T>) -> Result<Option<T::Ref<'_>>> {
        Ok(self.dynamic().find(T::CLASS, primary_value::<T>(primary_key))?.map(Into::into))
    }
}

impl Transaction<'_> {
    /// Adds an object. Fails if there is one with the same primary key.
    pub fn insert<T: Entity>(&mut self, object: &T) -> Result<Key<T>> {
        let mut new = object.create(self.dynamic_mut())?;
        object.store(&mut new)?;
        Ok(Key::new(new.key()))
    }

    /// Adds an object, or sets all fields of the one with the same primary key.
    pub fn put<T: Keyed>(&mut self, object: &T) -> Result<Key<T>> {
        let key = primary_value::<T>(object.primary().as_write());
        let (mut stored, _) = self.dynamic_mut().find_or_create(T::CLASS, key)?;
        object.store(&mut stored)?;
        Ok(Key::new(stored.key()))
    }

    /// The object with this key for changes, if it still exists.
    pub fn get_mut<T: Entity>(&mut self, key: Key<T>) -> Result<Option<T::Mut<'_>>> {
        Ok(self.dynamic_mut().get_mut(key.object_key())?.map(Into::into))
    }

    /// The object with this primary key, for changes.
    pub fn find_mut<T: Keyed>(&mut self, primary_key: Primary<'_, T>) -> Result<Option<T::Mut<'_>>> {
        Ok(self.dynamic_mut().find_mut(T::CLASS, primary_value::<T>(primary_key))?.map(Into::into))
    }

    /// Deletes an object. False if it did not exist any more.
    pub fn delete<T: Entity>(&mut self, key: Key<T>) -> Result<bool> {
        self.dynamic_mut().delete(key.object_key())
    }

    /// Deletes the objects that have the condition. Returns how many there were.
    pub fn delete_where<T: Entity, C: Into<Condition>>(
        &mut self,
        condition: impl FnOnce(T::Fields) -> C,
    ) -> Result<usize> {
        let condition = condition(T::fields("")).into();
        let (mut text, mut arguments) = (String::new(), Vec::new());
        condition.write(&mut text, &mut arguments)?;
        self.dynamic_mut().delete_where(T::CLASS, &text, &arguments)
    }

    /// Deletes all objects of a model.
    pub fn delete_all<T: Entity>(&mut self) -> Result<()> {
        self.dynamic_mut().delete_all(T::CLASS)
    }
}

/// A query for objects of a model. [`run`](Self::run) finds them.
#[must_use]
pub struct Query<'a, T> {
    view: &'a View,
    condition: Option<Condition>,
    order: Option<Order>,
    distinct: Vec<Path>,
    limit: Option<usize>,
    model: PhantomData<fn() -> T>,
}

impl<'a, T: Entity> Query<'a, T> {
    /// Only finds objects with the condition. If this is called several times, they have all of the conditions.
    pub fn filter<C: Into<Condition>>(mut self, condition: impl FnOnce(T::Fields) -> C) -> Self {
        let new = condition(T::fields("")).into();
        self.condition = Some(match self.condition {
            Some(condition) => condition & new,
            None => new,
        });
        self
    }

    /// The order of the objects: `|note| note.pinned.desc().then(note.title.asc())`. Without one it is that of the file.
    pub fn sort(mut self, order: impl FnOnce(T::Fields) -> Order) -> Self {
        self.order = Some(order(T::fields("")));
        self
    }

    /// Only finds the first object for each value of a field. If this is called several times, all of these fields count together.
    pub fn distinct<F: Comparable>(mut self, column: impl FnOnce(T::Fields) -> Column<F>) -> Self {
        self.distinct.push(column(T::fields("")).into_path());
        self
    }

    /// Finds no more objects than this.
    pub fn limit(mut self, count: usize) -> Self {
        self.limit = Some(count);
        self
    }

    pub fn run(self) -> Result<Results<'a, T>> {
        let (mut text, mut arguments) = (String::new(), Vec::new());
        match &self.condition {
            Some(condition) => condition.write(&mut text, &mut arguments)?,
            None => text.push_str("TRUEPREDICATE"),
        }
        if let Some(order) = &self.order {
            order.write(&mut text, &mut arguments);
        }
        for (index, path) in self.distinct.iter().enumerate() {
            text.push_str(if index == 0 { " DISTINCT(" } else { ", " });
            path.write(&mut text, &mut arguments);
        }
        if !self.distinct.is_empty() {
            text.push(')');
        }
        if let Some(limit) = self.limit {
            text += &format!(" LIMIT({limit})");
        }
        self.view.dynamic().query(T::CLASS, &text, &arguments).map(Results::new)
    }

    /// The first object that the query finds.
    pub fn first(self) -> Result<Option<T::Ref<'a>>> {
        self.run()?.first()
    }

    /// How many objects the query finds.
    pub fn len(self) -> Result<usize> {
        self.run()?.len()
    }

    /// Whether the query finds nothing.
    pub fn is_empty(self) -> Result<bool> {
        self.run()?.is_empty()
    }

    /// Copies what the query finds out of the database.
    pub fn load(self) -> Result<Vec<T>> {
        self.run()?.load()
    }
}

/// The objects that a query found, for reading. The query runs when something asks for them.
pub struct Results<'a, T> {
    inner: dynamic::Results<'a>,
    model: PhantomData<fn() -> T>,
}

impl<'a, T: Entity> Results<'a, T> {
    fn new(inner: dynamic::Results<'a>) -> Self {
        Results { inner, model: PhantomData }
    }

    pub fn len(&self) -> Result<usize> {
        self.inner.len()
    }

    pub fn is_empty(&self) -> Result<bool> {
        self.inner.is_empty()
    }

    /// The object at `index`. Fails if there is none.
    pub fn get(&self, index: usize) -> Result<T::Ref<'a>> {
        self.inner.get(index).map(Into::into)
    }

    pub fn first(&self) -> Result<Option<T::Ref<'a>>> {
        Ok(self.inner.first()?.map(Into::into))
    }

    pub fn iter(&self) -> Iter<'_, 'a, T> {
        Iter { inner: self.inner.iter(), model: PhantomData }
    }

    /// Copies the objects out of the database.
    pub fn load(&self) -> Result<Vec<T>> {
        self.iter().map(|object| T::load(object?)).collect()
    }

    /// Finds what changes in the results: which objects come, go or change. A change in an object that a link of these objects
    /// leads to counts too, up to four links away.
    pub fn watch(&self) -> Result<Watch<Changes>> {
        self.inner.watch()
    }

    /// The smallest value of a field. `None` if there is none.
    pub fn min<F: Ordered>(&self, column: impl FnOnce(T::Fields) -> Column<F>) -> Result<Option<F::Value>> {
        load_scalar(self.inner.min(&name::<T, F>(column)?)?)
    }

    /// The largest value of a field. `None` if there is none.
    pub fn max<F: Ordered>(&self, column: impl FnOnce(T::Fields) -> Column<F>) -> Result<Option<F::Value>> {
        load_scalar(self.inner.max(&name::<T, F>(column)?)?)
    }

    /// The sum of a field. It is 0 if there are no values.
    pub fn sum<F: Number>(&self, column: impl FnOnce(T::Fields) -> Column<F>) -> Result<F::Sum> {
        <F::Sum as Element>::load(read_scalar::<F::Sum>(self.inner.sum(&name::<T, F>(column)?)?)?)
    }

    /// The average of a field. `None` if there are no values.
    pub fn average<F: Number>(&self, column: impl FnOnce(T::Fields) -> Column<F>) -> Result<Option<F::Average>> {
        load_scalar(self.inner.average(&name::<T, F>(column)?)?)
    }
}

fn load_scalar<T: Scalar>(value: Option<Value>) -> Result<Option<T>> {
    value.map(|value| T::load(read_scalar::<T>(value)?)).transpose()
}

/// The name of a field.
fn name<T: Model, F>(column: impl FnOnce(T::Fields) -> Column<F>) -> Result<String> {
    column(T::fields("")).into_name()
}

/// The objects of [`Results`]. An error is the last one.
pub struct Iter<'r, 'a, T> {
    inner: crate::api::Iter<'r, dynamic::Results<'a>, Object<'a>>,
    model: PhantomData<fn() -> T>,
}

impl<'a, T: Model> Iterator for Iter<'_, 'a, T> {
    type Item = Result<T::Ref<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.inner.next()?.map(Into::into))
    }
}

impl<'r, 'a, T: Entity> IntoIterator for &'r Results<'a, T> {
    type Item = Result<T::Ref<'a>>;
    type IntoIter = Iter<'r, 'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
