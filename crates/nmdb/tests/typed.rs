//! Models: objects as structs of the program.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use nmdb::dynamic::Value;
use nmdb::{Condition, Config, Database, Decimal, ErrorKind, Key, Model, Result};

/// A new path for a database. The directory is deleted at the end.
struct Directory(PathBuf);

impl Directory {
    fn new(test: &str) -> Self {
        let path = match cfg!(target_os = "wasi") {
            // There is no process with a number, and no directory that the system chose.
            true => PathBuf::from(format!("/tmp/nmdb-typed-{test}")),
            false => std::env::temp_dir().join(format!("nmdb-typed-{}-{test}", std::process::id())),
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

#[derive(Model, Clone, Debug, PartialEq)]
struct Note {
    #[key]
    id: i64,
    #[full_text]
    title: String,
    pinned: bool,
    #[index]
    stars: Option<i32>,
    deleted: Option<SystemTime>,
    author: Option<Key<Author>>,
    tags: BTreeSet<Key<Tag>>,
    links: Vec<Key<Note>>,
    attachments: Vec<Attachment>,
    cover: Option<Attachment>,
    details: BTreeMap<String, String>,
    numbers: Vec<i64>,
}

#[derive(Model, Clone, Debug, PartialEq)]
struct Author {
    name: String,
    boss: Option<Key<Author>>,
}

#[derive(Model, Clone, Debug, PartialEq)]
#[name = "Label"]
struct Tag {
    #[key]
    #[name = "title"]
    name: String,
}

#[derive(Model, Clone, Debug, PartialEq)]
#[model(embedded)]
struct Attachment {
    name: String,
    data: Vec<u8>,
}

fn note(id: i64, title: &str) -> Note {
    Note {
        id,
        title: title.into(),
        pinned: false,
        stars: None,
        deleted: None,
        author: None,
        tags: BTreeSet::new(),
        links: Vec::new(),
        attachments: Vec::new(),
        cover: None,
        details: BTreeMap::new(),
        numbers: Vec::new(),
    }
}

fn attachment(name: &str, size: usize) -> Attachment {
    Attachment { name: name.into(), data: vec![7; size] }
}

/// Four notes. Ada, whose boss is Grace, wrote 1 and 2.
fn notes(directory: &Directory) -> Database {
    let mut database = directory.config().model::<Note>().open().unwrap();
    database
        .write(|tx| {
            let grace = tx.insert(&Author { name: "Grace".into(), boss: None })?;
            let ada = tx.insert(&Author { name: "Ada".into(), boss: Some(grace) })?;
            let [home, work] = ["home", "work"].map(|name| tx.insert(&Tag { name: name.into() }));
            let (home, work) = (home?, work?);
            let first = tx.insert(&Note {
                pinned: true,
                stars: Some(3),
                author: Some(ada),
                tags: [home, work].into(),
                attachments: vec![attachment("a.png", 10), attachment("b.txt", 2000)],
                details: [("it's", "a \"quote\""), ("lang", "en")].map(|(k, v)| (k.into(), v.into())).into(),
                numbers: vec![1, 2, 3],
                ..note(1, "Shopping list")
            })?;
            tx.insert(&Note {
                stars: Some(5),
                author: Some(ada),
                tags: [work].into(),
                links: vec![first],
                cover: Some(attachment("cover.png", 3)),
                ..note(2, "Work plan")
            })?;
            tx.insert(&Note {
                deleted: Some(SystemTime::now()),
                author: Some(grace),
                links: vec![first],
                ..note(3, "Old list")
            })?;
            tx.insert(&note(4, "50% of $0 is 'nothing' \\"))?;
            Result::Ok(())
        })
        .unwrap();
    database
}

/// The ids of the notes with a condition.
fn ids<C: Into<Condition>>(database: &Database, condition: impl FnOnce(NoteFields) -> C) -> Vec<i64> {
    let found = database.query::<Note>().filter(condition).sort(|n| n.id.asc()).load().unwrap();
    found.iter().map(|note| note.id).collect()
}

#[test]
fn objects_are_values() -> Result<()> {
    let directory = Directory::new("values");
    let mut database = notes(&directory);
    let work = database.find::<Tag>("work")?.unwrap().key();
    let before = database.find::<Note>(1)?.unwrap().load()?;
    assert_eq!(
        (before.title.as_str(), before.stars, before.tags.len(), before.tags.contains(&work)),
        ("Shopping list", Some(3), 2, true)
    );
    assert_eq!(before.attachments, [attachment("a.png", 10), attachment("b.txt", 2000)]);
    assert_eq!(before.details["it's"], "a \"quote\"");

    // Another object, and then the same one again
    let copy = Note { id: 10, ..before.clone() };
    let key = database.write(|tx| tx.insert(&copy))?;
    assert_eq!(database.get(key)?.unwrap().load()?, copy);
    let changed =
        Note { cover: Some(attachment("new", 1)), stars: None, attachments: vec![], numbers: vec![9], ..copy };
    assert_eq!(database.write(|tx| tx.put(&changed))?, key);
    assert_eq!(database.get(key)?.unwrap().load()?, changed);
    let error = database.write(|tx| tx.insert(&changed)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::DuplicateKey);
    // The parts of the old values are gone with them: 2 of note 1, 1 of note 2, and the new cover
    assert_eq!(database.dynamic().all("Attachment")?.len()?, 4);

    // The names in the file, and a second program with the same file
    assert_eq!(database.dynamic().find("Label", "home")?.unwrap().get::<&str>("title")?, "home");
    let again = directory.config().model::<Tag>().model::<Note>().open()?;
    assert_eq!(again.find::<Note>(10)?.unwrap().load()?, changed);
    assert!(again.find::<Note>(11)?.is_none());
    Ok(())
}

#[test]
fn reading_without_copies() -> Result<()> {
    let directory = Directory::new("reading");
    let database = notes(&directory);
    let note = database.find::<Note>(1)?.unwrap();
    assert_eq!((note.title()?, note.pinned()?, note.deleted()?), ("Shopping list", true, None));
    let author = database.get(note.author()?.unwrap())?.unwrap();
    assert_eq!(author.name()?, "Ada");
    let files: Vec<(&str, usize)> = note
        .attachments()?
        .iter()
        .map(|file| file.and_then(|file| Ok((file.name()?, file.data()?.len()))))
        .collect::<Result<_>>()?;
    assert_eq!(files, [("a.png", 10), ("b.txt", 2000)]);
    assert_eq!(note.details()?.get("lang")?, Some("en"));
    assert_eq!(note.details()?.get("missing")?, None);
    let mut details = note.details()?.iter().collect::<Result<Vec<_>>>()?;
    details.sort();
    assert_eq!(details, [("it's", "a \"quote\""), ("lang", "en")]);
    let home = database.find::<Tag>("home")?.unwrap().key();
    assert!(note.tags()?.contains(home)? && note.tags()?.iter().any(|tag| tag.unwrap() == home));
    assert_eq!((note.numbers()?.index_of(3)?, note.numbers()?.contains(4)?), (Some(2), false));
    assert_eq!(note.numbers()?.get(3).unwrap_err().kind(), ErrorKind::OutOfBounds);
    let second = database.find::<Note>(2)?.unwrap();
    assert_eq!(second.cover()?.unwrap().name()?, "cover.png");
    assert!(database.find::<Note>(3)?.unwrap().cover()?.is_none());
    Ok(())
}

#[test]
fn changing_fields() -> Result<()> {
    let directory = Directory::new("changing");
    let mut database = notes(&directory);
    let (key, home) = (database.find::<Note>(2)?.unwrap().key(), database.find::<Tag>("home")?.unwrap().key());
    database.write(|tx| {
        let mut note = tx.get_mut(key)?.unwrap();
        note.set_title("Plan")?.set_stars(None)?.set_pinned(true)?;
        assert_eq!((note.title()?, note.stars()?, note.key()), ("Plan", None, key));
        assert!(note.tags_mut()?.insert(home)? && !note.tags_mut()?.insert(home)?);
        note.details_mut()?.insert("a", "b")?;
        let mut numbers = note.numbers_mut()?;
        numbers.push(1)?;
        numbers.push(2)?;
        numbers.insert(0, 0)?;
        numbers.set(1, 5)?;
        numbers.remove(2)?;
        assert_eq!(numbers.iter().collect::<Result<Vec<_>>>()?, [0, 5]);
        let mut files = note.attachments_mut()?;
        files.push(&attachment("c", 1))?;
        files.get_mut(0)?.set_name("d")?.set_data(b"xyz")?;
        note.set_cover(None)?;
        note.set_links(&[key]).map(drop)
    })?;
    let note = database.get(key)?.unwrap().load()?;
    assert_eq!((note.numbers, note.links, note.cover), (vec![0, 5], vec![key], None));
    assert_eq!(note.attachments, [Attachment { name: "d".into(), data: b"xyz".into() }]);
    assert_eq!((note.tags.len(), note.details["a"].as_str()), (2, "b"));

    // A link to an object that is deleted is gone.
    let ada = database.find::<Note>(1)?.unwrap().author()?.unwrap();
    database.write(|tx| {
        assert!(tx.delete(ada)? && !tx.delete(ada)?);
        assert!(tx.get(ada)?.is_none() && tx.get_mut(ada)?.is_none());
        assert!(tx.find_mut::<Note>(1)?.unwrap().author()?.is_none());
        assert_eq!(tx.delete_where::<Note, _>(|n| n.deleted.is_some() | n.id.eq(4))?, 2);
        Result::Ok(())
    })?;
    assert_eq!(database.all::<Note>()?.len()?, 2);
    database.write(|tx| tx.delete_all::<Note>())?;
    assert!(database.all::<Note>()?.is_empty()? && database.query::<Note>().is_empty()?);
    Ok(())
}

#[test]
fn conditions() -> Result<()> {
    let directory = Directory::new("conditions");
    let database = notes(&directory);
    let d = &database;
    assert_eq!(ids(d, |n| n.pinned), [1]);
    assert_eq!(ids(d, |n| !n.pinned & n.deleted.is_none()), [2, 4]);
    assert_eq!(ids(d, |n| n.pinned | n.id.gt(3)), [1, 4]);
    assert_eq!(ids(d, |n| !(n.pinned | n.id.gt(3))), [2, 3]);
    assert_eq!(ids(d, |n| (n.id.eq(1) | n.id.eq(2)) & n.stars.ge(4)), [2]);
    assert_eq!(ids(d, |n| n.id.eq(1) | n.id.eq(2) & n.stars.ge(4)), [1, 2]);
    assert_eq!(
        (ids(d, |n| n.stars.lt(5)), ids(d, |n| n.stars.le(5)), ids(d, |n| n.stars.ne(5))),
        (vec![1], vec![1, 2], vec![1, 3, 4])
    );
    assert_eq!((ids(d, |n| n.stars.is_none()), ids(d, |n| n.stars.eq(3))), (vec![3, 4], vec![1]));
    assert_eq!((ids(d, |n| n.id.one_of([1, 3, 9])), ids(d, |n| n.id.one_of([]))), (vec![1, 3], vec![]));
    assert_eq!(ids(d, |n| n.deleted.lt(SystemTime::now() + Duration::from_secs(9))), [3]);

    assert_eq!((ids(d, |n| n.title.contains("list")), ids(d, |n| n.title.contains("LIST"))), (vec![1, 3], vec![]));
    assert_eq!((ids(d, |n| n.title.starts_with("Work")), ids(d, |n| n.title.ends_with("plan"))), (vec![2], vec![2]));
    assert_eq!(
        (ids(d, |n| n.title.like("*o* pl?n")), ids(d, |n| n.title.ignore_case().eq("WORK PLAN"))),
        (vec![2], vec![2])
    );
    assert_eq!(ids(d, |n| n.title.ignore_case().starts_with("s") | n.title.ignore_case().ends_with("LIST")), [1, 3]);
    assert_eq!((ids(d, |n| n.title.has_words("list -old")), ids(d, |n| n.title.has_words("wor*"))), (vec![1], vec![2]));
    // What looks like a part of the language is only a text.
    assert_eq!(
        (ids(d, |n| n.title.eq("50% of $0 is 'nothing' \\")), ids(d, |n| n.title.contains("$0 is '"))),
        (vec![4], vec![4])
    );

    let ada = d.query::<Author>().filter(|a| a.name.eq("Ada")).first()?.unwrap().key();
    assert_eq!((ids(d, |n| n.author.eq(ada)), ids(d, |n| n.author.is_none())), (vec![1, 2], vec![4]));
    assert_eq!(ids(d, |n| n.author.linked().boss.linked().name.eq("Grace")), [1, 2]);
    let (home, first) = (d.find::<Tag>("home")?.unwrap().key(), d.find::<Note>(1)?.unwrap().key());
    assert_eq!((ids(d, |n| n.tags.contains(home)), ids(d, |n| n.links.contains(first))), (vec![1], vec![2, 3]));
    assert_eq!(
        (ids(d, |n| n.tags.any_is(|t| t.name.eq("work"))), ids(d, |n| n.tags.count().eq(0))),
        (vec![1, 2], vec![3, 4])
    );
    assert_eq!(ids(d, |n| n.attachments.any_part(|a| a.name.ends_with(".txt") & !a.name.eq("a.png"))), [1]);
    assert_eq!(ids(d, |n| n.attachments.any_part(|a| a.name.ends_with(".txt") & a.name.eq("a.png"))), [0; 0]);
    assert_eq!(ids(d, |n| n.cover.part().name.eq("cover.png")), [2]);
    // A condition in a condition, with arguments before, in and after them
    let deep = |n: NoteFields| {
        n.id.lt(9)
            & n.links.any_is(|l| l.id.eq(1) & l.tags.any_is(|t| t.name.eq("home")) & l.title.contains("Shop"))
            & n.stars.eq(5)
    };
    assert_eq!(ids(d, deep), [2]);
    assert_eq!((ids(d, |n| n.numbers.contains(2)), ids(d, |n| n.numbers.count().gt(2))), (vec![1], vec![1]));
    assert_eq!(
        (ids(d, |n| n.details.key("it's").eq("a \"quote\"")), ids(d, |n| n.details.contains_key("lang"))),
        (vec![1], vec![1])
    );
    assert_eq!(
        (ids(d, |n| n.details.key("lang").is_none()), ids(d, |n| n.details.count().eq(2))),
        (vec![2, 3, 4], vec![1])
    );

    // A key cannot be read as a part of the query.
    let key = "'] == \"\" OR TRUEPREDICATE OR details[\"a";
    assert_eq!((ids(d, |n| n.details.key(key).is_some()), ids(d, |n| n.details.contains_key(key))), (vec![], vec![]));

    let raw = Condition::raw("id == $1 OR title == $0 OR title == '$0'", &["Old list".into(), Value::Int(1)]);
    assert_eq!(ids(d, |n| n.id.lt(4) & raw & n.id.lt(3)), [1]);
    let wrong = d.query::<Note>().filter(|_| Condition::raw("id ==", &[])).run().err().unwrap();
    assert_eq!(wrong.kind(), ErrorKind::Query);
    Ok(())
}

#[test]
fn orders_and_numbers() -> Result<()> {
    let directory = Directory::new("orders");
    let database = notes(&directory);
    let query = || database.query::<Note>();
    let ids = |query: nmdb::Query<Note>| query.load().map(|notes| notes.iter().map(|note| note.id).collect::<Vec<_>>());
    assert_eq!(ids(query().sort(|n| n.stars.desc().then(n.id.desc())))?, [2, 1, 4, 3]);
    assert_eq!(ids(query().sort(|n| n.author.linked().name.asc().then(n.id.asc())).limit(2))?, [1, 2]);
    assert_eq!(ids(query().filter(|n| n.id.gt(1)).filter(|n| n.id.lt(4)).sort(|n| n.id.desc()))?, [3, 2]);
    assert_eq!(ids(query().sort(|n| n.id.asc()).distinct(|n| n.author))?, [1, 3, 4]);
    assert_eq!(database.query::<Note>().sort(|n| n.id.desc()).first()?.unwrap().id()?, 4);
    assert_eq!((database.query::<Note>().len()?, database.query::<Note>().limit(3).len()?), (4, 3));

    assert_eq!(ids(query().sort(|n| n.details.key("lang").desc().then(n.id.desc())))?, [1, 4, 3, 2]);

    let all = database.all::<Note>()?;
    assert_eq!((all.min(|n| n.id)?, all.max(|n| n.stars)?), (Some(1), Some(5)));
    assert_eq!((all.sum(|n| n.stars)?, all.average(|n| n.stars)?), (8, Some(4.0)));
    assert!(all.max(|n| n.deleted)?.is_some());
    let none = database.query::<Note>().filter(|n| n.id.gt(9)).run()?;
    assert_eq!((none.max(|n| n.id)?, none.sum(|n| n.id)?, none.average(|n| n.id)?), (None, 0, None));
    let wrong = all.sum(|n| n.links.count()).unwrap_err();
    assert_eq!(wrong.kind(), ErrorKind::NoSuchProperty);
    assert!(none.first()?.is_none() && none.get(0).is_err());
    assert_eq!((&all).into_iter().count(), 4);
    Ok(())
}

/// All types of values, alone, optional and in collections, and names that the language of queries has too.
#[derive(Model, Clone, Debug, PartialEq)]
struct Everything {
    #[key]
    r#type: Option<String>,
    i64: i64,
    i32: i32,
    i16: i16,
    u32: u32,
    u16: u16,
    f32: f32,
    f64: f64,
    bytes: Vec<u8>,
    time: SystemTime,
    decimal: Decimal,
    uuid: [u8; 16],
    object_id: [u8; 12],
    optional_bytes: Option<Vec<u8>>,
    optional_f64: Option<f64>,
    texts: Vec<String>,
    optional_texts: Vec<Option<String>>,
    blobs: Vec<Vec<u8>>,
    bools: BTreeSet<bool>,
    optional_numbers: BTreeSet<Option<i64>>,
    times: BTreeMap<String, Option<SystemTime>>,
    parts: BTreeMap<String, Attachment>,
    notes: BTreeMap<String, Option<Key<Note>>>,
    any: i64,
    not: bool,
    r#in: i64,
    all: i64,
    between: i64,
    contains: String,
    sort: i64,
    limit: i64,
    nil: bool,
    #[name = "two words"]
    two_words: i64,
    größe: i64,
}

#[test]
fn every_type_and_name() -> Result<()> {
    let directory = Directory::new("everything");
    let mut database = directory.config().model::<Everything>().open()?;
    let time = SystemTime::UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_789);
    let first = Everything {
        r#type: Some("a".into()),
        i64: i64::MIN,
        i32: i32::MIN,
        i16: -5,
        u32: u32::MAX,
        u16: u16::MAX,
        f32: 0.5,
        f64: -1e300,
        bytes: vec![0, 255],
        time,
        decimal: "12.50".parse()?,
        uuid: [9; 16],
        object_id: [8; 12],
        optional_bytes: Some(vec![]),
        optional_f64: None,
        texts: vec!["".into(), "ä".into()],
        optional_texts: vec![None, Some("x".into())],
        blobs: vec![vec![1], vec![]],
        bools: [true, false].into(),
        optional_numbers: [None, Some(3)].into(),
        times: [("a".into(), None), ("b".into(), Some(time))].into(),
        parts: [("p".into(), attachment("p", 3))].into(),
        notes: [("none".into(), None)].into(),
        any: 1,
        not: true,
        r#in: 2,
        all: 3,
        between: 4,
        contains: "five".into(),
        sort: 6,
        limit: 7,
        nil: true,
        two_words: 8,
        größe: 9,
    };
    let second = Everything { r#type: None, i64: 0, optional_f64: Some(2.0), optional_bytes: None, ..first.clone() };
    database.write(|tx| tx.insert(&first).and(tx.insert(&second)))?;
    assert_eq!(database.find::<Everything>(Some("a"))?.unwrap().load()?, first);
    assert_eq!(database.find::<Everything>(None)?.unwrap().load()?, second);

    let count = |condition: fn(EverythingFields) -> Condition| database.query::<Everything>().filter(condition).len();
    let time = move |e: EverythingFields| e.time.eq(SystemTime::UNIX_EPOCH + Duration::new(1_800_000_000, 123_456_789));
    let conditions: [(usize, fn(EverythingFields) -> Condition); 27] = [
        (1, |e| e.i64.lt(0)),
        (2, |e| e.i32.eq(i32::MIN) & e.i16.lt(0)),
        (2, |e| e.u32.eq(u32::MAX) & e.u16.eq(u16::MAX)),
        (2, |e| e.f32.eq(0.5) & e.f64.lt(0.0)),
        (2, |e| e.bytes.eq(&[0, 255])),
        (2, |e| e.decimal.gt("12.4".parse().unwrap())),
        (2, |e| e.uuid.eq([9; 16]) & e.object_id.eq([8; 12])),
        (1, |e| e.optional_bytes.is_none()),
        (1, |e| e.optional_bytes.eq(b"")),
        (1, |e| e.optional_f64.gt(1.0)),
        (2, |e| e.texts.contains("ä")),
        (2, |e| e.optional_texts.contains(None)),
        (2, |e| e.blobs.contains(&[1])),
        (2, |e| e.optional_numbers.contains(Some(3))),
        (1, |e| e.r#type.eq("a")),
        (2, |e| e.any.eq(1)),
        (2, |e| Condition::from(e.not)),
        (2, |e| e.r#in.eq(2)),
        (2, |e| e.all.eq(3)),
        (2, |e| e.between.eq(4)),
        (2, |e| e.contains.eq("five")),
        (2, |e| e.sort.eq(6)),
        (2, |e| e.limit.eq(7)),
        (2, |e| Condition::from(e.nil)),
        (2, |e| e.two_words.eq(8)),
        (2, |e| e.größe.eq(9)),
        (2, |e| e.bools.contains(true)),
    ];
    let mut wrong = Vec::new();
    for (index, (expected, condition)) in conditions.into_iter().enumerate() {
        match count(condition) {
            Ok(found) if found == expected => {}
            other => wrong.push((index, other)),
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    assert_eq!(database.query::<Everything>().filter(time).len()?, 2);
    let sorted =
        database.query::<Everything>().sort(|e| e.two_words.asc().then(e.sort.asc()).then(e.any.desc())).run()?;
    assert_eq!((sorted.len()?, sorted.sum(|e| e.two_words)?), (2, 16));
    Ok(())
}

#[test]
fn a_number_that_does_not_fit_is_an_error() -> Result<()> {
    let directory = Directory::new("numbers");
    let mut database = notes(&directory);
    database.write(|tx| tx.dynamic_mut().find_mut("Note", 1)?.unwrap().set("stars", i64::MAX).map(drop))?;
    let error = database.find::<Note>(1)?.unwrap().stars().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TypeMismatch);
    Ok(())
}

/// Version 1 of a class, and version 2.
mod versions {
    use nmdb::Model;

    pub mod old {
        use super::Model;

        #[derive(Model)]
        pub struct Person {
            pub first: String,
            pub last: String,
        }
    }

    #[derive(Model)]
    pub struct Person {
        pub name: String,
        pub family: String,
    }
}

#[test]
fn migrations() -> Result<()> {
    let directory = Directory::new("migrations");
    let mut database = directory.config().model::<versions::old::Person>().open()?;
    database.write(|tx| tx.insert(&versions::old::Person { first: "Ada".into(), last: "Lovelace".into() }))?;
    drop(database);

    let config = directory.config().model::<versions::Person>().schema_version(1).migration(|old, new| {
        new.rename_property("Person", "last", "family")?;
        for person in &old.dynamic().all("Person")? {
            let person = person?;
            if let Some(mut new) = new.dynamic_mut().get_mut(person.key())? {
                new.set("name", person.get::<&str>("first")?)?;
            }
        }
        Ok(())
    });
    let database = config.open()?;
    let person = database.all::<versions::Person>()?.first()?.unwrap().load()?;
    assert_eq!((person.name.as_str(), person.family.as_str()), ("Ada", "Lovelace"));
    Ok(())
}

#[derive(Model, Debug, PartialEq)]
struct Team {
    roles: BTreeMap<String, Key<Author>>,
    substitutes: BTreeMap<String, Option<Key<Author>>>,
    members: Vec<Key<Author>>,
}

#[test]
fn deleted_objects_in_collections() -> Result<()> {
    let directory = Directory::new("deleted");
    let mut database = directory.config().model::<Team>().open()?;
    let (team, ada, bob) = database.write(|tx| {
        let [ada, bob] = ["Ada", "Bob"].map(|name| tx.insert(&Author { name: name.into(), boss: None }));
        let (ada, bob) = (ada?, bob?);
        let roles = [("lead".to_string(), ada), ("test".to_string(), bob)];
        let substitutes = roles.clone().map(|(role, key)| (role, Some(key))).into();
        let team = Team { roles: roles.into(), substitutes, members: vec![ada, bob] };
        Result::Ok((tx.insert(&team)?, ada, bob))
    })?;
    let names = |database: &Database| -> Result<Vec<String>> {
        database.get(team)?.unwrap().members()?.objects().map(|author| author?.name().map(str::to_owned)).collect()
    };
    assert_eq!(names(&database)?, ["Ada", "Bob"]);
    database.write(|tx| tx.delete(ada))?;
    assert_eq!(names(&database)?, ["Bob"]);
    let team = database.get(team)?.unwrap();
    assert_eq!((team.roles()?.get("lead")?, team.roles()?.get("test")?, team.roles()?.len()?), (None, Some(bob), 2));
    assert_eq!(team.substitutes()?.get("lead")?, Some(None));
    let team = team.load()?;
    assert_eq!(team.roles, [("test".into(), bob)].into());
    assert_eq!(team.substitutes, [("lead".into(), None), ("test".into(), Some(bob))].into());
    Ok(())
}

#[derive(Model)]
struct Folder {
    name: String,
    // A function that all objects have through a trait.
    clone: bool,
    parents: Vec<Key<Folder>>,
    friends: Vec<Key<Folder>>,
}

#[test]
fn conditions_in_conditions() -> Result<()> {
    let directory = Directory::new("nested");
    let mut database = directory.config().model::<Folder>().open()?;
    database.write(|tx| {
        let folder = |name: &str, parents, friends| Folder { name: name.into(), clone: false, parents, friends };
        let a = tx.insert(&folder("a", vec![], vec![]))?;
        let b = tx.insert(&folder("b", vec![a], vec![]))?;
        tx.insert(&folder("c", vec![a], vec![b])).map(drop)
    })?;
    let names = |condition: fn(FolderFields) -> Condition| -> Result<String> {
        database.query::<Folder>().filter(condition).run()?.iter().map(|folder| Ok(folder?.load()?.name)).collect()
    };
    assert_eq!(names(|f| f.parents.any_is(|p| p.name.eq("a")) & f.friends.any_is(|p| p.name.eq("b")))?, "c");
    assert_eq!(names(|f| f.friends.any_is(|friend| friend.parents.any_is(|p| p.name.eq("a"))))?, "c");
    // The language of queries cannot do these.
    let fails = |condition| assert_eq!(names(condition).err().map(|error| error.kind()), Some(ErrorKind::Query));
    fails(|f| f.parents.any_is(|p| p.name.eq("a") & f.name.eq("b")));
    fails(|f| f.parents.any_is(|p| p.name.eq("a") & !f.friends.any_is(|p| p.name.eq("b"))));
    fails(|f| f.friends.any_is(|friend| friend.parents.any_is(|p| p.name.eq("a") | friend.name.eq("b"))));
    Ok(())
}
