//! What a program in another language does, with the bytes that it sends.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use nmdb::dynamic::Value;
use nmdb::ErrorKind;
use nmdb_bridge::wire::{collection, command, flag, kind, request, tag, Message, Reader};
use nmdb_bridge::{Answer, Error, Limits, Memory, Result, Store};

const FOLDER: u16 = 0;
const NOTE: u16 = 1;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        let path = match cfg!(target_os = "wasi") {
            // There is no process with a number, and no directory that the system chose.
            true => PathBuf::from(format!("/tmp/nmdb-bridge-{name}")),
            false => std::env::temp_dir().join(format!("nmdb-bridge-{}-{name}", std::process::id())),
        };
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Directory(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("notes.nmdb")
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(message: &mut Message, text: &str) {
    message.bytes(text.as_bytes()).unwrap();
}

fn u16(message: &mut Message, value: u16) {
    message.0.extend_from_slice(&value.to_le_bytes());
}

/// Name, old name, type, flags, collection, class
type Field<'a> = (&'a str, &'a str, u8, u8, u8, &'a str);

fn settings(path: &Path, version: u64, classes: &[(&str, bool, &[Field])]) -> Vec<u8> {
    let mut message = Message::default();
    text(&mut message, path.to_str().unwrap());
    message.u8(0);
    message.u8(0);
    message.u64(version);
    u16(&mut message, classes.len() as u16);
    for (name, is_part, fields) in classes {
        text(&mut message, name);
        message.u8((*is_part).into());
        u16(&mut message, fields.len() as u16);
        for (name, old_name, kind, flags, collection, target) in *fields {
            text(&mut message, name);
            text(&mut message, old_name);
            message.0.extend_from_slice(&[*kind, *flags, *collection]);
            text(&mut message, target);
        }
    }
    message.0
}

fn open(path: &Path) -> Store {
    let folder: &[Field] = &[("id", "", tag::INT, flag::KEY, 0, ""), ("name", "", tag::STRING, 0, 0, "")];
    let note: &[Field] = &[
        ("id", "", tag::INT, flag::KEY, 0, ""),
        // This is a word of the language of queries.
        ("any", "", tag::STRING, flag::INDEX, 0, ""),
        ("size", "", tag::DOUBLE, flag::OPTIONAL, 0, ""),
        ("folder", "", kind::LINK, 0, 0, "Folder"),
        ("numbers", "", tag::INT, 0, collection::LIST, ""),
        ("tags", "", tag::STRING, 0, collection::SET, ""),
        ("counts", "", tag::INT, 0, collection::MAP, ""),
        ("place", "", kind::PART, 0, 0, "Place"),
        ("places", "", kind::PART, 0, collection::LIST, "Place"),
    ];
    let place: &[Field] = &[("x", "", tag::INT, 0, 0, ""), ("name", "", tag::STRING, flag::OPTIONAL, 0, "")];
    Store::open(&settings(path, 0, &[("Folder", false, folder), ("Note", false, note), ("Place", true, place)])).unwrap()
}

#[derive(Clone, Debug, PartialEq)]
struct Note {
    id: i64,
    any: String,
    size: Option<f64>,
    folder: Option<i64>,
    numbers: Vec<i64>,
    tags: Vec<String>,
    counts: Vec<(String, i64)>,
    place: Option<i64>,
    places: Vec<i64>,
}

fn note(id: i64) -> Note {
    Note {
        id,
        any: format!("note {id}"),
        size: None,
        folder: None,
        numbers: vec![],
        tags: vec![],
        counts: vec![],
        place: None,
        places: vec![],
    }
}

fn put(command: u8, note: &Note) -> Vec<u8> {
    let mut m = Message(vec![command]);
    u16(&mut m, NOTE);
    m.value(Value::Int(note.id)).unwrap();
    m.value(Value::String(&note.any)).unwrap();
    m.value(note.size.into()).unwrap();
    m.value(note.folder.into()).unwrap();
    m.u8(tag::LIST);
    m.u32(note.numbers.len() as u32);
    note.numbers.iter().for_each(|number| m.value(Value::Int(*number)).unwrap());
    m.u8(tag::LIST);
    m.u32(note.tags.len() as u32);
    note.tags.iter().for_each(|tag| m.value(Value::String(tag)).unwrap());
    m.u8(tag::MAP);
    m.u32(note.counts.len() as u32);
    for (key, count) in &note.counts {
        text(&mut m, key);
        m.value(Value::Int(*count)).unwrap();
    }
    let place = |m: &mut Message, x: i64| {
        m.u8(tag::PART);
        m.value(Value::Int(x)).unwrap();
        m.value(Value::Null).unwrap();
    };
    match note.place {
        Some(x) => place(&mut m, x),
        None => m.u8(tag::NULL),
    }
    m.u8(tag::LIST);
    m.u32(note.places.len() as u32);
    note.places.iter().for_each(|x| place(&mut m, *x));
    m.0
}

fn put_folder(id: i64, name: &str) -> Vec<u8> {
    let mut m = Message(vec![command::PUT]);
    u16(&mut m, FOLDER);
    m.value(Value::Int(id)).unwrap();
    m.value(Value::String(name)).unwrap();
    m.0
}

fn int(reader: &mut Reader) -> Option<i64> {
    match reader.value().unwrap() {
        Value::Int(value) => Some(value),
        Value::Null => None,
        other => panic!("{other:?} is no number"),
    }
}

fn notes(bytes: &[u8]) -> Vec<Note> {
    let r = &mut Reader::new(bytes);
    let string = |r: &mut Reader| match r.value().unwrap() {
        Value::String(text) => text.to_owned(),
        other => panic!("{other:?} is no text"),
    };
    let count = |r: &mut Reader, expected| {
        assert_eq!(r.u8().unwrap(), expected);
        r.u32().unwrap()
    };
    let place = |r: &mut Reader| match r.u8().unwrap() {
        tag::NULL => None,
        _ => {
            let x = int(r);
            assert_eq!(r.value().unwrap(), Value::Null);
            x
        }
    };
    let notes = (0..r.u32().unwrap())
        .map(|_| Note {
            id: int(r).unwrap(),
            any: string(r),
            size: match r.value().unwrap() {
                Value::Double(value) => Some(value),
                _ => None,
            },
            folder: int(r),
            numbers: (0..count(r, tag::LIST)).map(|_| int(r).unwrap()).collect(),
            tags: (0..count(r, tag::LIST)).map(|_| string(r)).collect(),
            counts: (0..count(r, tag::MAP)).map(|_| (r.text().unwrap().to_owned(), int(r).unwrap())).collect(),
            place: place(r),
            places: (0..count(r, tag::LIST)).map(|_| place(r).unwrap()).collect(),
        })
        .collect();
    r.end().unwrap();
    notes
}

fn query(what: u8, class: u16, condition: &str, arguments: &[Value], skip: u32, limit: u32) -> Vec<u8> {
    let mut m = Message(vec![what]);
    if (request::MIN..=request::AVERAGE).contains(&what) {
        text(&mut m, "id");
    }
    u16(&mut m, class);
    text(&mut m, condition);
    u16(&mut m, arguments.len() as u16);
    arguments.iter().for_each(|value| m.value(*value).unwrap());
    m.u32(skip);
    m.u32(limit);
    m.0
}

fn all() -> Vec<u8> {
    query(request::ROWS, NOTE, "", &[], 0, u32::MAX)
}

fn write(store: &Store, commands: &[Vec<u8>]) -> Result<()> {
    store.write(|tx| commands.iter().try_for_each(|command| tx.apply(command).map(drop)))
}

fn key_message(what: u8, class: u16, id: i64) -> Vec<u8> {
    let mut m = Message(vec![what]);
    u16(&mut m, class);
    m.value(Value::Int(id)).unwrap();
    m.0
}

fn full() -> Note {
    Note {
        size: Some(1.5),
        folder: Some(7),
        numbers: vec![1, 2, 3, 4],
        tags: vec!["a".into(), "b".into()],
        counts: vec![("x".into(), 1), ("y".into(), 2)],
        place: Some(3),
        places: vec![4, 5],
        ..note(1)
    }
}

#[test]
fn objects_come_back_as_they_were() {
    let directory = Directory::new("objects");
    let store = open(&directory.file());
    write(&store, &[put_folder(7, "Work"), put(command::INSERT, &full()), put(command::INSERT, &note(2))]).unwrap();
    assert_eq!(notes(&store.read(&all()).unwrap()), [full(), note(2)]);

    let changed = Note {
        size: None,
        folder: None,
        numbers: vec![1, 9, 8, 7, 4],
        tags: vec!["b".into(), "c".into()],
        counts: vec![("y".into(), 3), ("z".into(), 4)],
        place: Some(6),
        places: vec![5],
        ..note(1)
    };
    for next in [&changed, &full(), &Note { numbers: vec![4], places: vec![9, 4, 5, 6], ..full() }, &note(1)] {
        write(&store, &[put(command::UPDATE, next)]).unwrap();
        assert_eq!(notes(&store.read(&key_message(request::FIND, NOTE, 1)).unwrap()), [next.clone()]);
    }
    drop(store);
    assert_eq!(notes(&open(&directory.file()).read(&all()).unwrap()), [note(1), note(2)]);
}

#[test]
fn queries_have_conditions_orders_and_limits() {
    let directory = Directory::new("queries");
    let store = open(&directory.file());
    let commands: Vec<_> = [put_folder(7, "Work"), put(command::PUT, &full())]
        .into_iter()
        .chain((2..=10).map(|id| put(command::PUT, &note(id))))
        .collect();
    write(&store, &commands).unwrap();
    let ids = |request: Vec<u8>| notes(&store.read(&request).unwrap()).iter().map(|note| note.id).collect::<Vec<_>>();
    let rows = |text, arguments: &[Value], skip, limit| ids(query(request::ROWS, NOTE, text, arguments, skip, limit));

    assert_eq!(rows("`any` == $0", &["note 3".into()], 0, u32::MAX), [3]);
    assert_eq!(rows("`folder`.`name` == $0", &["Work".into()], 0, u32::MAX), [1]);
    assert_eq!(rows("`id` > $0 SORT(`id` DESC)", &[Value::Int(4)], 1, 3), [9, 8, 7]);
    assert_eq!(rows("`id` > $0", &[Value::Int(4)], 100, 3), []);
    let number = |what, text| store.read(&query(what, NOTE, text, &[], 0, u32::MAX)).unwrap().into_bytes();
    assert_eq!(number(request::COUNT, ""), 10u64.to_le_bytes());
    assert_eq!(Reader::new(&number(request::SUM, "")).value().unwrap(), Value::Int(55));
    assert_eq!(Reader::new(&number(request::MAX, "")).value().unwrap(), Value::Int(10));
    assert_eq!(Reader::new(&number(request::MIN, "`id` > 99")).value().unwrap(), Value::Null);
    assert_eq!(Reader::new(&number(request::AVERAGE, "")).value().unwrap(), Value::Double(5.5));

    store
        .write(|tx| {
            let mut delete = query(request::COUNT, NOTE, "`id` > 3", &[], 0, u32::MAX);
            delete[0] = command::DELETE_WHERE;
            let answer = tx.apply(&delete)?;
            assert_eq!(answer, 7u64.to_le_bytes());
            assert_eq!(tx.apply(&key_message(command::DELETE, NOTE, 2))?, [1]);
            assert_eq!(tx.apply(&key_message(command::DELETE, NOTE, 2))?, [0]);
            assert_eq!(notes(&tx.read(&all())?).len(), 2);
            // Others do not see that yet.
            assert_eq!(notes(&store.read(&all())?).len(), 10);
            Result::Ok(())
        })
        .unwrap();
    assert_eq!(ids(all()), [1, 3]);
}

#[test]
fn errors_change_nothing() {
    let directory = Directory::new("errors");
    let store = open(&directory.file());
    write(&store, &[put(command::PUT, &note(1))]).unwrap();
    let kind = |commands: &[Vec<u8>]| write(&store, commands).unwrap_err().kind;
    assert_eq!(kind(&[put(command::PUT, &note(2)), put(command::INSERT, &note(1))]), ErrorKind::DuplicateKey);
    assert_eq!(kind(&[put(command::UPDATE, &note(3))]), ErrorKind::NotFound);
    assert_eq!(kind(&[put(command::PUT, &Note { folder: Some(99), ..note(1) })]), ErrorKind::NotFound);
    assert_eq!(kind(&[vec![99]]), ErrorKind::InvalidArgument);
    let whole = put(command::PUT, &full());
    for len in 0..whole.len() {
        kind(&[whole[..len].to_vec()]);
    }
    assert_eq!(store.read(&query(request::ROWS, NOTE, "`nothing` == 1", &[], 0, 9)).unwrap_err().kind, ErrorKind::Query);
    assert_eq!(store.read(&query(request::ROWS, 2, "", &[], 0, 9)).unwrap_err().kind, ErrorKind::InvalidArgument);

    // A write in a write would wait for itself.
    let nested = store.write(|_| write(&store, &[]));
    assert_eq!(nested.unwrap_err().kind, ErrorKind::NotAllowed);

    // The program goes on after an error, but the note would only have a part of its values.
    let too_large = Note { any: "x".repeat(17 << 20), ..note(1) };
    let result = store.write(|tx| {
        tx.apply(&put(command::PUT, &too_large)).unwrap_err();
        Result::Ok(())
    });
    assert_eq!(result.unwrap_err().kind, ErrorKind::TooLarge);
    assert_eq!(notes(&store.read(&all()).unwrap()), [note(1)]);
}

fn watch(store: &Store, request: &[u8]) -> (u64, Receiver<core::result::Result<Vec<u8>, Error>>) {
    let (send, received) = channel();
    let deliver = move |answer: core::result::Result<&Arc<Answer>, &Error>| {
        let _ = send.send(answer.map(|answer| answer.to_vec()).map_err(Clone::clone));
    };
    (store.watch(request, Box::new(deliver)), received)
}

const SOON: Duration = Duration::from_secs(20);

#[test]
fn live_answers_follow_the_changes() {
    let directory = Directory::new("live");
    let store = open(&directory.file());
    let (id, found) = watch(&store, &query(request::ROWS, NOTE, "`id` < 10 SORT(`id` DESC)", &[], 0, u32::MAX));
    let (_, count) = watch(&store, &query(request::COUNT, NOTE, "", &[], 0, u32::MAX));
    let (_, one) = watch(&store, &key_message(request::FIND, NOTE, 2));
    let (_, wrong) = watch(&store, &query(request::ROWS, NOTE, "`nothing` == 1", &[], 0, 9));
    let next = |received: &Receiver<core::result::Result<Vec<u8>, Error>>| notes(&received.recv_timeout(SOON).unwrap().unwrap());
    assert_eq!(next(&found), []);
    assert_eq!(count.recv_timeout(SOON).unwrap().unwrap(), 0u64.to_le_bytes());
    assert_eq!(next(&one), []);
    assert_eq!(wrong.recv_timeout(SOON).unwrap().unwrap_err().kind, ErrorKind::Query);

    write(&store, &[put(command::PUT, &note(1))]).unwrap();
    assert_eq!(next(&found), [note(1)]);
    assert_eq!(count.recv_timeout(SOON).unwrap().unwrap(), 1u64.to_le_bytes());

    // The same values are no change, and an object that the query does not find is none either.
    write(&store, &[put(command::PUT, &note(1)), put(command::PUT, &note(20))]).unwrap();
    assert_eq!(count.recv_timeout(SOON).unwrap().unwrap(), 2u64.to_le_bytes());
    assert!(found.try_recv().is_err());

    // Another program writes to the file. Here it is another store.
    let other = open(&directory.file());
    write(&other, &[put(command::PUT, &note(2))]).unwrap();
    if cfg!(target_os = "wasi") {
        store.forget(0); // Without a thread, a store looks for changes when it is used.
    }
    assert_eq!(next(&found), [note(2), note(1)]);
    assert_eq!(next(&one), [note(2)]);
    assert_eq!(notes(&store.read(&all()).unwrap()).len(), 3);

    store.forget(id);
    // The function is gone when the thread has the order.
    assert!(found.recv_timeout(SOON).is_err_and(|error| error == std::sync::mpsc::RecvTimeoutError::Disconnected));
    drop(store);
    assert_eq!(one.recv_timeout(SOON).unwrap().unwrap_err().kind, ErrorKind::NotAllowed);
    assert!(one.recv_timeout(SOON).is_err());
}

/// The watch of the engine does not look into the parts of parts of parts of parts.
#[test]
fn live_answers_have_the_changes_of_all_parts() {
    let directory = Directory::new("parts");
    let number: Field = ("number", "", tag::INT, 0, 0, "");
    let names = ["A", "B", "C", "D"];
    let mut classes = vec![("Root", false, vec![("id", "", tag::INT, flag::KEY, 0, ""), ("parts", "", kind::PART, 0, collection::LIST, "A")])];
    for (index, name) in names.iter().enumerate() {
        let part = names.get(index + 1).map(|next| ("parts", "", kind::PART, 0, collection::LIST, *next));
        classes.push((name, true, part.into_iter().chain([number]).collect()));
    }
    let classes: Vec<_> = classes.iter().map(|(name, is_part, fields)| (*name, *is_part, &fields[..])).collect();
    let store = Store::open(&settings(&directory.file(), 0, &classes)).unwrap();
    let root = |number: i64| {
        let mut m = Message(vec![command::PUT, 0, 0]);
        m.value(Value::Int(1)).unwrap();
        for _ in names {
            m.u8(tag::LIST);
            m.0.extend_from_slice(&1u32.to_le_bytes());
            m.u8(tag::PART);
        }
        // The innermost part ends first.
        for number in [number, 0, 0, 0] {
            m.value(Value::Int(number)).unwrap();
        }
        m.0
    };
    let (_, live) = watch(&store, &query(request::ROWS, 0, "", &[], 0, u32::MAX));
    let next = || live.recv_timeout(SOON).unwrap().unwrap();
    next();
    for number in 1..4 {
        write(&store, &[root(number)]).unwrap();
        assert_eq!(next()[4..], root(number)[3..]);
    }
}

/// The inner write would wait for the outer one, which waits for it.
#[test]
fn a_write_in_a_write_to_the_same_file_is_an_error() {
    let directory = Directory::new("nested");
    // WebAssembly cannot know that two paths are for the same file.
    let another_path = if cfg!(target_os = "wasi") { directory.file() } else { directory.0.join(".").join("notes.nmdb") };
    let (store, same) = (open(&directory.file()), open(&another_path));
    let other = open(&directory.0.join("other.nmdb"));
    store
        .write(|_| {
            for store in [&store, &same] {
                assert_eq!(write(store, &[]).unwrap_err().kind, ErrorKind::NotAllowed);
            }
            write(&other, &[put(command::PUT, &note(1))])
        })
        .unwrap();
}

/// The first answer has all that the program has written before.
#[test]
fn the_first_live_answer_is_not_old() {
    let directory = Directory::new("first");
    let store = open(&directory.file());
    let (_, other) = watch(&store, &query(request::COUNT, NOTE, "", &[], 0, u32::MAX));
    let count = |received: &Receiver<core::result::Result<Vec<u8>, Error>>| {
        Reader::new(&received.recv_timeout(Duration::from_secs(60)).unwrap().unwrap()).u64().unwrap()
    };
    for id in 1..=100 {
        write(&store, &[put(command::PUT, &note(id))]).unwrap();
        let (watch_id, received) = watch(&store, &query(request::COUNT, NOTE, "", &[], 0, u32::MAX));
        assert_eq!(count(&received), id as u64);
        store.forget(watch_id);
    }
    // The older one gets the changes too.
    while count(&other) != 100 {}
}

/// Without threads, a store is for one thread.
#[cfg(not(target_os = "wasi"))]
#[test]
fn many_threads_use_one_store() {
    let directory = Directory::new("threads");
    let store = open(&directory.file());
    let (_, live) = watch(&store, &query(request::COUNT, NOTE, "", &[], 0, u32::MAX));
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let store = &store;
            scope.spawn(move || {
                for index in 0..25 {
                    let id = thread * 100 + index;
                    write(store, &[put(command::INSERT, &note(id))]).unwrap();
                    // A thread sees what it wrote.
                    assert_eq!(notes(&store.read(&key_message(request::FIND, NOTE, id)).unwrap()), [note(id)]);
                }
            });
        }
    });
    let mut last = Vec::new();
    while last != 100u64.to_le_bytes() {
        last = live.recv_timeout(SOON).unwrap().unwrap();
    }
}

/// There is always a newer version, and an order is done all the same.
#[cfg(not(target_os = "wasi"))]
#[test]
fn a_live_answer_that_always_writes_can_end() {
    let directory = Directory::new("busy");
    let (store, other) = (open(&directory.file()), open(&directory.file()));
    let (sender, received) = channel();
    let mut next = 0;
    let deliver = move |_: core::result::Result<&Arc<Answer>, &Error>| {
        next += 1;
        write(&other, &[put(command::INSERT, &note(next))]).unwrap();
        let _ = sender.send(next);
    };
    let id = store.watch(&query(request::COUNT, NOTE, "", &[], 0, u32::MAX), Box::new(deliver));
    while received.recv_timeout(SOON).unwrap() < 20 {}
    store.forget(id);
    let end = std::time::Instant::now() + SOON;
    while received.recv_timeout(SOON).is_ok() {
        assert!(std::time::Instant::now() < end, "the order waits for ever");
    }
}

#[test]
fn a_property_gets_a_new_name() {
    let directory = Directory::new("rename");
    let path = directory.file();
    let id: Field = ("id", "", tag::INT, flag::KEY, 0, "");
    let old: &[Field] = &[id, ("name", "", tag::STRING, 0, 0, "")];
    let new: &[Field] = &[id, ("title", "name", tag::STRING, 0, 0, ""), ("more", "", tag::INT, 0, 0, "")];
    let store = Store::open(&settings(&path, 0, &[("Folder", false, old)])).unwrap();
    write(&store, &[put_folder(1, "Work")]).unwrap();
    drop(store);
    // The version must be higher.
    assert_eq!(Store::open(&settings(&path, 0, &[("Folder", false, new)])).err().unwrap().kind, ErrorKind::Schema);
    for _ in 0..2 {
        let store = Store::open(&settings(&path, 1, &[("Folder", false, new)])).unwrap();
        let bytes = store.read(&query(request::ROWS, FOLDER, "", &[], 0, 9)).unwrap();
        let mut reader = Reader::new(&bytes[4..]);
        let values = [(); 3].map(|()| reader.value().unwrap());
        assert_eq!(values, [Value::Int(1), Value::String("Work"), Value::Int(0)]);
    }
    // A new file has no old name.
    let store = Store::open(&settings(&directory.0.join("new.nmdb"), 1, &[("Folder", false, new)])).unwrap();
    assert_eq!(store.read(&query(request::COUNT, FOLDER, "", &[], 0, 9)).unwrap()[..], 0u64.to_le_bytes());
}

#[test]
fn a_file_that_does_not_open_is_an_error() {
    let directory = Directory::new("open");
    std::fs::write(directory.file(), "this is no database, only a text that is a bit longer").unwrap();
    let id: Field = ("id", "", tag::INT, flag::KEY, 0, "");
    let error = Store::open(&settings(&directory.file(), 0, &[("Folder", false, &[id])])).err().unwrap();
    assert_eq!(error.kind, ErrorKind::InvalidFile);
    let no_key: Field = ("id", "", tag::INT, 0, 0, "");
    let error = Store::open(&settings(&directory.file(), 0, &[("Folder", false, &[no_key])])).err().unwrap();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}

#[test]
fn an_answer_can_have_a_limit() {
    let directory = Directory::new("limit");
    let id: Field = ("id", "", tag::INT, flag::KEY, 0, "");
    let fields: &[Field] = &[id, ("name", "", tag::STRING, 0, 0, "")];
    let store = Store::open_with_limits(&settings(&directory.file(), 0, &[("Folder", false, fields)]), Limits { max_answer: 100, ..Limits::default() }).unwrap();
    write(&store, &[put_folder(1, &"a".repeat(50)), put_folder(2, &"b".repeat(50))]).unwrap();
    assert!(store.read(&query(request::ROWS, FOLDER, "", &[], 0, 1)).is_ok());
    assert_eq!(store.read(&query(request::ROWS, FOLDER, "", &[], 0, 2)).unwrap_err().kind, ErrorKind::TooLarge);
    assert!(store.read(&query(request::COUNT, FOLDER, "", &[], 0, 2)).is_ok());
    assert!(store.read(&key_message(request::FIND, FOLDER, 1)).is_ok());

    write(&store, &[put_folder(3, &"c".repeat(100))]).unwrap();
    assert_eq!(store.read(&key_message(request::FIND, FOLDER, 3)).unwrap_err().kind, ErrorKind::TooLarge);
    write(&store, &[key_message(command::DELETE, FOLDER, 3)]).unwrap();
    // The live answers have the limit together. After an error, the same answer as before it is news again.
    let count = query(request::COUNT, FOLDER, "", &[], 0, 9);
    let (_, first) = watch(&store, &query(request::ROWS, FOLDER, "id == 1", &[], 0, 9));
    let (_, second) = watch(&store, &count);
    let (_, third) = watch(&store, &query(request::ROWS, FOLDER, "id == 2", &[], 0, 9));
    let answer = first.recv_timeout(SOON).unwrap().unwrap();
    assert_eq!(second.recv_timeout(SOON).unwrap().unwrap(), 2u64.to_le_bytes());
    assert_eq!(third.recv_timeout(SOON).unwrap().unwrap_err().kind, ErrorKind::TooLarge);
    write(&store, &[put_folder(1, &"a".repeat(150))]).unwrap();
    assert_eq!(first.recv_timeout(SOON).unwrap().unwrap_err().kind, ErrorKind::TooLarge);
    write(&store, &[put_folder(1, &"a".repeat(50))]).unwrap();
    assert_eq!(first.recv_timeout(SOON).unwrap().unwrap(), answer);
}

/// A condition that takes many seconds for the text of the folder 1.
fn slow(what: u8) -> Vec<u8> {
    query(what, FOLDER, "name LIKE $0", &[Value::String(&format!("*{}b", "a".repeat(200_000)))], 0, 9)
}

#[test]
fn a_store_can_have_a_time_limit() {
    let directory = Directory::new("time");
    let id: Field = ("id", "", tag::INT, flag::KEY, 0, "");
    let fields: &[Field] = &[id, ("name", "", tag::STRING, 0, 0, "")];
    // A slow computer needs less than this for the others.
    let limits = Limits { max_time: Some(Duration::from_secs(1)), ..Limits::default() };
    let store = Store::open_with_limits(&settings(&directory.file(), 0, &[("Folder", false, fields)]), limits).unwrap();
    write(&store, &[put_folder(1, &"a".repeat(8 << 20)), put_folder(2, "b")]).unwrap();
    let count = query(request::COUNT, FOLDER, "", &[], 0, 9);
    let is_count = |answer: &[u8], count: u64| assert_eq!(answer, count.to_le_bytes());

    let start = Instant::now();
    assert_eq!(store.read(&slow(request::COUNT)).unwrap_err().kind, ErrorKind::TimedOut);
    // Nothing of a write is saved, also if the program goes on after the error.
    let result = store.write(|tx| {
        tx.apply(&key_message(command::DELETE, FOLDER, 2))?;
        let mut delete = slow(request::COUNT);
        delete[0] = command::DELETE_WHERE;
        assert_eq!(tx.apply(&delete).unwrap_err().kind, ErrorKind::TimedOut);
        Ok::<_, Error>(())
    });
    assert_eq!(result.unwrap_err().kind, ErrorKind::TimedOut);
    // Each change is fast here, but there are too many.
    let mut changes = 0;
    let result = store.write(|tx| loop {
        tx.apply(&put_folder(3, "c"))?;
        changes += 1;
    });
    assert_eq!(result.map_err(|error: Error| error.kind), Err(ErrorKind::TimedOut));
    assert!(changes > 10);

    let (_, live) = watch(&store, &slow(request::ROWS));
    let (_, second) = watch(&store, &count);
    assert_eq!(live.recv_timeout(SOON).unwrap().unwrap_err().kind, ErrorKind::TimedOut);
    is_count(&second.recv_timeout(SOON).unwrap().unwrap(), 2);
    assert!(start.elapsed() < Duration::from_secs(12), "{:?}", start.elapsed());

    // The others go on, and the slow one is gone.
    write(&store, &[put_folder(4, "d")]).unwrap();
    is_count(&second.recv_timeout(SOON).unwrap().unwrap(), 3);
    write(&store, &[put_folder(4, "e")]).unwrap();
    write(&store, &[put_folder(5, "e")]).unwrap();
    // The answer that is the same was not sent.
    is_count(&second.recv_timeout(SOON).unwrap().unwrap(), 4);
    assert!(live.try_recv().is_err());
    is_count(&store.read(&count).unwrap(), 4);
}

#[test]
fn all_answers_count_as_memory() {
    let directory = Directory::new("memory");
    let id: Field = ("id", "", tag::INT, flag::KEY, 0, "");
    let fields: &[Field] = &[id, ("name", "", tag::STRING, 0, 0, ""), ("numbers", "", tag::INT, 0, collection::LIST, "")];
    let memory = Memory::new(130_000);
    let limits = Limits { memory: memory.clone(), ..Limits::default() };
    let store = Store::open_with_limits(&settings(&directory.file(), 0, &[("Folder", false, fields)]), limits).unwrap();
    let put = |id: i64, len: usize, numbers: u32| {
        let mut message = Message(put_folder(id, &"a".repeat(len)));
        message.u8(tag::LIST);
        message.u32(numbers);
        (0..numbers).for_each(|_| message.value(Value::Int(1)).unwrap());
        write(&store, &[message.0]).unwrap();
    };
    put(1, 30_000, 0);
    let find = key_message(request::FIND, FOLDER, 1);
    let first = store.read(&find).unwrap();
    assert!((first.len()..40_000).contains(&memory.used()), "{}", memory.used());

    // A watch keeps its answer, also if somebody else still needs the one before.
    let (send, received) = channel();
    let deliver = move |answer: core::result::Result<&Arc<Answer>, &Error>| send.send(answer.cloned().map_err(Clone::clone)).unwrap();
    let id = store.watch(&find, Box::new(deliver));
    let second = received.recv_timeout(SOON).unwrap().unwrap();
    put(1, 30_001, 0);
    let third = received.recv_timeout(SOON).unwrap().unwrap();
    assert!((90_000..=100_000).contains(&memory.used()), "{}", memory.used());
    // Now there is no room for another one, until one of them is gone.
    assert_eq!(store.read(&find).unwrap_err().kind, ErrorKind::OutOfMemory);
    assert!(store.read(&query(request::COUNT, FOLDER, "", &[], 0, 9)).is_ok());
    drop(second);
    assert!(store.read(&find).is_ok());
    store.forget(id);
    drop((first, third));
    let start = Instant::now();
    while memory.used() > 0 && start.elapsed() < SOON {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(memory.used(), 0);

    // It would never fit. The bytes of the second one would, but not what it needs before.
    put(1, 130_000, 0);
    assert_eq!(store.read(&find).unwrap_err().kind, ErrorKind::TooLarge);
    put(1, 0, 5_000);
    assert_eq!(store.read(&find).unwrap_err().kind, ErrorKind::TooLarge);
    assert_eq!(memory.used(), 0);
}
