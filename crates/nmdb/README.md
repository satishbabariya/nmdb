# nmdb

A database in one file, with objects, links and queries. It is a port of realm-core 14.14 to Rust, and reads and writes the same files as the
SDKs that use realm-core. It is an independent project, which MongoDB, the owner of Realm, does not make or support.

```rust,no_run
use nmdb::{Config, Key, Model};

#[derive(Model)]
struct Person {
    #[key]
    id: i64,
    #[index]
    name: String,
    age: Option<i64>,
    friends: Vec<Key<Person>>,
}

fn main() -> nmdb::Result<()> {
    let mut database = Config::new("people.nmdb").model::<Person>().open()?;

    database.write(|tx| {
        let ada = tx.put(&Person { id: 1, name: "Ada".into(), age: Some(36), friends: vec![] })?;
        tx.put(&Person { id: 2, name: "Alan".into(), age: None, friends: vec![ada] })?;
        nmdb::Result::Ok(())
    })?;

    for person in &database.query::<Person>().filter(|p| p.friends.any_is(|friend| friend.age.gt(30))).run()? {
        println!("{}", person?.name()?);
    }
    Ok(())
}
```

- **A struct is a class of objects, and a closure is a condition.** The compiler finds a wrong name or type in either.
- **The API has no unsafe functions.** The compiler rejects a program that uses an object after a write that could have deleted it.
- It has lists, sets, dictionaries, embedded objects, links, text search, migrations, encryption, frozen versions for other threads, and
  notifications of changes.
- `nmdb::dynamic` finds classes and properties by their names, for migrations and for tools that read any file.
- It has no sync with a server.

[`examples/notes`](../../examples/notes) is a whole program with it: notes in the terminal and in the browser.

## How to use it

It is not on crates.io. Until it is, name the repository:

```toml
[dependencies]
nmdb = { git = "https://github.com/satishbabariya/nmdb" }
```

It runs on Linux, macOS, Windows (10, version 1803, or later), iOS and Android. It needs no C or C++ library but that of the system.

- **Open a database where you need it,** such as for each request of a server. A database is for one thread, and opening it takes microseconds
  if another one has the file open. The file cannot use the space of the version that an open database shows, so call `refresh` in one that
  stays open for long.
- **A text or a binary value has less than 16 MiB.** Put larger data in several values, or in files of its own.

`cargo doc -p nmdb --open` shows the documentation, and `cargo test --release -p nmdb` runs the tests.
