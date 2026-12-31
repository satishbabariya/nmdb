//! What `#[derive(Model)]` makes.

use core::any::TypeId;

use super::field::Scalar;
use crate::api::{Class, DynamicMut, Object, ObjectMut, Result};

/// A struct whose values are objects in the database. `#[derive(Model)]` implements it.
#[diagnostic::on_unimplemented(message = "`{Self}` is not a model", note = "`#[derive(Model)]` makes one of a struct")]
pub trait Model: Sized + 'static {
    /// The name of the class in the file.
    const CLASS: &'static str;
    /// An object in the database, for reading. It has a function for each field.
    type Ref<'a>: From<Object<'a>>;
    /// An object in the database, for changes.
    type Mut<'a>: From<ObjectMut<'a>>;
    /// The fields for conditions: a struct with a [`Column`](super::Column) for each.
    type Fields;

    #[doc(hidden)]
    fn class(models: &mut Models) -> Class;
    #[doc(hidden)]
    fn fields(prefix: &str) -> Self::Fields;
    /// Copies an object out of the database.
    fn load(object: Self::Ref<'_>) -> Result<Self>;
    /// Sets all fields but the primary key.
    #[doc(hidden)]
    fn store(&self, object: &mut ObjectMut<'_>) -> Result<()>;
}

/// A [`Model`] whose objects exist by themselves.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a model whose objects exist by themselves",
    note = "one with `#[model(embedded)]` is always a part of another object"
)]
pub trait Entity: Model {
    #[doc(hidden)]
    fn create<'t>(&self, transaction: DynamicMut<'t>) -> Result<ObjectMut<'t>>;
}

/// A [`Model`] with `#[model(embedded)]`: its objects are parts of others, and are deleted with them.
pub trait Embedded: Model {}

/// An [`Entity`] with a field that has `#[key]`: the primary key, which another object with the same value cannot have.
#[diagnostic::on_unimplemented(
    message = "`{Self}` has no primary key",
    note = "put `#[key]` before the field that finds an object"
)]
pub trait Keyed: Entity {
    type Primary: Scalar;

    #[doc(hidden)]
    fn primary(&self) -> &Self::Primary;
}

/// The classes of models.
#[derive(Clone, Debug, Default)]
pub struct Models {
    known: Vec<TypeId>,
    pub(in crate::api) classes: Vec<Class>,
}

impl Models {
    /// Adds a model and those that its fields need.
    pub fn add<T: Model>(&mut self) {
        // The model is known before its fields are, because they can have links to it.
        if !self.known.contains(&TypeId::of::<T>()) {
            self.known.push(TypeId::of::<T>());
            let class = T::class(self);
            self.classes.push(class);
        }
    }
}
