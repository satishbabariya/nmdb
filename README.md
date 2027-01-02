# nmdb

nmdb is a database for apps, written in Rust. It keeps objects, links between them, and queries over them in one file, and it needs no server.

The guides are in [`crates/nmdb`](crates/nmdb) for Rust, [`swift`](swift) for Swift, [`kotlin`](kotlin) for Kotlin and [`web`](web) for
JavaScript in browsers.
[`examples/notes`](examples/notes) is a whole program that uses it: notes in the terminal and in the browser.

**It is a first version.** The API will change between 0.1 and 1.0, but files stay readable. It runs on Linux, macOS, Windows, iOS and Android, and
in web browsers. The tests run on all of them, but with an emulator and a simulator, and not on real phones yet.

| For | How to get it |
|---|---|
| Rust | `cargo add nmdb` |
| Web browsers | `npm install https://github.com/satishbabariya/nmdb/releases/download/v0.1.0/nmdb-0.1.0.tgz` |
| Swift, Kotlin | from this repository: the guides show how to build it. Packages come later |
| A server | from this repository. It is a prototype |

[CHANGELOG.md](CHANGELOG.md) has the changes of each version.

- **A struct is a class of objects, and a closure is a condition of a query.** The compiler finds a wrong name or type in either.
- **Screens follow the data.** In SwiftUI and Compose, a view with a query is drawn again when its results change.
- **The API for Rust has no unsafe functions.** The compiler rejects a program that uses an object after a write that could have deleted it.
- **Several programs can use one file at the same time,** and each can wait for the changes of the others.
- **It can encrypt files,** search in texts, and change old files to new classes.

```
git clone https://github.com/satishbabariya/nmdb
cd nmdb
cargo test --release --workspace
```

[`crates/nmdb-server`](crates/nmdb-server) is a prototype of a server, for apps that keep the data of each user in a database of its own.

## Where it comes from

The engine began as a translation of [Realm Core](https://github.com/realm/realm-core) from C++ to Rust, and it reads and writes the same files. nmdb is
an independent project: it is not connected to Realm or MongoDB, Inc., which owns that trademark.

Each change is compared with the original in C++: both do the same work, and their files must be the same, byte for byte, except for bytes that
nothing uses. The comparison is in [realm-rust](https://github.com/satishbabariya/realm-rust), where the translation was made, and the
checks of this repository run it. The comments in the engine name the files of Realm Core that it comes from.

## License

Apache License 2.0. See [LICENSE](LICENSE), [NOTICE](NOTICE) and [THIRD-PARTY-NOTICES](THIRD-PARTY-NOTICES).
