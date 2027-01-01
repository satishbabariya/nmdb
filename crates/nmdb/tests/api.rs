//! The API, as a program uses it.

use std::future::Future;
use std::path::PathBuf;
use std::pin::pin;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::task::{Context, Wake, Waker};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nmdb::dynamic::{Class, FromValue, Property, Type, Value};
use nmdb::{Config, Database, Error, ErrorKind, Result};

/// A new path for a database. The directory is deleted at the end.
struct Directory(PathBuf);

impl Directory {
    fn new(test: &str) -> Self {
        let path = match cfg!(target_os = "wasi") {
            // There is no process with a number, and no directory that the system chose.
            true => PathBuf::from(format!("/tmp/nmdb-api-{test}")),
            false => std::env::temp_dir().join(format!("nmdb-api-{}-{test}", std::process::id())),
        };
        std::fs::create_dir_all(&path).unwrap();
        Directory(path)
    }

    fn config(&self) -> Config {
        Config::new(self.0.join("test.nmdb"))
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn person() -> Class {
    Class::new("Person")
        .primary_key("id", Type::Int)
        .property(Property::new("name", Type::String).indexed())
        .property(Property::new("age", Type::Int).optional())
        .property(Property::new("best", Type::Link("Person".into())))
        .property(Property::new("friends", Type::Link("Person".into())).list())
        .property(Property::new("notes", Type::String).list())
}

/// Ada (36), Grace (85) and Alan, who has no age.
fn people(directory: &Directory) -> Database {
    let mut database = directory.config().class(person()).open().unwrap();
    database
        .write(|tx| {
            for (id, name, age) in [(1, "Ada", Some(36)), (2, "Grace", Some(85)), (3, "Alan", None)] {
                tx.dynamic_mut().create_with_key("Person", id)?.set("name", name)?.set("age", age)?;
            }
            Ok::<_, Error>(())
        })
        .unwrap();
    database
}

fn names(database: &Database, query: &str, arguments: &[Value]) -> Result<Vec<String>> {
    database.dynamic().query("Person", query, arguments)?.iter().map(|person| person?.get("name")).collect()
}

#[test]
fn objects_are_in_the_file() -> Result<()> {
    let directory = Directory::new("file");
    drop(people(&directory));

    let database = directory.config().open()?;
    assert_eq!(database.dynamic().classes(), ["Person"]);
    assert_eq!(database.dynamic().all("Person")?.len()?, 3);
    let ada = database.dynamic().find("Person", 1)?.unwrap();
    assert_eq!(ada.get::<&str>("name")?, "Ada");
    assert_eq!(ada.get::<Option<i64>>("age")?, Some(36));
    assert_eq!(database.dynamic().find("Person", 3)?.unwrap().get::<Option<i64>>("age")?, None);
    assert!(database.dynamic().find("Person", 4)?.is_none());
    assert!(database.dynamic().find("Person", "Ada")?.is_none());
    Ok(())
}

#[test]
fn queries() -> Result<()> {
    let directory = Directory::new("queries");
    let database = people(&directory);
    assert_eq!(names(&database, "TRUEPREDICATE SORT(name DESC)", &[])?, ["Grace", "Alan", "Ada"]);
    assert_eq!(names(&database, "name BEGINSWITH $0 && age > $1", &["A".into(), 30.into()])?, ["Ada"]);
    assert_eq!(names(&database, "age == $0", &[Value::Null])?, ["Alan"]);
    assert!(database.dynamic().query("Person", "name ==", &[]).is_err());
    assert!(database.dynamic().query("Person", "name == $0", &[]).is_err());
    assert!(database.dynamic().query("Animal", "TRUEPREDICATE", &[]).is_err());
    assert!(database.dynamic().all("Person")?.get(3).is_err());
    assert_eq!(database.dynamic().query("Person", "age > 100", &[])?.first()?.map(|person| person.key()), None);
    Ok(())
}

#[test]
fn links_and_lists() -> Result<()> {
    let directory = Directory::new("links");
    let mut database = people(&directory);
    let grace = database.dynamic().find("Person", 2)?.unwrap().key();
    let alan = database.dynamic().find("Person", 3)?.unwrap().key();
    let ada = database.dynamic().find("Person", 1)?.unwrap().key();
    database.write(|tx| {
        let mut ada = tx.dynamic_mut().get_mut(ada)?.unwrap();
        ada.set("best", grace)?;
        let mut friends = ada.list("friends")?;
        friends.push(alan)?;
        friends.insert(0, grace)?;
        assert!(friends.push("Grace").is_err());
        assert!(friends.insert(3, grace).is_err());
        let mut notes = ada.list("notes")?;
        notes.push("one")?;
        notes.push("two")?;
        notes.set(0, "three")?;
        assert_eq!(notes.view().get::<&str>(0)?, "three");
        notes.remove(1)?;
        assert!(notes.remove(1).is_err());
        assert!(notes.push(Value::Null).is_err());
        Ok::<_, Error>(())
    })?;

    let person = database.dynamic().get(ada)?.unwrap();
    assert_eq!(person.linked("best")?.unwrap().get::<&str>("name")?, "Grace");
    assert_eq!(person.get::<Value>("best")?, Value::Link(grace));
    assert_eq!(person.list("friends")?.iter().collect::<Result<Vec<nmdb::dynamic::ObjectKey>>>()?, [grace, alan]);
    assert_eq!(person.list("notes")?.iter().collect::<Result<Vec<&str>>>()?, ["three"]);
    assert_eq!(names(&database, "ANY friends.name == 'Alan'", &[])?, ["Ada"]);
    assert_eq!(names(&database, "best == $0", &[grace.into()])?, ["Ada"]);

    // Links to a deleted object go away.
    database.write(|tx| tx.dynamic_mut().delete(grace))?;
    let person = database.dynamic().get(ada)?.unwrap();
    assert!(person.linked("best")?.is_none());
    assert_eq!(person.list("friends")?.len()?, 1);
    assert!(database.dynamic().get(grace)?.is_none());
    Ok(())
}

#[test]
fn sets_and_dictionaries() -> Result<()> {
    let directory = Directory::new("sets");
    let link = || Type::Link("Group".into());
    let group = Class::new("Group")
        .property(Property::new("tags", Type::String).set())
        .property(Property::new("others", link()).set())
        .property(Property::new("sizes", Type::Int).dictionary())
        .property(Property::new("named", link()).dictionary());
    let mut database = directory.config().class(group).open()?;
    let (a, b) = database.write(|tx| {
        let b = tx.dynamic_mut().create("Group")?.key();
        let mut a = tx.dynamic_mut().create("Group")?;
        let mut tags = a.set_of("tags")?;
        for tag in ["x", "z", "y"] {
            assert!(tags.insert(tag)?);
        }
        assert!(tags.remove("z")?);
        assert!(!tags.remove("z")?);
        assert!(tags.insert(5).is_err());
        assert!(tags.insert(Value::Null).is_err());
        assert!(!tags.view().contains(5)?);
        assert!(a.set_of("others")?.insert(b)?);
        let mut sizes = a.dictionary("sizes")?;
        assert!(sizes.insert("one", 1)?);
        assert!(sizes.insert("two", 3)?);
        assert!(!sizes.insert("two", 2)?);
        assert!(sizes.insert("three", 3)?);
        assert!(sizes.remove("three")?);
        assert!(!sizes.remove("three")?);
        assert!(sizes.insert("four", "4").is_err());
        assert!(sizes.insert("$four", 4).is_err());
        let mut named = a.dictionary("named")?;
        named.insert("b", b)?;
        named.insert("nobody", Value::Null)?;
        assert!(a.list("tags").is_err());
        assert!(a.set_of("sizes").is_err());
        assert!(a.dictionary("tags").is_err());
        assert!(a.get::<Value>("tags").is_err());
        Ok::<_, Error>((a.key(), b))
    })?;

    let group = database.dynamic().get(a)?.unwrap();
    assert_eq!(group.set_of("tags")?.iter().collect::<Result<Vec<&str>>>()?, ["x", "y"]);
    assert_eq!(group.set_of("others")?.iter().collect::<Result<Vec<nmdb::dynamic::ObjectKey>>>()?, [b]);
    let mut sizes = group.dictionary("sizes")?.iter().collect::<Result<Vec<(&str, i64)>>>()?;
    sizes.sort();
    assert_eq!(sizes, [("one", 1), ("two", 2)]);
    assert!(group.dictionary("sizes")?.contains_key("one")?);
    let named = group.dictionary("named")?;
    assert_eq!(named.get::<nmdb::dynamic::ObjectKey>("b")?, Some(b));
    assert_eq!(named.get::<Option<nmdb::dynamic::ObjectKey>>("nobody")?, Some(None));
    assert_eq!(database.dynamic().query("Group", "tags == 'y' && sizes['two'] == 2", &[])?.len()?, 1);

    database.write(|tx| {
        let mut group = tx.dynamic_mut().get_mut(a)?.unwrap();
        group.set_of("tags")?.clear()?;
        group.dictionary("sizes")?.clear()?;
        assert!(group.view().set_of("tags")?.is_empty()?);
        assert!(group.view().dictionary("sizes")?.is_empty()?);
        Ok(())
    })
}

#[test]
fn embedded_objects() -> Result<()> {
    let directory = Directory::new("embedded");
    let address = || Type::Link("Address".into());
    let company = Class::new("Company")
        .property(Property::new("main", address()))
        .property(Property::new("others", address()).list())
        .property(Property::new("named", address()).dictionary())
        .property(Property::new("parent", Type::Link("Company".into())))
        .property(Property::new("parts", Type::Link("Company".into())).list());
    let class = Class::new("Address").embedded().property(Property::new("city", Type::String));
    let mut database = directory.config().class(company).class(class).open()?;
    let key = database.write(|tx| {
        assert!(tx.dynamic_mut().create("Address").is_err());
        let mut company = tx.dynamic_mut().create("Company")?;
        company.create_embedded("main")?.set("city", "Paris")?;
        company.create_embedded("main")?.set("city", "London")?;
        let mut others = company.list("others")?;
        others.push_embedded()?.set("city", "Paris")?;
        others.object(0)?.set("city", "Rome")?;
        assert!(others.object(1).is_err());
        others.insert_embedded(0)?.set("city", "Oslo")?;
        assert!(others.insert_embedded(3).is_err());
        company.dictionary("named")?.insert_embedded("home")?.set("city", "Bern")?;
        assert!(company.dictionary("named")?.insert_embedded("$home").is_err());
        assert!(company.create_embedded("parent").is_err());
        assert!(company.create_embedded("others").is_err());
        assert!(company.list("parts")?.push_embedded().is_err());
        Ok::<_, Error>(company.key())
    })?;
    let company = database.dynamic().get(key)?.unwrap();
    assert_eq!(company.linked("main")?.unwrap().get::<&str>("city")?, "London");
    let others = company.list("others")?;
    assert_eq!((others.object(0)?.get("city")?, others.object(1)?.get("city")?), ("Oslo", "Rome"));
    assert!(others.object(2).is_err());
    let home = company.dictionary("named")?.get::<nmdb::dynamic::ObjectKey>("home")?.unwrap();
    assert_eq!(database.dynamic().get(home)?.unwrap().get::<&str>("city")?, "Bern");
    assert_eq!(database.dynamic().all("Address")?.len()?, 4);
    database.write(|tx| tx.dynamic_mut().delete(key))?;
    assert_eq!(database.dynamic().all("Address")?.len()?, 0);
    Ok(())
}

#[test]
fn migrations() -> Result<()> {
    let directory = Directory::new("migrations");
    drop(people(&directory));
    let new_person = || {
        Class::new("Person")
            .primary_key("id", Type::Int)
            .property(Property::new("full_name", Type::String))
            .property(Property::new("age", Type::Int).optional())
            .property(Property::new("age_text", Type::String).optional())
    };
    let config = || directory.config().class(new_person());
    // The classes changed, but the version did not.
    assert!(config().open().is_err());

    let fail = |_: &nmdb::View, new: &mut nmdb::Migration| {
        new.dynamic_mut().delete_all("Person")?;
        new.dynamic_mut().create("Animal").map(|_| ())
    };
    let error = config().schema_version(1).migration(fail).open().err().unwrap();
    assert_eq!(error.to_string(), "The database has no class \"Animal\"");

    let migrate = |old: &nmdb::View, new: &mut nmdb::Migration| {
        assert_eq!((old.schema_version(), new.schema_version()), (0, 1));
        new.rename_property("Person", "name", "full_name")?;
        assert!(new.rename_property("Person", "size", "full_name").is_err());
        for person in &old.dynamic().all("Person")? {
            let person = person?;
            let (mut new_person, is_new) = new.dynamic_mut().find_or_create("Person", person.get::<i64>("id")?)?;
            assert!(!is_new);
            assert_eq!(new_person.get::<&str>("full_name")?, person.get::<&str>("name")?);
            let age = person.get::<Option<i64>>("age")?.map(|age| age.to_string());
            new_person.set("age_text", age.as_ref())?;
        }
        new.dynamic_mut().create_with_key("Person", 4)?.set("full_name", "Barbara")?;
        Ok(())
    };
    let database = config().schema_version(1).migration(migrate).open()?;
    assert_eq!(database.schema_version(), 1);
    let ada = database.dynamic().find("Person", 1)?.unwrap();
    assert_eq!((ada.get("full_name")?, ada.get("age")?, ada.get("age_text")?), ("Ada", 36, "36"));
    assert_eq!(database.dynamic().find("Person", 3)?.unwrap().get::<Option<&str>>("age_text")?, None);
    assert_eq!(database.dynamic().find("Person", 4)?.unwrap().get::<&str>("full_name")?, "Barbara");
    drop(database);
    // It has happened already.
    let database = config().schema_version(1).migration(|_, _| panic!("a second migration")).open()?;
    assert_eq!(database.dynamic().all("Person")?.len()?, 4);
    Ok(())
}

#[test]
#[cfg_attr(target_os = "wasi", ignore = "it needs threads")]
fn frozen_databases() -> Result<()> {
    let directory = Directory::new("frozen");
    let mut database = people(&directory);
    let grace = database.dynamic().find("Person", 2)?.unwrap().key();
    database.write(|tx| {
        tx.dynamic_mut().get_mut(grace)?.unwrap().list("notes")?.push("a note")?;
        Ok::<_, Error>(())
    })?;
    let frozen = database.freeze()?;
    database.write(|tx| tx.dynamic_mut().delete_all("Person"))?;
    let read = || {
        for _ in 0..20 {
            assert_eq!(frozen.dynamic().all("Person").unwrap().len().unwrap(), 3);
            let ada =
                frozen.dynamic().query("Person", "name == 'Ada' SORT(age ASC)", &[]).unwrap().first().unwrap().unwrap();
            assert_eq!(ada.get::<i64>("age").unwrap(), 36);
            let grace = frozen.dynamic().get(grace).unwrap().unwrap();
            assert_eq!(grace.list("notes").unwrap().get::<&str>(0).unwrap(), "a note");
            assert_eq!(frozen.dynamic().find("Person", 3).unwrap().unwrap().get::<&str>("name").unwrap(), "Alan");
        }
    };
    std::thread::scope(|scope| {
        let threads: Vec<_> = (0..4).map(|_| scope.spawn(read)).collect();
        threads.into_iter().for_each(|thread| thread.join().unwrap());
    });
    drop(database);
    std::thread::spawn(move || assert_eq!(frozen.dynamic().all("Person").unwrap().len().unwrap(), 3)).join().unwrap();
    Ok(())
}

#[test]
fn decimal_numbers() {
    let number: nmdb::Decimal = "1.50".parse().unwrap();
    assert_eq!(number.to_string(), "1.50");
    assert_eq!(number, "1.5".parse().unwrap());
    assert_ne!(number, 1.into());
    assert!("nan".parse::<nmdb::Decimal>().is_ok());
    for text in ["", "a", "1.5.1", "1\05"] {
        assert!(text.parse::<nmdb::Decimal>().is_err(), "{text:?}");
    }
}

#[test]
fn a_failed_transaction_changes_nothing() -> Result<()> {
    let directory = Directory::new("rollback");
    let mut database = people(&directory);
    let result: Result<()> = database.write(|tx| {
        tx.dynamic_mut().delete_all("Person")?;
        assert!(tx.dynamic().all("Person")?.is_empty()?);
        tx.dynamic_mut().create_with_key("Person", 7)?.set("name", 5)?;
        Ok(())
    });
    assert!(result.is_err());
    assert_eq!(database.dynamic().all("Person")?.len()?, 3);

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        database.write(|tx| -> Result<()> {
            tx.dynamic_mut().delete_all("Person")?;
            panic!("in a transaction")
        })
    }));
    assert!(panicked.is_err());
    assert_eq!(database.dynamic().all("Person")?.len()?, 3);

    let mut transaction = database.begin()?;
    transaction.dynamic_mut().delete_all("Person")?;
    drop(transaction);
    assert_eq!(database.dynamic().all("Person")?.len()?, 3);
    Ok(())
}

#[test]
fn errors() -> Result<()> {
    let directory = Directory::new("errors");
    let mut database = people(&directory);
    let ada = database.dynamic().find("Person", 1)?.unwrap();
    assert!(ada.get::<i64>("name").is_err());
    assert!(ada.get::<i64>("size").is_err());
    assert!(ada.get::<Value>("notes").is_err());
    assert!(ada.list("name").is_err());
    database.write(|tx| {
        assert!(tx.dynamic_mut().create("Person").is_err());
        assert!(tx.dynamic_mut().create_with_key("Person", 1).is_err());
        assert!(tx.dynamic_mut().create_with_key("Person", "one").is_err());
        let (mut ada, is_new) = tx.dynamic_mut().find_or_create("Person", 1)?;
        assert!(!is_new);
        assert!(ada.set("name", Value::Null).is_err());
        assert!(ada.set("notes", "a").is_err());
        assert!(ada.set("id", 9).is_err());
        assert!(ada.add("id", 1).is_err());
        assert!(ada.add("name", 1).is_err());
        assert!(ada.add("notes", 1).is_err());
        ada.add("age", 1)?;
        assert_eq!(ada.get::<i64>("age")?, 37);
        Ok(())
    })
}

#[test]
fn kinds_of_errors() -> Result<()> {
    let directory = Directory::new("kinds");
    people(&directory).write(|tx| {
        assert_eq!(
            tx.dynamic_mut().create_with_key("Person", 1).err().map(|error| error.kind()),
            Some(ErrorKind::DuplicateKey)
        );
        Ok::<_, Error>(())
    })?;
    let refused = |config: Config| config.open().err().unwrap();

    let error = refused(Config::new(directory.0.join("nothing/test.nmdb")));
    assert_eq!(error.kind(), ErrorKind::FileNotFound);
    assert!(error.path().unwrap().starts_with(&directory.0));
    assert_eq!(error.os_error().unwrap().kind(), std::io::ErrorKind::NotFound);

    let secret = Config::new(directory.0.join("secret.nmdb"));
    secret.clone().encryption_key([1; 64]).open()?;
    assert_eq!(refused(secret.clone().encryption_key([2; 64])).kind(), ErrorKind::WrongKey);
    assert_eq!(refused(secret).kind(), ErrorKind::InvalidFile);
    assert_eq!(refused(directory.config().encryption_key([1; 64])).kind(), ErrorKind::WrongKey);

    // The error of a function of the program comes back as it was.
    let missing = refused(Config::new(directory.0.join("nothing/test.nmdb")));
    let same = missing.clone();
    let config = directory.config().class(Class::new("New")).schema_version(9).migration(move |_, _| Err(same.clone()));
    assert_eq!(refused(config), missing);
    Ok(())
}

#[test]
#[cfg_attr(target_os = "wasi", ignore = "it needs threads")]
fn versions() -> Result<()> {
    let directory = Directory::new("versions");
    let mut database = people(&directory);
    let path = directory.0.join("test.nmdb");
    std::thread::spawn(move || {
        let mut database = Config::new(path).open().unwrap();
        database.write(|tx| tx.dynamic_mut().delete_all("Person")).unwrap();
    })
    .join()
    .unwrap();
    // The other thread has changed the file, but not what this database shows.
    assert_eq!(names(&database, "name == 'Ada'", &[])?, ["Ada"]);
    assert!(database.refresh()?);
    assert!(!database.refresh()?);
    assert!(database.dynamic().all("Person")?.is_empty()?);
    Ok(())
}

/// The list of versions has to grow for these.
#[test]
fn many_versions_at_the_same_time() -> Result<()> {
    let directory = Directory::new("many-versions");
    let mut database = people(&directory);
    let mut frozen = Vec::new();
    for count in 0..150 {
        frozen.push(database.freeze()?);
        database.write(|tx| tx.dynamic_mut().create_with_key("Person", 100 + count).map(drop))?;
    }
    for (count, frozen) in frozen.iter().enumerate() {
        assert_eq!(frozen.dynamic().all("Person")?.len()?, 3 + count);
    }
    Ok(())
}

/// WebAssembly has no locks for files, so the second database could not know what the first does.
#[cfg(target_os = "wasi")]
#[test]
fn a_file_is_open_by_one_path() -> Result<()> {
    let directory = Directory::new("one-path");
    let mut database = people(&directory);
    let other = || Config::new(directory.0.join(".").join("test.nmdb")).class(person());
    assert!(other().open().is_err() && other().in_memory().open().is_err());
    database.write(|tx| tx.dynamic_mut().create_with_key("Person", 4).map(drop))?;
    drop(database);
    assert_eq!(other().open()?.dynamic().all("Person")?.len()?, 4);
    Ok(())
}

#[test]
fn values_of_every_type() -> Result<()> {
    let directory = Directory::new("types");
    let types = [
        ("int", Type::Int, Value::Int(i64::MIN)),
        ("bool", Type::Bool, Value::Bool(true)),
        ("float", Type::Float, Value::Float(1.5)),
        ("double", Type::Double, Value::Double(-0.25)),
        ("string", Type::String, Value::String("grüße 🎉")),
        ("binary", Type::Binary, Value::Binary(b"a\0b")),
        ("timestamp", Type::Timestamp, Value::Timestamp(-5, -999_999_999)),
        ("object_id", Type::ObjectId, Value::ObjectId([7; 12])),
        ("uuid", Type::Uuid, Value::Uuid([9; 16])),
        ("decimal", Type::Decimal, Value::Decimal("-12.50".parse()?)),
    ];
    let mut class = Class::new("Values").property(Property::new("any", Type::Any));
    for (name, value_type, _) in &types {
        class = class.property(Property::new(*name, value_type.clone()));
        class = class.property(Property::new(format!("{name}_optional"), value_type.clone()).optional());
        class = class.property(Property::new(format!("{name}_list"), value_type.clone()).optional().list());
        class = class.property(Property::new(format!("{name}_set"), value_type.clone()).optional().set());
        class = class.property(Property::new(format!("{name}_dictionary"), value_type.clone()).optional().dictionary());
    }
    for encryption_key in [None, Some([3; 64])] {
        let mut config =
            Config::new(directory.0.join(format!("{}.nmdb", encryption_key.is_some()))).class(class.clone());
        if let Some(key) = encryption_key {
            config = config.encryption_key(key);
        }
        let mut database = config.open()?;
        let key = database.write(|tx| {
            let mut object = tx.dynamic_mut().create("Values")?;
            for (name, _, value) in types.clone() {
                object.set(name, value)?.set(&format!("{name}_optional"), value)?;
                assert_eq!(object.get::<Value>(&format!("{name}_optional"))?, value);
                object.set(&format!("{name}_optional"), Value::Null)?;
                let mut list = object.list(&format!("{name}_list"))?;
                list.push(value)?;
                list.push(Value::Null)?;
                let mut set = object.set_of(&format!("{name}_set"))?;
                assert!(set.insert(value)?);
                assert!(!set.insert(value)?);
                assert!(set.view().contains(value)?);
                assert!(!set.view().contains(Value::Null)?);
                let mut dictionary = object.dictionary(&format!("{name}_dictionary"))?;
                assert!(dictionary.insert("a key", value)?);
                assert!(dictionary.insert("null", Value::Null)?);
                object.set("any", value)?;
                assert_eq!(object.get::<Value>("any")?, value);
            }
            Ok::<_, Error>(object.key())
        })?;
        let object = database.dynamic().get(key)?.unwrap();
        for (name, _, value) in types.clone() {
            assert_eq!(object.get::<Value>(name)?, value);
            assert_eq!(object.get::<Value>(&format!("{name}_optional"))?, Value::Null);
            let list = object.list(&format!("{name}_list"))?.iter().collect::<Result<Vec<Value>>>()?;
            assert_eq!(list, [value, Value::Null]);
            let set = object.set_of(&format!("{name}_set"))?.iter().collect::<Result<Vec<Value>>>()?;
            assert_eq!(set, [value]);
            let dictionary = object.dictionary(&format!("{name}_dictionary"))?;
            assert_eq!(dictionary.get::<Value>("a key")?, Some(value));
            assert_eq!(dictionary.get::<Value>("null")?, Some(Value::Null));
            assert_eq!(dictionary.get::<Value>("b")?, None);
            assert_eq!(dictionary.len()?, 2);
        }
    }
    Ok(())
}

#[test]
#[cfg_attr(target_os = "wasi", ignore = "it needs threads")]
fn watching() -> Result<()> {
    let directory = Directory::new("watching");
    let mut database = people(&directory);
    let mut by_name = database.dynamic().query("Person", "TRUEPREDICATE SORT(name ASC)", &[])?.watch()?;
    let mut ada = database.dynamic().find("Person", 1)?.unwrap().watch()?;
    let mut friends = database.dynamic().find("Person", 1)?.unwrap().list("friends")?.watch()?;
    assert!(by_name.changes().is_empty());

    // The first element has no changes.
    database.refresh()?;
    let [first] = &*by_name.changes() else { panic!() };
    assert!(first.is_empty());
    let [first] = &*ada.changes() else { panic!() };
    assert!(first.is_empty());
    friends.changes();
    database.refresh()?;
    assert!(by_name.changes().is_empty());

    let before = names(&database, "TRUEPREDICATE SORT(name ASC)", &[])?;
    // The changes of another thread and those of this one
    let path = directory.0.join("test.nmdb");
    std::thread::spawn(move || {
        let mut database = Config::new(path).open().unwrap();
        database.write(|tx| tx.dynamic_mut().create_with_key("Person", 100)?.set("name", "Aaron").map(drop)).unwrap();
    })
    .join()
    .unwrap();
    assert!(database.refresh()?);
    let [changes] = &*by_name.changes() else { panic!() };
    assert_eq!(changes.insertions, [0]);
    assert!(changes.deletions.is_empty() && changes.modifications.is_empty());

    database.write(|tx| {
        tx.dynamic_mut().find_or_create("Person", 1)?.0.set("age", 50)?.add("age", 1)?;
        Ok::<_, Error>(())
    })?;
    database.refresh()?;
    let position = before.iter().position(|name| name == "Ada").unwrap() + 1;
    let [changes] = &*by_name.changes() else { panic!() };
    assert_eq!((&*changes.modifications, &*changes.new_modifications), (&[position][..], &[position][..]));
    let [changes] = &*ada.changes() else { panic!() };
    assert_eq!(changes.properties, ["age"]);

    database.write(|tx| tx.dynamic_mut().delete_all("Person"))?;
    database.refresh()?;
    let [changes] = &*by_name.changes() else { panic!() };
    assert_eq!(changes.deletions.len(), before.len() + 1);
    assert!(ada.changes()[0].is_deleted);
    assert!(friends.changes().last().unwrap().is_deleted);
    Ok(())
}

#[test]
fn watching_collections() -> Result<()> {
    let directory = Directory::new("watching-collections");
    let class = Class::new("Shelf")
        .property(Property::new("set", Type::Int).set())
        .property(Property::new("dictionary", Type::Int).dictionary());
    let mut database = directory.config().class(class).open()?;
    let shelf = database.write(|tx| {
        let mut shelf = tx.dynamic_mut().create("Shelf")?;
        for (key, value) in [("a", 1), ("b", 2), ("c", 3)] {
            shelf.set_of("set")?.insert(value)?;
            shelf.dictionary("dictionary")?.insert(key, value)?;
        }
        Ok::<_, Error>(shelf.key())
    })?;
    let mut set = database.dynamic().get(shelf)?.unwrap().set_of("set")?.watch()?;
    let mut dictionary = database.dynamic().get(shelf)?.unwrap().dictionary("dictionary")?.watch()?;
    let unused = database.dynamic().get(shelf)?.unwrap().dictionary("dictionary")?.watch()?;
    database.refresh()?;
    drop(unused);
    assert!(set.changes()[0].is_empty() && dictionary.changes()[0].is_empty());

    for step in [1, 2] {
        database.write(|tx| {
            let mut shelf = tx.dynamic_mut().get_mut(shelf)?.unwrap();
            if step == 1 {
                shelf.set_of("set")?.insert(0)?;
                shelf.dictionary("dictionary")?.remove("a")?;
                shelf.dictionary("dictionary")?.insert("d", 4)?;
            } else {
                shelf.set_of("set")?.remove(3)?;
                shelf.dictionary("dictionary")?.insert("b", 20)?;
            }
            Ok::<_, Error>(())
        })?;
        database.refresh()?;
    }
    // Two versions, so there are two elements.
    let changes = set.changes();
    assert_eq!((&*changes[0].insertions, &*changes[1].deletions), (&[0][..], &[3][..]));
    let changes = dictionary.changes();
    assert_eq!((&*changes[0].deletions, &*changes[0].insertions), (&["a".into()][..], &["d".into()][..]));
    assert_eq!(changes[1].modifications, ["b"]);
    assert_eq!((changes.len(), dictionary.changes().len()), (2, 0));

    // A frozen database never changes.
    assert!(database.freeze()?.dynamic().all("Shelf")?.watch().is_err());
    // The database stays open for these.
    drop(database);
    assert!(set.changes().is_empty());
    Ok(())
}

#[test]
#[cfg_attr(target_os = "wasi", ignore = "it needs threads")]
fn watching_while_others_write() -> Result<()> {
    let directory = Directory::new("watching-others");
    let mut database = people(&directory);
    let mut watch = database.dynamic().all("Person")?.watch()?;
    database.refresh()?;
    watch.changes();
    let writers: Vec<_> = (0..3)
        .map(|writer| {
            let path = directory.0.join("test.nmdb");
            std::thread::spawn(move || {
                let mut database = Config::new(path).open().unwrap();
                for i in 0..20 {
                    database
                        .write(|tx| tx.dynamic_mut().create_with_key("Person", 1000 * (writer + 1) + i).map(drop))
                        .unwrap();
                }
            })
        })
        .collect();
    let mut count = 3;
    while count < 63 {
        database.refresh()?;
        count += watch.changes().iter().map(|changes| changes.insertions.len()).sum::<usize>();
        assert_eq!(count, database.dynamic().all("Person")?.len()?);
    }
    writers.into_iter().for_each(|writer| writer.join().unwrap());
    Ok(())
}

/// An insertion that fails also makes the root of a nested collection, which changes the list around it.
#[test]
fn failed_first_insertion() -> Result<()> {
    let directory = Directory::new("failed-insertion");
    let class = Class::new("Page").property(Property::new("list", Type::Any).list());
    let config = directory.config().class(class);
    let page = config.clone().open()?.write(|tx| {
        let mut page = tx.dynamic_mut().create("Page")?;
        let mut list = page.list("list")?;
        for i in 0..100 {
            assert!(list.insert_list(0)?.insert(7, i).is_err());
            assert!(list.insert_dictionary(1)?.insert("a.b", i).is_err());
            list.insert(2, i)?;
        }
        Ok::<_, Error>(page.key())
    })?;
    let database = config.open()?;
    let page = database.dynamic().get(page)?.unwrap();
    let list = page.list("list")?;
    assert_eq!(list.len()?, 300);
    for i in 0..100 {
        assert_eq!(list.list(3 * i)?.len()?, 0);
        assert_eq!(list.dictionary(3 * i + 1)?.len()?, 0);
        assert_eq!(list.get::<i64>(3 * i + 2)?, 99 - i as i64);
    }
    Ok(())
}

/// Lists and dictionaries as values, in properties of any type.
#[test]
fn collections_as_values() -> Result<()> {
    let directory = Directory::new("nested");
    let class = Class::new("Page")
        .property(Property::new("value", Type::Any))
        .property(Property::new("indexed", Type::Any).indexed())
        .property(Property::new("list", Type::Any).list())
        .property(Property::new("set", Type::Any).set())
        .property(Property::new("ints", Type::Int).list())
        .property(Property::new("int", Type::Int));
    let config = directory.config().class(class);
    let mut database = config.clone().open()?;
    let page = database.write(|tx| {
        let mut page = tx.dynamic_mut().create("Page")?;
        assert!(page.list("value").is_err() && page.dictionary("value").is_err());
        let mut any = page.set_dictionary("value")?;
        any.insert("title", "Rust")?;
        let mut authors = any.insert_list("authors")?;
        authors.push("Ada")?;
        authors.insert_dictionary(1)?.insert("name", "Grace")?;
        authors.insert_list(0)?;
        assert!(authors.insert_list(4).is_err() && authors.list(1).is_err() && authors.list(4).is_err());
        any.insert_dictionary("empty")?;
        assert!(any.insert_list("a.b").is_err() && any.dictionary("nobody")?.is_none() && any.list("title").is_err());

        // What was there stays, if it is of the same kind.
        assert_eq!(any.insert_list("authors")?.view().len()?, 3);
        assert_eq!(page.set_dictionary("value")?.view().len()?, 3);
        assert_eq!(page.view().list("value").err().unwrap().to_string(), "The property \"value\" has no list");
        page.set_dictionary("indexed")?;
        page.set_list("indexed")?.push(1)?;
        page.list("list")?.insert_list(0)?.push(2)?;

        // They are not values to write.
        for value in [Value::List, Value::Dictionary] {
            assert!(page.set("value", value).is_err() && page.list("list")?.push(value).is_err());
            assert!(page.set_of("set")?.insert(value).is_err() && page.set_of("set")?.view().contains(value).is_err());
        }
        // Other properties cannot have them.
        assert!(page.set_list("int").is_err() && page.set_list("ints").is_err() && page.set_list("list").is_err());
        assert!(page.list("ints")?.insert_list(0).is_err());
        assert_eq!(page.list("ints")?.view().len()?, 0);
        Ok::<_, Error>(page.key())
    })?;
    drop(database);

    let mut database = config.open()?;
    assert!(database.dynamic().query("Page", "value == $0", &[Value::List]).is_err());
    assert_eq!(database.dynamic().query("Page", "value.authors[1] == 'Ada'", &[])?.len()?, 1);
    let mut watch = {
        let page = database.dynamic().get(page)?.unwrap();
        assert_eq!(page.get::<Value>("value")?, Value::Dictionary);
        let any = page.dictionary("value")?;
        let mut values: Vec<(&str, Value)> = any.iter().collect::<Result<_>>()?;
        values.sort_by_key(|(key, _)| *key);
        assert_eq!(values, [("authors", Value::List), ("empty", Value::Dictionary), ("title", Value::String("Rust"))]);
        let authors = any.list("authors")?.unwrap();
        let name: &str = {
            // The text lives as long as the database is borrowed, also when the accessors are gone.
            let grace = page.dictionary("value")?.list("authors")?.unwrap().dictionary(2)?;
            grace.get("name")?.unwrap()
        };
        assert_eq!((name, authors.get::<Value>(0)?, authors.list(0)?.len()?), ("Grace", Value::List, 0));
        assert_eq!(page.list("list")?.list(0)?.get::<i64>(0)?, 2);
        assert_eq!(page.list("indexed")?.get::<i64>(0)?, 1);
        authors.watch()?
    };
    database.refresh()?;
    watch.changes();

    database.write(|tx| {
        let mut page = tx.dynamic_mut().get_mut(page)?.unwrap();
        page.dictionary("value")?.list("authors")?.unwrap().dictionary(2)?.insert("name", "Alan")?;
        page.dictionary("value")?.list("authors")?.unwrap().remove(0)?;
        Ok::<_, Error>(())
    })?;
    database.refresh()?;
    let changes = watch.changes();
    assert_eq!((&*changes[0].deletions, &*changes[0].modifications), (&[0][..], &[2][..]));

    database.write(|tx| {
        let mut page = tx.dynamic_mut().get_mut(page)?.unwrap();
        page.set("value", 1)?.set("indexed", Value::Null)?;
        page.list("list")?.set(0, "text")?;
        Ok::<_, Error>(())
    })?;
    database.refresh()?;
    assert_eq!(watch.changes().last().unwrap().deletions, [0, 1]);
    assert_eq!(database.dynamic().get(page)?.unwrap().get::<Value>("value")?, Value::Int(1));
    assert!(database.dynamic().get(page)?.unwrap().list("list")?.list(0).is_err());
    Ok(())
}

#[test]
fn times() -> Result<()> {
    let directory = Directory::new("times");
    let class = Class::new("Event").property(Property::new("at", Type::Timestamp).optional());
    let mut database = directory.config().class(class).open()?;
    // The shortest time that the system has.
    const TICK: i32 = if cfg!(windows) { 100 } else { 1 };
    let part = Duration::new(5, 7 * TICK as u32);
    let now = SystemTime::now();
    for (time, value) in [
        (UNIX_EPOCH, Value::Timestamp(0, 0)),
        (UNIX_EPOCH + part, Value::Timestamp(5, 7 * TICK)),
        (UNIX_EPOCH - part, Value::Timestamp(-5, -7 * TICK)),
        (UNIX_EPOCH - Duration::from_nanos(TICK as u64), Value::Timestamp(0, -TICK)),
        (now, now.into()),
    ] {
        assert_eq!(Value::from(time), value);
        let key = database.write(|tx| {
            let mut event = tx.dynamic_mut().create("Event")?;
            event.set("at", time)?;
            Ok::<_, Error>(event.key())
        })?;
        let event = database.dynamic().get(key)?.unwrap();
        assert_eq!((event.get::<SystemTime>("at")?, event.get::<Value>("at")?), (time, value));
    }
    assert_eq!(database.dynamic().query("Event", "at < $0", &[UNIX_EPOCH.into()])?.len()?, 2);
    assert_eq!(database.dynamic().all("Event")?.max::<SystemTime>("at")?, Some(now));
    // The largest times of a file, which `SystemTime` has too, and a value that is no time.
    let ends = [Value::Timestamp(i64::MAX, 999_999_999), Value::Timestamp(i64::MIN + 1, -999_999_999)];
    for end in ends {
        assert_eq!(Option::<SystemTime>::from_value(end).flatten().map(Value::from).unwrap_or(end), end);
    }
    assert_eq!(SystemTime::from_value(Value::Int(1)), None);
    Ok(())
}

#[test]
fn full_text() -> Result<()> {
    let directory = Directory::new("full-text");
    let class = |body: Property| Class::new("Page").property(body);
    let body = || Property::new("body", Type::String);
    let count =
        |database: &Database, words: &str| database.dynamic().query("Page", "body TEXT $0", &[words.into()])?.len();
    // The index can come later, also in place of another one. A migration without a function made one that was empty.
    for (i, before) in [body(), body().full_text().indexed()].into_iter().enumerate() {
        for has_function in [false, true] {
            let config = |body| Config::new(directory.0.join(format!("{i}-{has_function}.nmdb"))).class(class(body));
            let mut database = config(before.clone()).open()?;
            database.write(|tx| {
                for text in ["Rust databases", "A file in Rust", "Crème brûlée"] {
                    tx.dynamic_mut().create("Page")?.set("body", text)?;
                }
                Ok::<_, Error>(())
            })?;
            assert!(count(&database, "rust").is_err());
            drop(database);
            let mut new = config(body().indexed().full_text()).schema_version(1);
            if has_function {
                new = new.migration(|_, _| Ok(()));
            }
            // The second time, the index is there.
            for more in 0..2 {
                let mut database = new.open()?;
                for (words, found) in [("rust", 2), ("rust -file", 1), ("data*", 1), ("creme", 1), ("rust creme", 0), ("new", more)] {
                    assert_eq!(count(&database, words)?, found, "{words}, {i}, {has_function}");
                }
                database.write(|tx| tx.dynamic_mut().create("Page")?.set("body", "something new").map(drop))?;
            }
        }
    }
    let wrong = Class::new("Page").property(Property::new("body", Type::Int).full_text());
    assert!(Config::new(directory.0.join("wrong.nmdb")).class(wrong).open().is_err());
    Ok(())
}

#[test]
fn aggregates() -> Result<()> {
    let directory = Directory::new("aggregates");
    let class = Class::new("Sale")
        .property(Property::new("count", Type::Int).optional())
        .property(Property::new("price", Type::Double))
        .property(Property::new("tax", Type::Decimal))
        .property(Property::new("any", Type::Any))
        .property(Property::new("name", Type::String))
        .property(Property::new("sizes", Type::Int).list());
    let mut database = directory.config().class(class).open()?;
    let nothing = |database: &Database, query: &str| -> Result<()> {
        let sales = database.dynamic().query("Sale", query, &[])?;
        assert_eq!((sales.min::<i64>("count")?, sales.max::<f64>("price")?, sales.average::<f64>("count")?), (None, None, None));
        assert_eq!(sales.sum::<i64>("count")?, 0);
        assert_eq!((sales.sum::<f64>("price")?, sales.sum::<nmdb::Decimal>("tax")?), (0.0, 0.into()));
        Ok(())
    };
    nothing(&database, "TRUEPREDICATE")?;
    database.write(|tx| {
        for (count, price, tax) in [(Some(3), 1.5, "0.10"), (None, 2.0, "0.20"), (Some(-1), 0.5, "0.30")] {
            tx.dynamic_mut()
                .create("Sale")?
                .set("count", count)?
                .set("price", price)?
                .set("tax", tax.parse::<nmdb::Decimal>()?)?
                .set("any", tax)?;
        }
        Ok::<_, Error>(())
    })?;
    nothing(&database, "price > 100")?;
    // All objects, a query, and results in an order.
    for sales in [
        database.dynamic().all("Sale")?,
        database.dynamic().query("Sale", "price > 0", &[])?,
        database.dynamic().query("Sale", "price > 0 SORT(price ASC)", &[])?,
    ] {
        assert_eq!((sales.min("count")?, sales.max("count")?, sales.sum::<i64>("count")?), (Some(-1), Some(3), 2));
        assert_eq!((sales.average("count")?, sales.sum::<f64>("price")?), (Some(1.0), 4.0));
        assert_eq!(sales.sum::<nmdb::Decimal>("tax")?, "0.6".parse()?);
        assert_eq!(sales.max::<&str>("any")?, Some("0.30"));
        assert!(sales.max::<i64>("price").is_err());
        assert!(sales.max::<Value>("name").is_err() && sales.sum::<i64>("name").is_err());
        assert_eq!(sales.max::<i64>("size").unwrap_err().to_string(), "The class has no property \"size\"");
    }
    Ok(())
}

#[test]
fn objects_of_collections() -> Result<()> {
    let directory = Directory::new("objects-of");
    let link = || Type::Link("Person".into());
    let team = Class::new("Team")
        .property(Property::new("list", link()).list())
        .property(Property::new("set", link()).set())
        .property(Property::new("roles", link()).dictionary())
        .property(Property::new("any", Type::Any).list())
        .property(Property::new("ints", Type::Int).list());
    let mut database = directory.config().class(person()).class(team).open()?;
    let team = database.write(|tx| {
        let ada = tx.dynamic_mut().create_with_key("Person", 1)?.set("name", "Ada")?.key();
        let alan = tx.dynamic_mut().create_with_key("Person", 2)?.set("name", "Alan")?.key();
        assert!(tx.dynamic_mut().find_mut("Person", 3)?.is_none());
        tx.dynamic_mut().find_mut("Person", 2)?.unwrap().set("name", "Alan T.")?;
        let mut team = tx.dynamic_mut().create("Team")?;
        for person in [alan, ada, alan] {
            team.list("list")?.push(person)?;
            team.set_of("set")?.insert(person)?;
            team.list("any")?.push(person)?;
        }
        team.list("any")?.push(5)?;
        team.list("ints")?.push(5)?;
        team.dictionary("roles")?.insert("lead", ada)?;
        team.dictionary("roles")?.insert("nobody", Value::Null)?;
        assert_eq!(team.view().list("list")?.index_of(ada)?, Some(1));
        assert_eq!((team.view().list("list")?.index_of("Ada")?, team.view().list("ints")?.index_of(5)?), (None, Some(0)));
        assert_eq!((team.view().list("any")?.index_of(5)?, team.view().list("ints")?.index_of(6)?), (Some(3), None));
        Ok::<_, Error>(team.key())
    })?;
    let team = database.dynamic().get(team)?.unwrap();
    let name = |person: Result<nmdb::dynamic::Object>| person?.get::<String>("name");
    assert_eq!(team.list("list")?.objects().map(name).collect::<Result<Vec<_>>>()?, ["Alan T.", "Ada", "Alan T."]);
    let mut set = team.set_of("set")?.objects().map(name).collect::<Result<Vec<_>>>()?;
    set.sort();
    assert_eq!(set, ["Ada", "Alan T."]);
    let any: Vec<_> = team.list("any")?.objects().map(name).collect();
    assert!(any.len() == 4 && any[..3].iter().all(|name| name.is_ok()) && any[3].is_err());
    assert_eq!(team.list("ints")?.objects().filter(|object| object.is_err()).count(), 1);
    let roles = team.dictionary("roles")?;
    assert_eq!(roles.object("lead")?.unwrap().get::<&str>("name")?, "Ada");
    assert!(roles.object("nobody")?.is_none() && roles.object("other")?.is_none());
    Ok(())
}

#[test]
fn deleting_what_a_query_finds() -> Result<()> {
    let directory = Directory::new("delete-where");
    let mut database = people(&directory);
    database.write(|tx| {
        assert_eq!(
            tx.dynamic_mut().delete_where("Person", "name BEGINSWITH $0 SORT(name ASC) LIMIT(1)", &["A".into()])?,
            1
        );
        assert_eq!(tx.dynamic_mut().delete_where("Person", "name == 'Ada'", &[])?, 0);
        assert!(tx.dynamic_mut().delete_where("Person", "size == 1", &[]).is_err());
        assert_eq!(tx.dynamic_mut().delete_where("Person", "TRUEPREDICATE", &[])?, 2);
        assert_eq!(tx.dynamic_mut().delete_where("Person", "TRUEPREDICATE", &[])?, 0);
        Ok(())
    })
}

#[test]
#[cfg_attr(target_os = "wasi", ignore = "it needs threads")]
fn copies_and_compacting() -> Result<()> {
    let directory = Directory::new("copies");
    let path = |name: &str| directory.0.join(name);
    let mut database = people(&directory);
    database.write_copy(path("copy.nmdb"), None)?;
    database.write_copy(path("secret.nmdb"), Some([7; 64]))?;
    let before = std::fs::read(path("copy.nmdb")).unwrap();
    assert!(database.write_copy(path("copy.nmdb"), None).is_err());
    assert_eq!(std::fs::read(path("copy.nmdb")).unwrap(), before);
    assert!(database.write_copy(path("nowhere/copy.nmdb"), None).is_err());
    assert!(database.write_copy(path("zero\0.nmdb"), None).is_err() && !path("zero").exists());
    assert!(Config::new(path("secret.nmdb")).open().is_err());
    for config in [Config::new(path("copy.nmdb")), Config::new(path("secret.nmdb")).encryption_key([7; 64])] {
        assert_eq!(names(&config.open()?, "TRUEPREDICATE SORT(name ASC)", &[])?, ["Ada", "Alan", "Grace"]);
    }

    database
        .write(|tx| tx.dynamic_mut().find_mut("Person", 1)?.unwrap().set("name", &"a".repeat(1 << 20)).map(drop))?;
    database.write(|tx| tx.dynamic_mut().find_mut("Person", 1)?.unwrap().set("name", "Ada").map(drop))?;
    let size = || std::fs::metadata(path("test.nmdb")).unwrap().len();
    let large = size();
    // Something else needs the file as it is.
    let frozen = database.freeze()?;
    assert!(!database.compact()?);
    assert_eq!(frozen.dynamic().all("Person")?.len()?, 3);
    drop(frozen);
    let mut watch = database.dynamic().all("Person")?.watch()?;
    database.refresh()?;
    assert!(!database.compact()?);
    watch.changes();
    database.write(|tx| tx.dynamic_mut().delete_where("Person", "name == 'Alan'", &[]))?;
    database.refresh()?;
    assert_eq!(watch.changes()[0].deletions.len(), 1);
    drop(watch);
    let other = directory.config();
    let (sender, receiver) = std::sync::mpsc::channel::<()>();
    let (opened, wait) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let mut database = other.open().unwrap();
        database.write(|tx| tx.dynamic_mut().create_with_key("Person", 9)?.set("name", "Barbara").map(drop)).unwrap();
        opened.send(()).unwrap();
        receiver.recv().unwrap_err();
    });
    wait.recv().unwrap();
    // The database goes to the newest version anyway.
    assert!(!database.compact()?);
    assert_eq!(names(&database, "TRUEPREDICATE SORT(name ASC)", &[])?, ["Ada", "Barbara", "Grace"]);
    drop(sender);
    thread.join().unwrap();

    assert!(database.compact()?);
    assert!(size() < large / 100, "{} bytes, and {large} before", size());
    database.write(|tx| tx.dynamic_mut().create_with_key("Person", 10)?.set("name", "Edsger").map(drop))?;
    drop(database);
    assert_eq!(names(&directory.config().open()?, "TRUEPREDICATE SORT(name ASC)", &[])?, ["Ada", "Barbara", "Edsger", "Grace"]);
    Ok(())
}

/// Not an own test: `waiting_for_others` runs it in another process, with the path of the database.
#[test]
fn write_in_another_process() -> Result<()> {
    let Some(path) = std::env::var_os("NMDB_TEST_WRITE") else { return Ok(()) };
    let mut database = Config::new(PathBuf::from(path)).open()?;
    database.write(|tx| tx.dynamic_mut().create_with_key("Person", 4)?.set("name", "Edsger").map(|_| ()))
}

#[test]
#[cfg_attr(target_os = "wasi", ignore = "it needs threads")]
fn waiting_for_others() -> Result<()> {
    let limit = Duration::from_secs(60);
    let directory = Directory::new("waiting");
    let mut database = people(&directory);
    // An own write is no change of another.
    assert!(!database.changed().wait(Duration::ZERO)?);
    assert!(!database.changed().wait(Duration::from_millis(50))?);

    // Another process.
    let mut others = database.dynamic().query("Person", "name == 'Edsger'", &[])?.watch()?;
    database.refresh()?;
    others.changes();
    let mut process = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "write_in_another_process"])
        .env("NMDB_TEST_WRITE", directory.0.join("test.nmdb"))
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert!(database.changed().wait(limit)?);
    assert!(process.wait().unwrap().success());
    // It waits for a version that is newer than the one of the database, so it returns until that is refreshed.
    assert!(database.changed().wait(Duration::MAX)? && database.dynamic().find("Person", 4)?.is_none());
    assert!(database.refresh()?);
    assert_eq!(others.changes()[0].insertions, [0]);
    assert!(!database.changed().wait(Duration::ZERO)?);

    // Another thread, and a future. The waker must be called for each of many versions.
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    let config = directory.config();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let mut database = config.open()?;
            (10..60).try_for_each(|id| database.write(|tx| tx.dynamic_mut().create_with_key("Person", id).map(|_| ())))
        });
        while database.dynamic().all("Person")?.len()? < 54 {
            let mut changed = pin!(database.changed());
            while changed.as_mut().poll(&mut context)?.is_pending() {
                std::thread::park_timeout(limit);
            }
            assert!(database.refresh()?);
        }
        writer.join().unwrap()
    })
}

#[test]
fn the_path_can_be_long() -> Result<()> {
    let directory = Directory::new("long");
    let deep = directory.0.join("a".repeat(150)).join("b".repeat(150));
    std::fs::create_dir_all(&deep).unwrap();
    let config = Config::new(deep.join("test.nmdb")).class(Class::new("Note").property(Property::new("id", Type::Int)));
    let mut database = config.open()?;
    database.write(|tx| tx.dynamic_mut().create("Note").map(|_| ()))?;
    assert_eq!(config.open()?.dynamic().all("Note")?.len()?, 1);
    Ok(())
}

/// The thread that waits for changes must not end the program then.
#[test]
fn the_directory_can_be_deleted_while_the_database_is_open() -> Result<()> {
    let directory = Directory::new("deleted");
    for i in 0..50 {
        let directory = directory.0.join(i.to_string());
        std::fs::create_dir(&directory).unwrap();
        let mut database = Config::new(directory.join("a.nmdb")).class(Class::new("Note")).open()?;
        database.write(|tx| tx.dynamic_mut().create("Note").map(drop))?;
        // Windows can refuse to delete some of the files.
        let _ = std::fs::remove_dir_all(&directory);
        assert_eq!(database.dynamic().all("Note")?.len()?, 1);
    }
    Ok(())
}

/// A query can come from the network. It must not use up the stack, which would end the program, or take forever.
#[test]
fn hostile_queries() -> Result<()> {
    let directory = Directory::new("hostile");
    let mut database = people(&directory);
    let deep = |start: &str, end: &str, count: usize| format!("{}id == 1{}", start.repeat(count), end.repeat(count));
    for (start, end) in [("!", ""), ("id + ", ""), ("id == 1 AND (id == 2 OR (", "))"), ("best.", ""), ("friends.", "")] {
        // The deepest that are possible, in a thread with a small stack.
        let count = if end == "))" { 49 } else { 98 };
        let (config, text) = (directory.config().class(person()), deep(start, end, count));
        let run = move || names(&config.open()?, &text, &[]).map(drop);
        if cfg!(target_os = "wasi") {
            run()?; // There are no threads, and the stack is always 1 MB.
        } else {
            let stack = if cfg!(debug_assertions) { 2 << 20 } else { 512 << 10 };
            std::thread::Builder::new().stack_size(stack).spawn(run).unwrap().join().unwrap().unwrap();
        }
        let error = names(&database, &deep(start, end, 100_000), &[]).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Query, "{start}");
    }
    // These are long, but not deep.
    assert_eq!(names(&database, &deep("(", ")", 100_000), &[])?, ["Ada"]);
    assert_eq!(names(&database, &deep("(", " AND id == 1)", 10_000), &[])?, ["Ada"]);

    assert!(names(&database, &format!("id == 1 SORT({})", vec!["id ASC"; 32].join(", ")), &[]).is_ok());
    assert_eq!(names(&database, &format!("id == 1 SORT({})", vec!["id ASC"; 33].join(", ")), &[]).unwrap_err().kind(), ErrorKind::Query);

    // Each step to a person and back doubles the number of links.
    database.write(|tx| {
        for id in [1, 2] {
            let best = tx.dynamic().find("Person", 3)?.unwrap().key();
            tx.dynamic_mut().find_mut("Person", id)?.unwrap().set("best", best)?;
        }
        nmdb::Result::Ok(())
    })?;
    let there_and_back = |count| "best.@links.Person.best.".repeat(count);
    assert_eq!(names(&database, &format!("{}age > 80", there_and_back(10)), &[])?.len(), 2);
    for condition in ["age > 1000", "id == 1", "@count > 5", "name == 'Ada'"] {
        let result = names(&database, &format!("{}{condition}", there_and_back(40)), &[]);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Query, "{condition}");
    }

    database.write(|tx| tx.dynamic_mut().create_with_key("Person", 4)?.set("name", &*"a".repeat(1000)).map(drop))?;
    assert_eq!(names(&database, &format!("name LIKE '{}b'", "*a".repeat(400)), &[])?.len(), 0);
    assert_eq!(names(&database, &format!("name LIKE[c] '{}*b'", "*A".repeat(400)), &[])?.len(), 0);
    assert_eq!(names(&database, &format!("name LIKE[c] '{}'", "*A".repeat(400)), &[])?.len(), 1);
    Ok(())
}

/// Each of these takes much longer than its time limit.
#[test]
fn slow_queries_end_in_time() -> Result<()> {
    let directory = Directory::new("slow");
    let mut database = people(&directory);
    database.write(|tx| {
        tx.dynamic_mut().create_with_key("Person", 4)?.set("name", &*"a".repeat(4 << 20))?;
        let ada = tx.dynamic().find("Person", 1)?.unwrap().key();
        let keys = (10..20_010)
            .map(|id| {
                let mut person = tx.dynamic_mut().create_with_key("Person", id)?;
                person.set("age", id)?.set("best", ada)?;
                Ok(person.key())
            })
            .collect::<Result<Vec<_>>>()?;
        let mut ada = tx.dynamic_mut().find_mut("Person", 1)?.unwrap();
        ada.set("best", ada.key())?;
        keys.into_iter().try_for_each(|key| ada.list("friends")?.push(key))
    })?;

    let a = "a".repeat(200_000);
    let sort = format!("TRUEPREDICATE SORT({})", vec![format!("{}age ASC", "best.".repeat(90)); 32].join(", "));
    let any = (0..5000).map(|n| format!("age + {n} == -1")).collect::<Vec<_>>().join(" OR ");
    let slow = [
        ("name LIKE $0", format!("*{a}b")),
        ("name LIKE[c] $0", format!("*{a}B")),
        ("name CONTAINS $0", format!("{a}b{a}")),
        ("name CONTAINS[c] $0", format!("{a}B{a}")),
        ("best.best.name LIKE $0 AND id == 4 OR name LIKE $0", format!("*{a}b")),
        ("best.friends.age == -1", String::new()),
        ("best.friends.name CONTAINS $0", "x".into()),
        ("best.friends.@sum.age == -1", String::new()),
        ("SUBQUERY(best.friends, $x, $x.age == -1).@count > 0", String::new()),
        (&sort, String::new()),
        (&any, String::new()),
    ];
    let limit = Duration::from_millis(100);
    // A computer that has much else to do, or a build for debugging, is slower.
    let is_in_time = |start: Instant| start.elapsed() < limit + Duration::from_secs(2);
    for (text, argument) in &slow {
        let arguments = if argument.is_empty() { &[][..] } else { &[Value::from(&**argument)] };
        let what = &text[..text.len().min(60)];
        let start = Instant::now();
        let result = nmdb::with_time_limit(limit, || database.dynamic().query("Person", text, arguments)?.len());
        // Only this one counts without the order.
        if *text == sort {
            assert_eq!(result?, 20_004);
            let result = nmdb::with_time_limit(limit, || database.dynamic().query("Person", text, arguments)?.get(0).map(drop));
            assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        } else {
            assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut, "{what}");
        }
        println!("{what}: {:?}", start.elapsed());
        assert!(is_in_time(start), "{what}: {:?}", start.elapsed());
        assert_eq!(names(&database, "id < 3", &[])?, ["Ada", "Grace"]);
    }

    // The transaction goes on after the error, and nothing is deleted.
    let count = |database: &Database| database.dynamic().all("Person")?.len();
    database.write(|tx| {
        let result = nmdb::with_time_limit(limit, || tx.dynamic_mut().delete_where("Person", "best.friends.age == -1", &[]));
        assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
        tx.dynamic_mut().create_with_key("Person", 5).map(drop)
    })?;
    assert_eq!(count(&database)?, 20_005);

    // The queries together have one limit. The one of an outer call holds inside of another.
    let result = nmdb::with_time_limit(limit, || {
        nmdb::with_time_limit(Duration::MAX, || {
            while names(&database, "id == 1", &[])?.len() == 1 {}
            Result::Ok(())
        })
    });
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    Ok(())
}

/// An error in the middle of a query leaves nothing half done.
#[test]
fn all_goes_on_after_a_time_limit() -> Result<()> {
    let directory = Directory::new("after-limit");
    let mut database = people(&directory);
    let sorted = "age > 1 SORT(name DESC)";
    let found = database.dynamic().query("Person", sorted, &[])?;
    let out_of_time = |body: &mut dyn FnMut() -> Result<()>| {
        assert_eq!(nmdb::with_time_limit(Duration::ZERO, body).unwrap_err().kind(), ErrorKind::TimedOut);
    };
    out_of_time(&mut || found.len().map(drop));
    out_of_time(&mut || found.get(0).map(drop));
    assert_eq!((found.len()?, found.get(0)?.get::<&str>("name")?), (2, "Grace"));

    // The queries that are watched run again in a refresh. They have no limit, because their changes would be lost.
    let mut watch = database.dynamic().query("Person", sorted, &[])?.watch()?;
    watch.changes();
    let mut other = directory.config().open()?;
    for id in 10..12 {
        other.write(|tx| tx.dynamic_mut().create_with_key("Person", id)?.set("name", "Zoe")?.set("age", 50).map(drop))?;
        assert!(nmdb::with_time_limit(Duration::ZERO, || database.refresh())?);
        assert_eq!(names(&database, sorted, &[])?.len() as i64, id - 7);
    }
    assert!(!watch.changes().is_empty());
    database.write(|tx| tx.dynamic_mut().create_with_key("Person", 20)?.set("age", 50).map(drop))?;
    nmdb::with_time_limit(Duration::ZERO, || {
        database.write(|tx| tx.dynamic_mut().create_with_key("Person", 21)?.set("age", 50).map(drop))
    })?;
    assert_eq!(names(&database, sorted, &[])?.len(), 6);
    assert!(!watch.changes().is_empty());
    Ok(())
}
