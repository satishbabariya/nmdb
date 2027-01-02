# nmdb for web browsers

A database in the storage of the browser. It is the same engine and the same file as on computers and phones, as WebAssembly. Nothing leaves the
browser: there is no server, and no connection is needed.

**This is a first version.** The API will change between 0.1 and 1.0, but files stay readable.

```
npm install https://github.com/satishbabariya/nmdb/releases/download/v0.1.0/nmdb-0.1.0.tgz
```

The package is in the [releases](https://github.com/satishbabariya/nmdb/releases) on GitHub, and not in the registry of npm: a package with the name `nmdb` there is
not this one. `package.json` then has the address, so a newer version needs the same command with its address.

```js
import { openDatabase } from "nmdb";

const db = await openDatabase("notes", {
  version: 1,
  classes: {
    Note: {
      properties: {
        id: { type: "uuid", key: true },
        title: "string",
        created: "date",
      },
    },
  },
});

await db.write({ insert: "Note", value: { id: crypto.randomUUID(), title: "Milk", created: new Date() } });
const { rows } = await db.read({ from: "Note", where: "title CONTAINS[c] $0", arguments: ["milk"], sort: ["-created"] });
const stop = db.live({ from: "Note", sort: ["-created"] }, ({ rows }) => draw(rows));
```

- `read`, `write` and `live` are as in the client of [`nmdb-server`](https://github.com/satishbabariya/nmdb/tree/main/crates/nmdb-server#requests). Its guide describes the classes, the queries
  and the changes. Here, an answer has all rows if the query has no `limit`.
- `live` calls the function at once, and again when the answer can be another one, also after a write in another tab. Give it an array to get answers
  that are of the same moment.
- `write` is done when the data is in the file. All changes of a call are made, or none.
- All tabs of a site share a database. They must have the same classes: if you change them, make `version` higher. A tab with the older version then
  gets the error `outdated`, and needs to load the page again.
- `openDatabase(name, classes, { inMemory: true })` has the data only in this page.
- `db.export()` is the file, and `importDatabase(name, bytes)` makes a database of one. Apps with nmdb for Rust, Swift and Kotlin can open it.
- `db.close()`, and then `deleteDatabase(name)`, deletes it.

## Try it

It needs Rust, and Node.js 24 to serve and test it:

```
rustup target add wasm32-wasip1
rustup component add rust-src
web/build.sh
node web/test/serve.mjs
```

Then open `http://localhost:8000/example/` in two tabs.

`npm install`, `npx playwright install` and `BROWSERS=chromium,firefox,webkit npm test` in this folder run the tests.

## For your own app

- Bundlers such as Vite find the worker and `nmdb.wasm` by the `new URL(…, import.meta.url)` in the code. Without a bundler, copy `src` and `nmdb.wasm`
  of the package, next to each other, to your site, and import `src/nmdb.js`.
  `nmdb.wasm` has 3.5 MB, and about 1.1 MB when the server compresses it.
- Keep `LICENSE`, `NOTICE` and `THIRD-PARTY-NOTICES`, with the files that you copy.
- The page needs HTTPS, or `localhost`. It needs no special headers. With a content security policy, it needs `script-src 'wasm-unsafe-eval'` and
  `worker-src 'self'`.
- It needs a browser from 2023 or newer, such as Chrome 108, Firefox 114 or Safari 16.4. In a private window, some have no place for files:
  `openDatabase` fails with `unavailable` then, and `inMemory` still works.
- **A browser can delete the data of a site** when it needs the space, and Safari deletes that of sites that were not used for a week. Ask with
  `navigator.storage.persist()`, and keep a copy of what must not be lost somewhere else.

## Errors

They are an `NmdbError` with a `kind`. Those of queries and changes are as in `nmdb-server`. These are only here:

| `kind` | What happened |
|---|---|
| `outdated` | another tab has a newer `version` |
| `otherClasses` | another tab has other classes with the same `version` |
| `interrupted` | the tab that had the file was closed during this write. It can be saved or not, so repeat only what can happen twice, such as `put` |
| `unavailable` | the browser has no place for files |
| `noSpace` | the browser gives the site no more space |
| `inUse` | `deleteDatabase` or `importDatabase` for a database that is open |

## How it works

The database is in a worker, so that the page is never stopped by it. One worker of all tabs has the file, and the others send it their requests. When
its tab is closed or hidden, another one goes on. So an app with several tabs needs no more memory for each.

The parts of the file that were used are in memory while it is open. So this is for databases up to some hundred MB, and not for more.

## What is not there

- Encrypted files, and changes of old data by own code when the version changes.
- Typed classes for TypeScript: rows are plain objects.
- The sync of changes with a server.
