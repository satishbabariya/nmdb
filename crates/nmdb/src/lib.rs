//! nmdb is a database in one file, for the objects of a program. A struct is a class of objects, and a closure is a condition of a query:
//!
//! ```
//! use nmdb::{Config, Key, Model};
//!
//! #[derive(Model)]
//! struct Person {
//!     #[key]
//!     id: i64,
//!     #[index]
//!     name: String,
//!     age: Option<i64>,
//!     friends: Vec<Key<Person>>,
//! }
//!
//! # fn main() -> nmdb::Result<()> {
//! # let directory = std::env::temp_dir().join(format!("nmdb-doc-{}", std::process::id()));
//! # std::fs::create_dir_all(&directory).unwrap();
//! # let path = directory.join("people.nmdb");
//! let mut database = Config::new(path).model::<Person>().open()?;
//!
//! database.write(|tx| {
//!     let ada = tx.insert(&Person { id: 1, name: "Ada".into(), age: Some(36), friends: vec![] })?;
//!     let alan = tx.insert(&Person { id: 2, name: "Alan".into(), age: None, friends: vec![ada] })?;
//!     if let Some(mut ada) = tx.get_mut(ada)? {
//!         ada.set_age(Some(37))?.friends_mut()?.push(alan)?;
//!     }
//!     nmdb::Result::Ok(())
//! })?;
//!
//! let found = database.query::<Person>().filter(|p| p.name.starts_with("A") & p.age.gt(30)).sort(|p| p.name.asc()).run()?;
//! for person in &found {
//!     let person = person?;
//!     println!("{} has {} friends", person.name()?, person.friends()?.len()?);
//! }
//! # assert_eq!(found.len()?, 1);
//! # drop(database);
//! # std::fs::remove_dir_all(directory).unwrap();
//! # Ok(())
//! # }
//! ```
//!
//! A mistake in a name or a type is an error of the compiler. [`Model`](derive@Model) has all that a struct can have.
//!
//! What reads a database borrows it, and what changes it needs it alone. So the compiler rules out what other SDKs check when the
//! program runs: an object that is used after a write that could have deleted it, or a text that is not in the file any more. A
//! [`Key`] borrows nothing: it is the link to an object, and what a program keeps to find the object again.
//!
//! # Reading
//!
//! An object in the database is not a copy. `person.name()?` is the text in the file, as a `&str`, and nothing else is read. `load`
//! makes a copy of the object, as a value of the struct:
//!
//! ```no_run
//! # use nmdb::{Database, Key, Model};
//! # #[derive(Model)]
//! # struct Person { #[key] id: i64, name: String, age: Option<i64>, best: Option<Key<Person>>, friends: Vec<Key<Person>> }
//! # fn f(database: &Database, key: Key<Person>) -> nmdb::Result<()> {
//! let ada = database.find::<Person>(1)?;         // by the primary key
//! let same = database.get(key)?;                 // by a key of the program
//! let people: Vec<Person> = database.query::<Person>().filter(|p| p.age.is_none()).limit(10).load()?;
//! let oldest = database.all::<Person>()?.max(|p| p.age)?;
//! # Ok(())
//! # }
//! ```
//!
//! # Conditions
//!
//! `&`, `|` and `!` join conditions. A condition can follow links and look into collections:
//!
//! ```no_run
//! # use nmdb::{Database, Key, Model};
//! # #[derive(Model)]
//! # struct Person { #[key] id: i64, name: String, age: Option<i64>, best: Option<Key<Person>>, friends: Vec<Key<Person>> }
//! # fn f(database: &Database, name: &str) -> nmdb::Result<()> {
//! let people = database.query::<Person>();
//! let people = people.filter(|p| p.best.linked().name.eq(name));
//! let people = people.filter(|p| p.friends.any_is(|friend| friend.age.lt(20) & !friend.name.ignore_case().contains("x")));
//! let people = people.filter(|p| p.friends.count().gt(3) | p.age.one_of([18, 21]));
//! # people.run()?;
//! # Ok(())
//! # }
//! ```
//!
//! A program can put a condition together from parts, and [`Condition::raw`] takes one as a text for what has no function.
//!
//! # What changed
//!
//! A program that shows data can ask for what changed since the last time. The changes of other threads and processes are in it too:
//!
//! ```no_run
//! # use nmdb::{Database, Model};
//! # #[derive(Model)]
//! # struct Person { name: String }
//! # fn f(database: &mut Database) -> nmdb::Result<()> {
//! let mut watch = database.query::<Person>().sort(|p| p.name.asc()).run()?.watch()?;
//! database.changed().wait(std::time::Duration::from_secs(60))?; // or `database.changed().await?`
//! database.refresh()?;
//! for changes in watch.changes() {
//!     println!("new rows: {:?}, rows that are gone: {:?}", changes.insertions, changes.deletions);
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # When the structs change
//!
//! If a field is added, goes away or gets another type, open the database with a higher version. Fields with the same name and type keep their
//! values. A new one is `None`, zero or empty in the old objects, if a function does not give it a value:
//!
//! ```
//! # use nmdb::{Config, Model};
//! # let directory = std::env::temp_dir().join(format!("nmdb-doc-version-{}", std::process::id()));
//! # std::fs::create_dir_all(&directory).unwrap();
//! # let path = directory.join("people.nmdb");
//! # {
//! # #[derive(Model)]
//! # struct Person { #[key] id: i64, first: String, last: String }
//! # let mut database = Config::new(&path).model::<Person>().open()?;
//! # database.write(|tx| tx.put(&Person { id: 1, first: "Ada".into(), last: "Lovelace".into() }).map(|_| ()))?;
//! # }
//! #[derive(Model)]
//! struct Person {
//!     #[key]
//!     id: i64,
//!     name: String, // was `first` and `last` in the version before
//! }
//!
//! let database = Config::new(&path).model::<Person>().schema_version(1).migration(|old, new| {
//!     for person in &old.dynamic().all("Person")? {
//!         let person = person?;
//!         let name = format!("{} {}", person.get::<&str>("first")?, person.get::<&str>("last")?);
//!         if let Some(mut person) = new.find_mut::<Person>(person.get("id")?)? {
//!             person.set_name(&name)?;
//!         }
//!     }
//!     Ok(())
//! }).open()?;
//! # assert_eq!(database.find::<Person>(1)?.unwrap().name()?, "Ada Lovelace");
//! # drop(database);
//! # std::fs::remove_dir_all(directory).unwrap();
//! # nmdb::Result::Ok(())
//! ```
//!
//! [`Migration::rename_property`] is for a field that only got another name.
//!
//! # Encryption
//!
//! [`Config::encryption_key`] encrypts the file with a key of 64 bytes, which every program that opens it needs. Make it of random bytes, and keep
//! it where the system keeps secrets. Without the key, nobody can read the file, and nmdb has no way to get it back.
//!
//! # Files
//!
//! Next to `people.nmdb`, nmdb makes `people.nmdb.lock`, `people.nmdb.note` and the folder `people.nmdb.management`, with which programs wait for each
//! other. They have no data, but must stay there while a program has the database open. For a backup, [`Database::write_copy`] makes a copy of the
//! database, also while others use it.
//!
//! # Errors
//!
//! An [`Error`] has a kind, so that a program can decide what to do:
//!
//! ```no_run
//! # fn f(config: nmdb::Config) -> nmdb::Result<()> {
//! match config.open() {
//!     Ok(database) => println!("version {}", database.schema_version()),
//!     Err(error) if error.kind() == nmdb::ErrorKind::WrongKey => println!("This is not the key of the file."),
//!     Err(error) => return Err(error),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Without structs
//!
//! [`View::dynamic`] and [`Transaction::dynamic_mut`] find classes and properties by their names. A migration reads the old version of
//! the objects like this, and a tool can read any file.
//!
//! nmdb reads and writes the files of Realm, but is an independent project.

#![forbid(unsafe_code)]

pub use nmdb_core::api::typed::*;
pub use nmdb_core::api::{
    Changed, Changes, Config, Database, Decimal, Error, ErrorKind, Frozen, KeyChanges, Migration, ObjectChanges,
    Result, Transaction, View, Watch, with_time_limit,
};
/// Makes a class of objects of a struct.
///
/// ```
/// use std::collections::{BTreeMap, BTreeSet};
/// use std::time::SystemTime;
/// use nmdb::{Key, Model};
///
/// #[derive(Model)]
/// struct Note {
///     /// The primary key: another object with the same value cannot exist.
///     #[key]
///     id: i64,
///     /// Has an index for the words of the text.
///     #[full_text]
///     body: String,
///     /// Has an index for equal values.
///     #[index]
///     is_pinned: bool,
///     /// Can be missing.
///     deleted: Option<SystemTime>,
///     /// A link to an object, which is `None` when the object is deleted.
///     author: Option<Key<Author>>,
///     /// Links to many objects. One that is deleted is gone from here.
///     tags: BTreeSet<Key<Tag>>,
///     /// Parts of the object.
///     attachments: Vec<Attachment>,
///     details: BTreeMap<String, String>,
/// }
///
/// #[derive(Model)]
/// struct Author {
///     name: String,
/// }
///
/// /// A model or a field can have another name in the file.
/// #[derive(Model)]
/// #[name = "Label"]
/// struct Tag {
///     #[key]
///     #[name = "title"]
///     name: String,
/// }
///
/// /// It is a part of another object, and is deleted with it.
/// #[derive(Model)]
/// #[model(embedded)]
/// struct Attachment {
///     name: String,
///     data: Vec<u8>,
/// }
/// ```
///
/// The values are `i64`, `i32`, `i16`, `u32`, `u16`, `bool`, `f64`, `f32`, `String`, `Vec<u8>`, [`SystemTime`](std::time::SystemTime),
/// [`Decimal`], `[u8; 16]` for a UUID and `[u8; 12]` for an object id. A text or a `Vec<u8>` has less than 16 MiB.
///
/// For a struct `Note` this makes `NoteRef` and `NoteMut`, which are an object in the database for reading and for changes, and
/// `NoteFields` for conditions. They have a function or a field for each field of the struct, which only the code can use that can use
/// the field.
pub use nmdb_macros::Model;

/// Objects without structs of the program: classes and properties are found by their names. See [`View::dynamic`].
pub mod dynamic {
    pub use nmdb_core::api::{
        name_in_queries, Class, Dictionary, DictionaryMut, Dynamic, DynamicMut, FromValue, Iter, List, ListMut, Object, ObjectKey,
        ObjectMut, Property, Results, Set, SetMut, Type, Value,
    };
}

/// For the code that the macro makes.
#[doc(hidden)]
pub mod __private {
    pub use nmdb_core::api::typed::*;
    pub use nmdb_core::api::{Class, DynamicMut, Object, ObjectMut, Result};
}

/// What the compiler must reject.
///
/// Results that are used after the database went to another version:
/// ```compile_fail,E0502
/// fn f(database: &mut nmdb::Database) -> nmdb::Result<()> {
///     let all = database.dynamic().all("Person")?;
///     database.refresh()?;
///     all.len()?;
///     Ok(())
/// }
/// ```
/// An object that is used after it could have been deleted:
/// ```compile_fail,E0502
/// fn f(tx: &mut nmdb::Transaction) -> nmdb::Result<()> {
///     let person = tx.dynamic().find("Person", 1)?.unwrap();
///     tx.dynamic_mut().delete_all("Person")?;
///     person.get::<&str>("name")?;
///     Ok(())
/// }
/// ```
/// A text that is used after its property has changed:
/// ```compile_fail,E0502
/// fn f(person: &mut nmdb::dynamic::ObjectMut) -> nmdb::Result<usize> {
///     let name: &str = person.get("name")?;
///     person.set("name", "Grace")?;
///     Ok(name.len())
/// }
/// ```
/// A text that leaves the transaction:
/// ```compile_fail
/// fn f(database: &mut nmdb::Database) -> nmdb::Result<&str> {
///     database.write(|tx| tx.dynamic().find("Person", 1)?.unwrap().get("name"))
/// }
/// ```
/// Two objects that can change at the same time:
/// ```compile_fail,E0499
/// fn f(tx: &mut nmdb::Transaction) -> nmdb::Result<()> {
///     let mut a = tx.dynamic_mut().create("Animal")?;
///     let mut b = tx.dynamic_mut().create("Animal")?;
///     a.set("name", "Cat")?;
///     b.set("name", "Dog")?;
///     Ok(())
/// }
/// ```
/// A database that changes while something waits for the next version:
/// ```compile_fail,E0502
/// fn f(database: &mut nmdb::Database) -> nmdb::Result<bool> {
///     let changed = database.changed();
///     database.refresh()?;
///     changed.wait(std::time::Duration::MAX)
/// }
/// ```
/// A list in a dictionary that is used after another change to the dictionary:
/// ```compile_fail,E0499
/// fn f(content: &mut nmdb::dynamic::DictionaryMut) -> nmdb::Result<()> {
///     let mut authors = content.insert_list("authors")?;
///     content.clear()?;
///     authors.push("Ada")
/// }
/// ```
/// A database that goes to another thread:
/// ```compile_fail,E0277
/// fn f<T: Send>() {}
/// f::<nmdb::Database>();
/// ```
/// An object of a frozen database that goes to another thread:
/// ```compile_fail,E0277
/// fn f<T: Send>() {}
/// f::<nmdb::Frozen>();
/// f::<nmdb::dynamic::Object>();
/// ```
/// A watch that goes to another thread:
/// ```compile_fail,E0277
/// fn f<T: Send>() {}
/// f::<nmdb::Watch<nmdb::Changes>>();
/// ```
/// Results in another thread:
/// ```compile_fail,E0277
/// fn f<T: Sync>() {}
/// f::<nmdb::dynamic::Results>();
/// ```
/// A link that is never missing:
/// ```compile_fail,E0277
/// #[derive(nmdb::Model)]
/// struct Person {
///     best: nmdb::Key<Person>,
/// }
/// ```
/// A condition with a value of another type:
/// ```compile_fail,E0308
/// #[derive(nmdb::Model)]
/// struct Person {
///     name: String,
/// }
/// fn f(database: &nmdb::Database) -> nmdb::Result<usize> {
///     database.query::<Person>().filter(|p| p.name.eq(5)).len()
/// }
/// ```
/// Finding an object of a model without a key:
/// ```compile_fail,E0277
/// #[derive(nmdb::Model)]
/// struct Person {
///     name: String,
/// }
/// fn f(database: &nmdb::Database) -> nmdb::Result<bool> {
///     Ok(database.find::<Person>("Ada")?.is_some())
/// }
/// ```
/// A primary key that changes:
/// ```compile_fail,E0599
/// #[derive(nmdb::Model)]
/// struct Person {
///     #[key]
///     id: i64,
/// }
/// fn f(person: &mut PersonMut) -> nmdb::Result<()> {
///     person.set_id(5)?;
///     Ok(())
/// }
/// ```
/// An object of a model that is used after a write:
/// ```compile_fail,E0502
/// #[derive(nmdb::Model)]
/// struct Person {
///     name: String,
/// }
/// fn f(database: &mut nmdb::Database, key: nmdb::Key<Person>) -> nmdb::Result<()> {
///     let person = database.get(key)?.unwrap();
///     database.write(|tx| tx.delete(key))?;
///     person.name()?;
///     Ok(())
/// }
/// ```
#[cfg(doctest)]
struct Rejected;

#[doc = include_str!("../README.md")]
#[cfg(doctest)]
struct Readme;
