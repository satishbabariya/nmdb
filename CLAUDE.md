# nmdb

A database for apps in Rust. `crates/nmdb` is the public API, `crates/nmdb-core` the engine, `crates/nmdb-macros` the macro
`#[derive(Model)]`, and `examples/notes` a program that uses it. The API is in `crates/nmdb-core/src/api`: `typed` is for structs, and the
rest, with names as texts, is `nmdb::dynamic`.

`swift/` (with `Package.swift`) and `kotlin/` are the versions for those languages. Both use `crates/nmdb-bridge`, which sends whole objects and results
as bytes (the format is in its `wire.rs`), through `crates/nmdb-c` for Swift and `crates/nmdb-jni` for Kotlin. A change of the format needs one in
`Wire.swift` and `Wire.kt`. Their guides have examples, which `GuideTests.swift` and `GuideTest.kt` run.

`web/` is the version for web browsers. `crates/nmdb-web` is the engine for it as WebAssembly, with JSON in and out, and the JavaScript in `web/src`
has the file, the worker and the tabs. The system for the engine is `crates/nmdb-core/src/system/wasi.rs`.

`crates/nmdb-server` is a prototype of a server: a database for each user, over HTTP. Its client for JavaScript is `src/nmdb.js`, which
`tests/server.rs` runs in Node.js. The JSON for it and for `web/` is in `crates/nmdb-json`, which makes it of the bytes of `nmdb-bridge`.

## What decides if a change is right

- `cargo test --release --workspace` runs the tests of this repository.
- `cargo build --release -p nmdb-c && swift test` runs those for Swift on Linux. On a Mac, run `swift/build.sh macos` first.
- `cd kotlin && ./gradlew test` runs those for Kotlin.
- `web/cargo.sh test --release -p nmdb-core -p nmdb -p nmdb-bridge --lib --test api --test typed --test store` runs those of the engine as
  WebAssembly. It needs Node.js 24. `web/build.sh && cd web && npm test` runs those in browsers.
- The engine must write the same files as Realm Core 14.14 in C++, byte for byte, except for bytes that nothing uses. That comparison needs the
  C++ source, so it is in [realm-rust](https://github.com/satishbabariya/realm-rust), which has this repository as the submodule `nmdb/`. The
  job `compare` runs `make verify` there with your commit. To run it yourself, check out realm-rust with its submodules, put your commit in
  `nmdb/`, and run `make verify`.
- A change that needs one in realm-rust too uses a branch of the same name there: `compare` takes that branch if it exists. Merge this one
  first, then set the submodule in realm-rust to the merged commit, and merge that.

realm-rust compiles the source files of the engine into its C API (`crates/realm-capi` there), through `crates/nmdb-core/src/modules.rs`. So a new
module needs a line in `modules.rs`, and an item that only the C API uses is not dead code.

## Rules

- The rules for unsafe code are in `.claude/rules/unsafe-rust.md`.
- "Realm" is a trademark of MongoDB, Inc. Do not use it in names or messages. A comment can name the C++ file that code comes from, and NOTICE
  and THIRD-PARTY-NOTICES must stay.
- libstdc++ is under the GPL: copy its behaviour where a file depends on it, never its source.
- Do not publish to crates.io or another registry of packages until Satish says so. The workflow `release` publishes the crates, and
  puts the package of `web/` in the release on GitHub. It is not on npm. Each version needs the same number in `Cargo.toml` (three times), in
  `web/package.json` with its lock file, in `CHANGELOG.md`, and in the addresses of the package in `README.md` and `web/README.md`.

## Words in the comments

"C++" and "the oracle" are Realm Core. "The hybrid" is Realm Core with its engine replaced by this one. `migration/`, `harness/`, JOURNAL and the
`make` commands are in realm-rust.
