# nmdb-server

A small server that you run yourself. Each user of an app, or each customer or household, has a database, which is one file. Apps read and write it
over HTTP, and see the changes of others at once.

**This is a prototype.** It shows what a server with nmdb can be. The requests will change, and nobody has used it for real data.

## Try it

```
cargo build --release -p nmdb-server
mkdir data
cp crates/nmdb-server/example/classes.json data
target/release/nmdb-server token data home
target/release/nmdb-server serve data --web crates/nmdb-server/example/web
```

The third command prints a token for the database `home`. Open `http://127.0.0.1:7700/#home:` with the token after it in two windows. It is a
shopping list, and each window shows what the other one changes.

## Classes

All databases of a server have the classes in `classes.json`:

```json
{
  "version": 1,
  "classes": {
    "Note": {
      "properties": {
        "id": { "type": "uuid", "key": true },
        "title": { "type": "string", "index": true },
        "created": "date",
        "stars": { "type": "int", "optional": true },
        "folder": "Folder",
        "tags": { "type": "string", "set": true },
        "places": { "type": "Place", "list": true }
      }
    },
    "Folder": { "properties": { "name": { "type": "string", "key": true } } },
    "Place": { "part": true, "properties": { "x": "double", "y": "double" } }
  }
}
```

- The types are `int`, `bool`, `float`, `double`, `string`, `binary`, `date`, `objectId`, `uuid` and `decimal`, and the names of classes.
- A property with the name of a class is a link, or a part of the object if the class has `"part": true`. Each class that is not a part has one
  primary key, with `"key": true`.
- A property can also be `optional`, a `list`, a `set` or a `map`, and have an `index`, or `fullText` for a search in its words.
- **If you change the classes, make `version` higher** and start the server again. Each database changes when it is opened the next time. Values of
  properties that are gone are deleted. `"was": "title"` says that a property had the name `title` before, and keeps its values.

## Tokens

A request has the header `Authorization: Bearer <token>`. There are three kinds:

| Command | What it is for |
|---|---|
| `nmdb-server token data ada` | to read and write the database `ada`, for the app of a user |
| `nmdb-server token data ada --read-only` | to read it |
| `nmdb-server token data --admin` | all databases, and to make tokens, for your own backend. An app must never have it |

A new token for a database also makes the database. `nmdb-server revoke data ada` makes all its tokens invalid, also while the server runs. The server
keeps only a hash of each token, so it cannot show one again.

There are no users and passwords here. Your backend signs a user in, and then asks for a token with the one for all databases.

## Requests

All bodies are JSON.

| Request | What it does |
|---|---|
| `POST /v1/databases/ada/read` | answers a query |
| `POST /v1/databases/ada/write` | makes changes: all of them, or none |
| `POST /v1/databases/ada/live` | answers queries, and again each time that an answer changes |
| `POST /v1/databases/ada/tokens` | makes a token, and the database: `{}` or `{"readOnly": true}`. Needs the token for all databases |
| `DELETE /v1/databases/ada/tokens` | makes the tokens of the database invalid. Needs the token for all databases |
| `DELETE /v1/token` | makes the token of this request invalid, to sign out |
| `GET /health` | answers `ok` |

### Read

```json
{ "from": "Note", "where": "title CONTAINS $0 AND created > $1", "arguments": ["milk", { "date": "2027-01-01T00:00:00Z" }],
  "sort": ["-created"], "skip": 0, "limit": 20 }
```

The answer is `{"rows": [...], "more": true}`. `more` says that there are more rows than the limit, which is 1000 if there is none in the query, and at
most 10000. Instead of rows, a query can ask for:

- `"key": "…"`: the object with this primary key, as `{"row": {...}}`, or `{"row": null}`
- `"count": true`: `{"count": 3}`
- `"min"`, `"max"`, `"sum"` or `"average"`, with the name of a property: `{"value": 4.5}`

Put values in `arguments` and not in the text, so that nobody can change the condition with them. Those that JSON does not have are `{"date": …}`,
`{"uuid": …}`, `{"binary": …}`, `{"objectId": …}` and `{"decimal": …}`. A condition can follow links (`folder.name == 'Home'`), look into
collections (`ANY tags == 'a'`), and search (`title LIKE '*milk*'`). A name that the language also uses needs backticks: `` `any` == 1 ``.

### Write

```json
{ "changes": [
  { "insert": "Note", "value": { "id": "…", "title": "Milk", "created": "2027-01-01T12:00:00Z" } },
  { "update": "Note", "value": { "id": "…", "title": "Bread" } },
  { "put": "Folder", "value": { "name": "Home" } },
  { "delete": "Note", "key": "…" },
  { "deleteWhere": "Note", "where": "created < $0", "arguments": [{ "date": "2020-01-01T00:00:00Z" }] }
] }
```

They are made in this order, and each sees the ones before it.

- `insert` fails if the key is there already. `put` replaces the whole object then. `update` changes only the properties that it has.
- `expect` changes nothing. If another number of objects has the condition, the request fails with the status 409, and none of its changes is made. With
  that, nobody overwrites what someone else changed since the last read:

  ```json
  { "changes": [
    { "expect": "Note", "where": "id == $0 AND stars == 3", "arguments": [{ "uuid": "…" }], "count": 1 },
    { "update": "Note", "value": { "id": "…", "stars": 4 } }
  ] }
  ```

- An answer comes after the data is on the disk. If the connection is lost before it, the client cannot know if the changes were made, so repeat only
  what can happen twice, such as `put`, or an `insert` with the same key.

### Live

`{"queries": [{...}, {...}]}` answers with [server-sent events](https://developer.mozilla.org/docs/Web/API/Server-sent_events). Each has the whole new
answer to one query: `data: {"query": 0, "answer": {"rows": [...], "more": false}}`. A client that reads slowly gets only the newest one.

### Values

A date is a text such as `2027-01-31T12:00:00Z`, `binary` is Base64, and a `decimal` is a text. A link is the primary key of the other object. An `int`
has 64 bits, but a number in JavaScript is only exact up to 2^53: send a larger one as a text, and do not read one with JavaScript.

### Errors

`{"error": {"kind": "duplicateKey", "message": "changes[0]: …"}}`, with a status of HTTP. Programs can use `kind`. The message is for people.

- `timedOut` (400): the query or the changes took longer than the server allows. The same request will take as long again.
- `tooLarge` (400 or 413): the answer or the request is larger than what the server allows. Ask for less at a time.
- `busy` (503): others use the memory now. The same request can work later.

## JavaScript

The server has the client at `/nmdb.js`, for browsers and Node.js:

```js
import { Nmdb } from "/nmdb.js";

const db = new Nmdb({ database: "ada", token });
await db.write({ insert: "Note", value: { id: crypto.randomUUID(), title: "Milk", created: new Date() } });
const { rows } = await db.read({ from: "Note", where: "created < $0", arguments: [new Date()] });
const stop = db.live({ from: "Note", sort: ["-created"] }, ({ rows }) => draw(rows));
```

`live` connects again if the connection is lost. A browser opens only six connections to a server without HTTP/2, so give `live` an array of queries
instead of calling it for each.

If the page is on another address than the server, `--allow-origin https://app.example` allows it.

## Before others can reach it

- The server has no encryption of its own, and answers only this computer if you do not give another `--address`. Put a proxy with TLS in front, such as
  Caddy or nginx. That one also has to limit how many requests and connections a client has.
- A query, a live answer and all changes of a write have 10 seconds each. `--query-seconds 2` changes that. One database has at most four reads and one
  write at the same time.
- All requests and answers together use at most 1024 MB of memory, and those of one database 256 MB. `--memory 4096` changes the first. An answer counts
  as long as the server needs it, also while it is on its way. A client that takes less than about 128 KB in a second loses its connection when an answer
  is large. One answer, and all live answers of a database together, have at most 64 MB.
- What a query needs while it runs is not counted: some bytes for each object that it finds, and more to sort them. A write also needs memory for the
  parts of the file that it changes. So leave some memory free, and do not let a stranger's database grow without an end.
- An open database needs three open files and two threads. It is closed when nobody used it for a minute. Allow enough files, such as with
  `ulimit -n 20000`.
- To make a backup, stop the server and copy the folder.

## What is not there

- Rules for parts of a database: a token is for all of it. Share data by a database that more than one user has a token for.
- Queries over several databases.
- Apps that work without a connection and send their changes later.
- Clients for Swift, Kotlin and Rust.
- To delete a database, to copy one while the server runs, and to encrypt the files.
- More than one server for the same data.
