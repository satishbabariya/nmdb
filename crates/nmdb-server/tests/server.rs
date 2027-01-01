//! Runs the server as a person would, and sends it requests over the network.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const CLASSES: &str = r#"{
  "classes": {
    "Note": { "properties": {
      "id": { "type": "int", "key": true },
      "title": { "type": "string", "index": true },
      "size": { "type": "double", "optional": true },
      "ratio": { "type": "float", "optional": true },
      "created": { "type": "date", "optional": true },
      "data": { "type": "binary", "optional": true },
      "uuid": { "type": "uuid", "optional": true },
      "oid": { "type": "objectId", "optional": true },
      "price": { "type": "decimal", "optional": true },
      "folder": "Folder",
      "tags": { "type": "string", "set": true },
      "numbers": { "type": "int", "list": true, "optional": true },
      "counts": { "type": "int", "map": true },
      "related": { "type": "Note", "list": true },
      "place": "Place",
      "places": { "type": "Place", "list": true }
    } },
    "Folder": { "properties": { "name": { "type": "string", "key": true } } },
    "Place": { "part": true, "properties": { "x": "double", "label": { "type": "string", "optional": true } } }
  }
}"#;

/// The folder of a server. It is deleted at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(test: &str) -> Self {
        let path = std::env::temp_dir().join(format!("nmdb-server-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("classes.json"), CLASSES).unwrap();
        Folder(path)
    }

    fn command(&self, command: &str, rest: &[&str]) -> Command {
        let mut program = Command::new(env!("CARGO_BIN_EXE_nmdb-server"));
        program.arg(command).arg(&self.0).args(rest).stdin(Stdio::null());
        program
    }

    /// The first line that the program prints
    fn run(&self, command: &str, rest: &[&str]) -> String {
        let output = self.command(command, rest).output().unwrap();
        assert!(output.status.success() && output.stderr.is_empty(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }

    fn serve(&self) -> Server {
        self.serve_with(&[])
    }

    fn serve_with(&self, rest: &[&str]) -> Server {
        let mut child = self.command("serve", &[&["--address", "127.0.0.1:0"], rest].concat()).stdout(Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
        Server { child, url: line.trim_end().strip_prefix("The server is at ").unwrap().into() }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server {
    child: Child,
    url: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn client(&self, database: &str, token: &str) -> Client {
        let agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        Client { agent, server: self.url.clone(), url: format!("{}/v1/databases/{database}", self.url), token: format!("Bearer {token}") }
    }
}

#[derive(Clone)]
struct Client {
    agent: ureq::Agent,
    server: String,
    url: String,
    token: String,
}

impl Client {
    fn try_send(&self, what: &str, body: &str) -> Result<(u16, Value), ureq::Error> {
        let mut response = self.agent.post(format!("{}/{what}", self.url)).header("authorization", &self.token).send(body)?;
        let text = response.body_mut().with_config().limit(200 << 20).read_to_string()?;
        Ok((response.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::String(text))))
    }

    fn send(&self, what: &str, body: Value) -> Value {
        let (status, answer) = self.try_send(what, &body.to_string()).unwrap();
        assert_eq!(status, 200, "{body}: {answer}");
        answer
    }

    /// The status and the name of an error.
    fn fails(&self, what: &str, body: Value) -> (u16, String) {
        let (status, answer) = self.try_send(what, &body.to_string()).unwrap();
        assert_ne!(status, 200, "{body}: {answer}");
        assert!(!answer["error"]["message"].as_str().unwrap().is_empty());
        (status, answer["error"]["kind"].as_str().unwrap().into())
    }

    fn message(&self, what: &str, body: Value) -> String {
        self.try_send(what, &body.to_string()).unwrap().1["error"]["message"].as_str().unwrap().into()
    }

    fn write(&self, changes: Value) -> Value {
        self.send("write", json!({ "changes": changes }))["results"].take()
    }

    fn rows(&self, query: Value) -> Value {
        self.send("read", query)["rows"].take()
    }

    fn count(&self, query: &str) -> Value {
        self.send("read", json!({ "from": "Note", "where": query, "count": true }))["count"].take()
    }

    fn delete(&self, path: &str) -> (u16, Value) {
        let mut response = self.agent.delete(format!("{}{path}", self.server)).header("authorization", &self.token).call().unwrap();
        let text = response.body_mut().read_to_string().unwrap();
        (response.status().as_u16(), serde_json::from_str(&text).unwrap())
    }

    fn live(&self, queries: Value) -> Events {
        let body = json!({ "queries": queries }).to_string();
        let response = self.agent.post(format!("{}/live", self.url)).header("authorization", &self.token).send(body).unwrap();
        assert_eq!(response.status(), 200);
        Events(BufReader::new(Box::new(response.into_body().into_reader())))
    }
}

struct Events(BufReader<Box<dyn Read + Send>>);

impl Iterator for Events {
    type Item = Value;

    fn next(&mut self) -> Option<Value> {
        loop {
            let mut line = String::new();
            if self.0.read_line(&mut line).unwrap_or(0) == 0 {
                return None;
            }
            if let Some(data) = line.strip_prefix("data: ") {
                return Some(serde_json::from_str(data).unwrap());
            }
        }
    }
}

/// A server with one database, and a client for it.
fn start(test: &str) -> (Folder, Server, Client) {
    let folder = Folder::new(test);
    let token = folder.run("token", &["ada"]);
    let server = folder.serve();
    let client = server.client("ada", &token);
    (folder, server, client)
}

fn note(id: i64, title: &str) -> Value {
    json!({ "id": id, "title": title })
}

#[test]
fn all_types_of_values_come_back() {
    let (_folder, _server, ada) = start("types");
    let full = json!({
        "id": -5, "title": "Größe \"1\"\n", "size": 0.1, "ratio": 0.1, "created": "1969-12-31T23:59:58.500Z", "data": "AJ+Slg==",
        "uuid": "00112233-4455-6677-8899-aabbccddeeff", "oid": "00112233445566778899aabb", "price": "12.30", "folder": "Home",
        "tags": ["a", "b"], "numbers": [3, null, 1], "counts": { "x": 1, "ü": 2 }, "related": [7],
        "place": { "x": 1.5, "label": null }, "places": [{ "x": 2.0, "label": "b" }, { "x": -3.0, "label": null }],
    });
    let empty = json!({
        "id": 7, "title": "", "size": null, "ratio": null, "created": null, "data": null, "uuid": null, "oid": null, "price": null,
        "folder": null, "tags": [], "numbers": [], "counts": {}, "related": [], "place": null, "places": [],
    });
    let results = ada.write(json!([
        { "insert": "Folder", "value": { "name": "Home" } }, { "insert": "Note", "value": note(7, "") }, { "put": "Note", "value": full },
    ]));
    assert_eq!(results, json!([{ "new": true }, { "new": true }, { "new": true }]));
    assert_eq!(ada.rows(json!({ "from": "Note", "sort": ["id"] })), json!([full, empty]));
    assert_eq!(ada.send("read", json!({ "from": "Note", "key": -5 })), json!({ "row": full }));
    assert_eq!(ada.send("read", json!({ "from": "Note", "key": 6 })), json!({ "row": null }));

    // Each type as an argument.
    for (condition, argument) in [
        ("size == $0", json!(0.1)),
        ("created == $0", json!({ "date": "1970-01-01T00:59:58.5+01:00" })),
        ("data == $0", json!({ "binary": "AJ+Slg==" })),
        ("uuid == $0", json!({ "uuid": "00112233-4455-6677-8899-AABBCCDDEEFF" })),
        ("oid == $0", json!({ "objectId": "00112233445566778899aabb" })),
        ("price == $0", json!({ "decimal": "12.3" })),
        ("folder.name == $0", json!("Home")),
        ("ANY tags == $0", json!("b")),
        ("ANY related.id == $0", json!(7)),
        ("places.x == $0", json!(-3)),
    ] {
        let found = ada.rows(json!({ "from": "Note", "where": condition, "arguments": [argument] }));
        assert_eq!((found.as_array().unwrap().len(), &found[0]["id"]), (1, &json!(-5)), "{condition}");
    }

    // Values at the limits, and those that JSON has no numbers for.
    ada.write(json!([{ "update": "Note", "value": { "id": 7, "size": "-Infinity", "created": "9999-12-31T23:59:59.999999999Z" } },
        { "insert": "Note", "value": { "id": i64::MIN.to_string(), "title": "low", "size": 1e300 } }]));
    let found = ada.rows(json!({ "from": "Note", "where": "size < 0 OR id < -5", "sort": ["-id"] }));
    assert_eq!((&found[0]["size"], &found[0]["created"]), (&json!("-Infinity"), &json!("9999-12-31T23:59:59.999999999Z")));
    assert_eq!((&found[1]["id"], &found[1]["size"]), (&json!(i64::MIN), &json!(1e300)));
}

#[test]
fn queries() {
    let (_folder, _server, ada) = start("queries");
    let notes = (0..1500).map(|id| json!({ "put": "Note", "value": { "id": id, "title": format!("n{}", id % 3), "size": id } }));
    ada.write(notes.collect());
    let page = ada.send("read", json!({ "from": "Note", "where": "title == 'n1'", "sort": ["title", "-id"], "skip": 1, "limit": 2 }));
    let ids: Vec<_> = page["rows"].as_array().unwrap().iter().map(|row| &row["id"]).collect();
    assert_eq!((ids, &page["more"]), (vec![&json!(1495), &json!(1492)], &json!(true)));
    let last = ada.send("read", json!({ "from": "Note", "skip": 1499, "limit": 1 }));
    assert_eq!((last["rows"].as_array().unwrap().len(), &last["more"]), (1, &json!(false)));
    // Without a limit, the client still learns that there is more.
    let all = ada.send("read", json!({ "from": "Note" }));
    assert_eq!((all["rows"].as_array().unwrap().len(), &all["more"]), (1000, &json!(true)));

    assert_eq!(ada.count("size < 10"), 10);
    for (what, expected) in [("min", 0.0), ("max", 1499.0), ("sum", 1124250.0), ("average", 749.5)] {
        assert_eq!(ada.send("read", json!({ "from": "Note", what: "size" })), json!({ "value": expected }), "{what}");
    }
    assert_eq!(ada.send("read", json!({ "from": "Note", "where": "id < 0", "max": "size" })), json!({ "value": null }));

    for (query, kind) in [
        (json!({ "from": "Nota" }), "invalidRequest"),
        (json!({ "from": "Place" }), "invalidRequest"),
        (json!({ "from": "Note", "wher": "" }), "invalidRequest"),
        (json!({ "from": "Note", "where": "title ==" }), "query"),
        (json!({ "from": "Note", "where": "tilte == 'a'" }), "query"),
        (json!({ "from": "Note", "where": "id == $1", "arguments": [1] }), "query"),
        (json!({ "from": "Note", "sort": ["a` DESC) LIMIT(1"] }), "invalidRequest"),
        (json!({ "from": "Note", "count": true, "limit": 1 }), "invalidRequest"),
        (json!({ "from": "Note", "limit": 1_000_000 }), "invalidRequest"),
        (json!({ "from": "Note", "key": "a" }), "invalidRequest"),
        (json!({ "from": "Note", "where": "id == $0", "arguments": [{ "date": "yesterday" }] }), "invalidRequest"),
    ] {
        assert_eq!(ada.fails("read", query.clone()), (400, kind.into()), "{query}");
    }
}

/// Without a limit for each of these, one client could stop the server for all.
#[test]
fn hostile_requests() {
    let (folder, server, ada) = start("hostile");
    ada.write(json!([{ "put": "Note", "value": note(1, &"a".repeat(1000)) }]));
    let deep = |start: &str, end: &str, count: usize| format!("{}id == 1{}", start.repeat(count), end.repeat(count));
    for text in [
        deep("!", "", 60_000),
        deep("(", ")", 30_000),
        deep("id == 2 AND (id == 1 OR (", "))", 2_000),
        deep("related.", "", 8_000),
        deep("id + ", "", 12_000),
        deep("NOT ", "", 100_000),
        format!("id == 1 SORT({})", vec!["folder.name ASC"; 1000].join(", ")),
    ] {
        let (status, answer) = ada.try_send("read", &json!({ "from": "Note", "where": text }).to_string()).unwrap();
        assert!(matches!(status, 200 | 400), "{answer}");
        // The thread that follows changes has a stack of its own.
        assert!(matches!(ada.try_send("live", &json!({ "queries": [{ "from": "Note", "where": text }, {}] }).to_string()).unwrap().0, 400));
    }
    let start = Instant::now();
    assert_eq!(ada.count(&format!("title LIKE '{}b'", "*a".repeat(500))), 0);
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(ada.fails("read", serde_json::from_str(&format!("{}{}", "[".repeat(100), "]".repeat(100))).unwrap()).0, 400);
    assert_eq!(ada.try_send("read", &"[".repeat(1_000_000)).unwrap().0, 400);
    assert_eq!(ada.try_send("write", &" ".repeat(25 << 20)).map_or(413, |(status, _)| status), 413);

    // Each answer to a live query is kept, so all of them have a limit.
    ada.write(json!([{ "put": "Note", "value": note(2, &"b".repeat(8 << 20)) }]));
    let query = json!({ "from": "Note", "key": 2 });
    assert_eq!(ada.fails("live", json!({ "queries": vec![&query; 100] })), (400, "tooLarge".into()));
    assert_eq!(ada.live(json!(vec![&query; 5])).take(5).count(), 5);

    // Names of databases are not paths.
    let admin = server.client("ada", &folder.run("token", &["--admin"]));
    for name in ["..%2Fserver", "%2e%2e", "A", "a.b", "", &"a".repeat(65)] {
        let client = Client { url: format!("{}/v1/databases/{name}", server.url), ..admin.clone() };
        assert!(matches!(client.try_send("tokens", "").unwrap().0, 400 | 404), "{name}");
    }
    assert_eq!(std::fs::read_dir(folder.0.join("databases")).unwrap().filter(|entry| {
        entry.as_ref().unwrap().file_name().to_string_lossy().ends_with(".nmdb")
    }).count(), 1);
    assert_eq!(ada.count("id == 1"), 1);
}

#[test]
fn a_write_is_all_or_nothing() {
    let (_folder, _server, ada) = start("write");
    ada.write(json!([{ "insert": "Note", "value": { "id": 1, "title": "one", "tags": ["a"], "places": [{ "x": 1 }], "size": 3 } }]));

    // An update keeps what it does not have.
    assert_eq!(ada.write(json!([{ "update": "Note", "value": { "id": 1, "title": "two", "size": null } }])), json!([{}]));
    let row = ada.send("read", json!({ "from": "Note", "key": 1 }))["row"].take();
    assert_eq!((&row["title"], &row["size"], &row["tags"], &row["places"][0]["x"]), (&json!("two"), &Value::Null, &json!(["a"]), &json!(1.0)));
    // And `put` does not.
    assert_eq!(ada.write(json!([{ "put": "Note", "value": note(1, "three") }])), json!([{ "new": false }]));
    assert_eq!(ada.send("read", json!({ "from": "Note", "key": 1 }))["row"]["tags"], json!([]));

    for (change, error) in [
        (json!({ "insert": "Note", "value": note(1, "again") }), (409, "duplicateKey")),
        (json!({ "update": "Note", "value": note(3, "") }), (404, "notFound")),
        (json!({ "insert": "Note", "value": { "id": 3 } }), (400, "invalidRequest")),
        (json!({ "insert": "Note", "value": { "id": 3, "title": 4 } }), (400, "invalidRequest")),
        (json!({ "insert": "Note", "value": { "id": 3, "title": "", "ratio": 3.5e38 } }), (400, "invalidRequest")),
        (json!({ "insert": "Note", "value": { "id": 3, "title": "", "tilte": "" } }), (400, "invalidRequest")),
        (json!({ "insert": "Note", "value": { "id": 3, "title": "", "folder": "none" } }), (404, "notFound")),
        (json!({ "insert": "Note", "value": { "id": 3, "title": "", "related": [null] } }), (400, "invalidRequest")),
        (json!({ "insert": "Place", "value": { "x": 1 } }), (400, "invalidRequest")),
        (json!({ "deleteWhere": "Note" }), (400, "invalidRequest")),
        (json!({ "delete": "Note", "key": 1, "where": "id == 2" }), (400, "invalidRequest")),
        (json!({ "expect": "Note", "where": "id == 1 AND title == 'one'", "count": 1 }), (409, "notAsExpected")),
        (json!({}), (400, "invalidRequest")),
    ] {
        let changes = json!([{ "put": "Note", "value": note(2, "") }, { "delete": "Note", "key": 1 }, { "put": "Note", "value": note(1, "") }, change]);
        assert_eq!(ada.fails("write", json!({ "changes": changes })), (error.0, error.1.into()), "{change}");
        assert_eq!((ada.count("TRUEPREDICATE"), ada.count("title == 'three'")), (json!(1), json!(1)), "{change}");
    }
    let wrong = json!({ "changes": [{ "insert": "Note", "value": { "id": 3, "title": "", "places": [{ "x": "a" }] } }] });
    assert_eq!(ada.message("write", wrong), "changes[0]: places: x: It needs a number");

    let changes = json!([
        { "put": "Note", "value": note(2, "x") }, { "expect": "Note", "where": "title == $0", "arguments": ["x"], "count": 1 },
        { "delete": "Note", "key": 1 }, { "delete": "Note", "key": 1 }, { "deleteWhere": "Note", "where": "TRUEPREDICATE" },
    ]);
    assert_eq!(ada.write(changes), json!([{ "new": true }, {}, { "deleted": 1 }, { "deleted": 0 }, { "deleted": 1 }]));
}

/// The clients change one number at the same time. With `expect`, no change is lost.
#[test]
fn many_clients_count() {
    let (_folder, _server, ada) = start("count");
    ada.write(json!([{ "put": "Note", "value": { "id": 1, "title": "", "size": 0 } }]));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let ada = ada.clone();
            scope.spawn(move || {
                for _ in 0..10 {
                    loop {
                        let old = ada.send("read", json!({ "from": "Note", "key": 1 }))["row"]["size"].as_f64().unwrap();
                        let body = json!({ "changes": [
                            { "expect": "Note", "where": "id == 1 AND size == $0", "arguments": [old], "count": 1 },
                            { "update": "Note", "value": { "id": 1, "size": old + 1.0 } },
                        ] });
                        match ada.try_send("write", &body.to_string()).unwrap().0 {
                            200 => break,
                            status => assert_eq!(status, 409),
                        }
                    }
                }
            });
        }
    });
    assert_eq!(ada.send("read", json!({ "from": "Note", "key": 1 }))["row"]["size"], 80.0);
}

#[test]
fn live_answers() {
    let (folder, _server, ada) = start("live");
    let mut events = ada.live(json!([{ "from": "Note", "where": "size > 1", "sort": ["id"] }, { "from": "Note", "count": true }]));
    let mut first: Vec<_> = events.by_ref().take(2).collect();
    first.sort_by_key(|event| event["query"].as_u64());
    assert_eq!(first[0], json!({ "query": 0, "answer": { "rows": [], "more": false } }));
    assert_eq!(first[1], json!({ "query": 1, "answer": { "count": 0 } }));

    // This changes only the second answer.
    ada.write(json!([{ "put": "Note", "value": note(1, "") }]));
    assert_eq!(events.next().unwrap(), json!({ "query": 1, "answer": { "count": 1 } }));
    ada.write(json!([{ "update": "Note", "value": { "id": 1, "size": 2 } }]));
    let event = events.next().unwrap();
    assert_eq!((&event["query"], &event["answer"]["rows"][0]["size"]), (&json!(0), &json!(2.0)));

    // Someone who reads slowly gets the newest answer, and not all of them.
    for id in 2..300 {
        ada.write(json!([{ "put": "Note", "value": note(id, "") }]));
    }
    assert!(events.any(|event| event["answer"]["count"] == 299));

    assert_eq!(ada.message("live", json!({ "queries": [{ "from": "Note" }, { "from": "Note", "where": "x" }] })).find("queries[1]: "), Some(0));
    assert_eq!(ada.fails("live", json!({ "queries": [] })).0, 400);

    // Without a valid token, there is no other event with data.
    assert_eq!(folder.run("revoke", &["ada"]), "1 tokens are not valid any more.");
    let other = _server.client("ada", &folder.run("token", &["ada"]));
    other.write(json!([{ "update": "Note", "value": { "id": 1, "size": 3 } }]));
    assert_eq!(events.next().unwrap()["error"]["kind"], "invalidToken");
    assert!(events.next().is_none());
}

#[test]
fn each_token_is_for_its_database() {
    let folder = Folder::new("tokens");
    let server = folder.serve();
    let admin = |name: &str| server.client(name, &folder.run("token", &["--admin"]));
    let token = |name: &str, body: Value| admin(name).send("tokens", body)["token"].as_str().unwrap().to_string();
    let (ada_token, alan_token) = (token("ada", json!({})), token("alan", json!({})));
    let reader_token = token("ada", json!({ "readOnly": true }));
    let (ada, alan, reader) = (server.client("ada", &ada_token), server.client("alan", &alan_token), server.client("ada", &reader_token));

    ada.write(json!([{ "put": "Note", "value": note(1, "of Ada") }]));
    assert_eq!((alan.count("TRUEPREDICATE"), reader.count("TRUEPREDICATE")), (json!(0), json!(1)));
    let write = json!({ "changes": [{ "put": "Note", "value": note(2, "") }] });
    let read = json!({ "from": "Note" });
    let forbidden = (403, "notAllowed".to_string());
    assert_eq!(reader.fails("write", write.clone()), forbidden);
    let stranger = server.client("ada", &alan_token);
    for (what, body) in [("read", &read), ("write", &write), ("live", &json!({ "queries": [read] })), ("tokens", &json!({}))] {
        assert_eq!(stranger.fails(what, body.clone()), forbidden, "{what}");
        assert_eq!(server.client("ada", "nmdb_x").fails(what, body.clone()), (401, "invalidToken".into()), "{what}");
        let nobody = Client { token: "Basic abc".into(), ..ada.clone() };
        assert_eq!(nobody.fails(what, body.clone()), (401, "noToken".into()), "{what}");
    }
    assert_eq!(server.client("nobody", &ada_token).fails("read", read.clone()), forbidden);
    assert_eq!(ada.fails("tokens", json!({})), forbidden);
    assert_eq!(stranger.delete("/v1/databases/ada/tokens").0, 403);

    // For all databases, but only for those that exist.
    assert_eq!(admin("ada").count("title == 'of Ada'"), 1);
    assert_eq!(admin("nobody").fails("read", read.clone()), (404, "noSuchDatabase".into()));

    // A client can end its own token.
    assert_eq!(reader.delete("/v1/token"), (200, json!({ "revoked": 1 })));
    assert_eq!(reader.fails("read", read.clone()).0, 401);
    assert_eq!(admin("ada").delete("/v1/databases/ada/tokens"), (200, json!({ "revoked": 1 })));
    assert_eq!((ada.fails("read", read.clone()).0, alan.rows(read)), (401, json!([])));

    // Nobody can read a token in the file.
    let file = std::fs::read(folder.0.join("server.nmdb")).unwrap();
    let is_in_file = |text: &str| file.windows(text.len()).any(|part| part == text.as_bytes());
    assert!(is_in_file("alan") && !is_in_file(&alan_token[5..]) && !is_in_file(&alan_token[5..25]));
}

/// A server is killed again and again while clients write. What it said is saved must be there.
#[test]
fn a_killed_server_loses_nothing() {
    let folder = Folder::new("killed");
    let token = folder.run("token", &["ada"]);
    let mut saved = Vec::new();
    for round in 0..6i64 {
        let server = folder.serve();
        let (confirm, confirmed) = channel();
        let ada = server.client("ada", &token);
        let written: Vec<Vec<i64>> = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..4i64)
                .map(|writer| {
                    let (ada, confirm) = (ada.clone(), confirm.clone());
                    scope.spawn(move || {
                        let mut written = Vec::new();
                        for step in 0.. {
                            let id = round * 1_000_000 + writer * 100_000 + 2 * step;
                            let body = json!({ "changes": [{ "insert": "Note", "value": note(id, "a") }, { "insert": "Note", "value": note(id + 1, "b") }] });
                            match ada.try_send("write", &body.to_string()) {
                                Ok((200, _)) => {
                                    written.push(id);
                                    let _ = confirm.send(());
                                }
                                Ok(answer) => panic!("{answer:?}"),
                                Err(_) => break,
                            }
                        }
                        written
                    })
                })
                .collect();
            // After a number of writes and not after a time, because some disks are slow.
            for _ in 0..20 + 7 * round {
                confirmed.recv_timeout(Duration::from_secs(60)).unwrap();
            }
            drop(server);
            writers.into_iter().map(|writer| writer.join().unwrap()).collect()
        });
        saved.extend(written.into_iter().flatten());
    }
    assert!(saved.len() > 100, "{}", saved.len());
    let server = folder.serve();
    let ada = server.client("ada", &token);
    for ids in saved.chunks(500) {
        let list: Vec<_> = ids.iter().flat_map(|id| [id.to_string(), (id + 1).to_string()]).collect();
        assert_eq!(ada.count(&format!("id IN {{{}}}", list.join(","))), list.len());
    }
    // Each write has two objects. One of them alone would be half of a write.
    assert_eq!(ada.count("title == 'a'"), ada.count("title == 'b'"));
}

/// New properties come with a new version, in each database when it is opened. An old server cannot open it then.
#[test]
fn new_classes() {
    let (folder, server, ada) = start("classes");
    ada.write(json!([{ "put": "Note", "value": note(1, "old") }]));
    let token = ada.token.strip_prefix("Bearer ").unwrap().to_string();
    drop(server);
    let new = CLASSES.replacen("{", r#"{ "version": 2,"#, 1).replace(r#""title": { "#, r#""stars": "int", "name": { "was": "title", "#);
    std::fs::write(folder.0.join("classes.json"), new).unwrap();
    let server = folder.serve();
    let row = server.client("ada", &token).send("read", json!({ "from": "Note", "key": 1 }))["row"].take();
    assert_eq!((&row["name"], &row["stars"], &row["title"]), (&json!("old"), &json!(0), &Value::Null));
    drop(server);
    std::fs::write(folder.0.join("classes.json"), "{").unwrap();
    let output = folder.command("serve", &[]).output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("classes.json: EOF"));
}

#[test]
fn pages_and_origins() {
    let folder = Folder::new("pages");
    std::fs::create_dir(folder.0.join("web")).unwrap();
    std::fs::write(folder.0.join("web/index.html"), "<p>Hello").unwrap();
    let web = folder.0.join("web");
    let server = folder.serve_with(&["--web", web.to_str().unwrap(), "--allow-origin", "https://app.example"]);
    // Not with a library, which would make another path of `..`.
    let get = |request: &str| {
        let mut stream = TcpStream::connect(server.url.strip_prefix("http://").unwrap()).unwrap();
        write!(stream, "{request}\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        answer
    };
    assert!(get("GET / HTTP/1.1").ends_with("<p>Hello"));
    assert!(get("GET /nmdb.js HTTP/1.1").contains("export class Nmdb"));
    assert!(get("GET /health HTTP/1.1").ends_with("ok"));
    for path in ["/../classes.json", "/%2e%2e/classes.json", "/..%2fserver.nmdb", "/v1/nothing"] {
        assert!(get(&format!("GET {path} HTTP/1.1")).starts_with("HTTP/1.1 404"), "{path}");
    }
    let ask = |origin: &str| {
        get(&format!("OPTIONS /v1/databases/ada/read HTTP/1.1\r\nOrigin: {origin}\r\nAccess-Control-Request-Method: POST")).to_lowercase()
    };
    assert!(ask("https://app.example").contains("access-control-allow-origin: https://app.example"));
    assert!(!ask("https://other.example").contains("access-control-allow-origin: https://other.example"));
}

/// The client in JavaScript. All computers of the checks have Node.js.
#[test]
fn javascript() {
    if Command::new("node").arg("--version").output().is_err() && std::env::var_os("CI").is_none() {
        eprintln!("There is no Node.js, so the client for JavaScript was not tested.");
        return;
    }
    let (folder, server, ada) = start("javascript");
    let port = server.url.rsplit(':').next().unwrap().to_string();
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // `.js` is only a module for Node.js if something says so.
    std::fs::copy(source.join("src/nmdb.js"), folder.0.join("nmdb.mjs")).unwrap();
    std::fs::copy(source.join("tests/client.mjs"), folder.0.join("client.mjs")).unwrap();
    let mut node = Command::new("node");
    node.arg(folder.0.join("client.mjs")).args([&server.url, ada.token.strip_prefix("Bearer ").unwrap()]);
    let mut child = node.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "restart the server");
    drop(server);
    let _server = folder.serve_with(&["--address", &format!("127.0.0.1:{port}")]);
    child.stdin.take().unwrap().write_all(b"done\n").unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "all is well");
    assert!(child.wait().unwrap().success());
}

/// A query that takes too long ends, and nobody else notices.
#[test]
fn slow_queries_end() {
    let folder = Folder::new("slow");
    let ada_token = folder.run("token", &["ada"]);
    let server = folder.serve_with(&["--query-seconds", "1"]);
    let ada = server.client("ada", &ada_token);
    ada.write(json!([{ "put": "Note", "value": note(1, &"a".repeat(8 << 20)) }, { "put": "Note", "value": note(2, "b") }]));
    let argument = format!("*{}b", "a".repeat(200_000));
    let slow = json!({ "from": "Note", "where": "title LIKE $0", "arguments": [argument] });
    let timed_out = (400, "timedOut".to_string());

    let mut events = ada.live(json!([{ "from": "Note", "count": true }]));
    assert_eq!(events.next().unwrap()["answer"]["count"], 2);
    let start = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| assert_eq!(ada.fails("read", slow.clone()), timed_out));
        }
    });
    assert_eq!(ada.fails("live", json!({ "queries": [slow] })), timed_out);
    let changes = json!([{ "put": "Note", "value": note(3, "") }, { "deleteWhere": "Note", "where": "title LIKE $0", "arguments": [argument] }]);
    assert_eq!(ada.fails("write", json!({ "changes": changes })), timed_out);
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());

    ada.write(json!([{ "put": "Note", "value": note(4, "") }]));
    assert_eq!(events.next().unwrap()["answer"]["count"], 3);
    assert_eq!(ada.count("id == 3"), 0);
}

/// Clients that ask for much and do not read it use only a part of the memory. When they are gone, all is as before.
#[test]
fn clients_that_do_not_read() {
    let folder = Folder::new("unread");
    let token = folder.run("token", &["ada"]);
    let server = folder.serve_with(&["--memory", "100"]);
    let ada = server.client("ada", &token);
    let changes = (0..4).map(|id| json!({ "put": "Note", "value": note(id, &"a".repeat(4 << 20)) }));
    ada.write(changes.collect());
    let all = json!({ "from": "Note" });
    assert_eq!(ada.rows(all.clone()).as_array().unwrap().len(), 4);

    let request = |what: &str, body: String| {
        let mut stream = TcpStream::connect(server.url.strip_prefix("http://").unwrap()).unwrap();
        let start = format!("POST /v1/databases/ada/{what} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {token}\r\nContent-Length: {}", body.len());
        write!(stream, "{start}\r\n\r\n{body}").unwrap();
        // The answer has begun, so it is in the memory.
        let mut first = [0; 12];
        stream.read_exact(&mut first).unwrap();
        (stream, String::from_utf8_lossy(&first).to_string())
    };
    // Each answer has 16 MB, and needs twice as much for a moment.
    let mut streams = Vec::new();
    let mut was_busy = false;
    for index in 0..8 {
        let (stream, status) = match index {
            0 => request("live", json!({ "queries": [all] }).to_string()),
            _ => request("read", all.to_string()),
        };
        assert!(matches!(&*status, "HTTP/1.1 200" | "HTTP/1.1 503"), "{status}");
        was_busy |= status.ends_with("503");
        streams.push(stream);
    }
    assert!(was_busy);
    assert_eq!(ada.fails("read", all.clone()), (503, "busy".into()));
    // What is small still works.
    assert_eq!(ada.count("TRUEPREDICATE"), 4);
    ada.write(json!([{ "delete": "Note", "key": 9 }]));

    drop(streams);
    let start = Instant::now();
    while ada.try_send("read", &all.to_string()).unwrap().0 != 200 {
        assert!(start.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The body of a request has a limit too, and nobody without a token can use memory with one.
#[test]
fn large_requests() {
    let (_folder, server, ada) = start("large");
    // It is not large, but what the server makes of it is.
    let body = format!(r#"{{"changes": [{{"put": "Note", "value": {{"id": 1, "title": "", "numbers": [1{}]}}}}]}}"#, ",1".repeat(5 << 20));
    let (status, answer) = ada.try_send("write", &body).unwrap();
    assert_eq!((status, answer["error"]["kind"].as_str()), (413, Some("tooLarge")));

    let mut stream = TcpStream::connect(server.url.strip_prefix("http://").unwrap()).unwrap();
    write!(stream, "POST /v1/databases/ada/write HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer nmdb_x\r\nContent-Length: 20000000\r\n\r\n").unwrap();
    // The answer comes before the body.
    let mut first = [0; 12];
    stream.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"HTTP/1.1 401");
}
