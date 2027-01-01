//! One database for `web/worker.js`, which makes an instance of this module for each.
//!
//! The worker writes a request as JSON to [`nmdb_request`], calls [`nmdb_call`], and reads the answer at the address that this returns, with the
//! length from [`nmdb_answer_length`]. An answer also has the new answers to live queries.

// The module is only for WebAssembly, where there are no threads.
#![cfg(target_os = "wasi")]
#![forbid(unsafe_op_in_unsafe_fn)]

mod allocator;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, PoisonError};

use nmdb_bridge::{Answer, Memory, Store};
use nmdb_json::{Changes, Classes, Error, Limits, Query, Result, Shape};
use serde::Deserialize;
use serde_json::{json, Value as Json};

#[global_allocator]
static ALLOCATOR: allocator::Allocator = allocator::Allocator::new();

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
enum Request {
    /// `schema` has the text of a file `classes.json`.
    Open { path: String, in_memory: bool, schema: String },
    Read(Query),
    Write(Changes),
    /// The number is one that the worker chooses.
    Watch { id: u64, query: Query },
    Forget(u64),
    Close,
}

type NewAnswer = (u64, core::result::Result<Arc<Answer>, nmdb_bridge::Error>);

struct Engine {
    store: Store,
    classes: Classes,
    /// For each live query the number in the store
    lives: BTreeMap<u64, (u64, Shape)>,
    new_answers: Arc<Mutex<Vec<NewAnswer>>>,
}

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
    static REQUEST: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static ANSWER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// The address for a request with this length. It is valid until the next call of any of these functions.
#[no_mangle]
extern "C" fn nmdb_request(length: usize) -> *mut u8 {
    REQUEST.with_borrow_mut(|request| {
        *request = vec![0; length];
        request.as_mut_ptr()
    })
}

/// Does what the request asks for. The answer stays at the address until the next call.
///
/// It is `{"answer": …}` or `{"error": …}`, and `live` in it has the live queries with a new answer or error. After a `{"panic": …}`, nothing
/// says what is still right in the memory, so the instance is not to be used any more.
#[no_mangle]
extern "C" fn nmdb_call() -> *const u8 {
    let request = REQUEST.take();
    let answer = catch_unwind(AssertUnwindSafe(|| ENGINE.with_borrow_mut(|engine| answer(engine, &request)))).unwrap_or_else(|panic| {
        let text = panic.downcast_ref::<String>().map(String::as_str).or_else(|| panic.downcast_ref::<&str>().copied());
        json!({ "panic": text.unwrap_or("it has no text") }).to_string().into_bytes()
    });
    ANSWER.with_borrow_mut(|bytes| {
        *bytes = answer;
        bytes.as_ptr()
    })
}

#[no_mangle]
extern "C" fn nmdb_answer_length() -> usize {
    ANSWER.with_borrow(Vec::len)
}

fn new_text() -> Answer {
    Answer::new(&Memory::new(usize::MAX), usize::MAX)
}

/// `"answer":…` or `"error":…`
fn add_result(text: &mut Vec<u8>, result: Result<Answer>) {
    match result {
        Ok(answer) => {
            text.extend_from_slice(b"\"answer\":");
            text.extend_from_slice(&answer);
        }
        Err(error) => {
            let error = json!({ "status": error.status, "kind": error.kind, "message": error.message });
            text.extend_from_slice(format!("\"error\":{error}").as_bytes());
        }
    }
}

fn answer(engine: &mut Option<Engine>, request: &[u8]) -> Vec<u8> {
    let request = serde_json::from_slice(request).map_err(|error| Error::invalid(error.to_string()));
    let mut text = b"{".to_vec();
    add_result(&mut text, request.and_then(|request| run(engine, request)));
    if let Some(engine) = engine {
        engine.add_new_answers(&mut text);
    }
    text.push(b'}');
    text
}

fn run(engine: &mut Option<Engine>, request: Request) -> Result<Answer> {
    let mut text = new_text();
    if let Request::Open { path, in_memory, schema } = request {
        let classes = Classes::parse(&schema).map_err(|error| error.at("classes"))?;
        let store = Store::open(&classes.to_open(&path, in_memory)?)?;
        *engine = Some(Engine { store, classes, lives: BTreeMap::new(), new_answers: Arc::default() });
        text.add(b"null")?;
        return Ok(text);
    }
    let Some(open) = engine else { return Err(Error::invalid("The database is not open")) };
    match request {
        Request::Open { .. } => unreachable!("it was handled"),
        Request::Read(query) => {
            let (request, shape) = query.compile(&open.classes, Limits::NONE)?;
            shape.to_json(&mut text, &open.classes, &open.store.read(&request)?)?;
            return Ok(text);
        }
        Request::Write(changes) => {
            let mut results = Vec::with_capacity(changes.changes.len());
            open.store.write(|writer| {
                for (index, change) in changes.changes.iter().enumerate() {
                    results.push(change.apply(writer, &open.classes).map_err(|error| error.at(format!("changes[{index}]")))?);
                }
                Ok::<_, Error>(())
            })?;
            text.add(Json::from(results).to_string().as_bytes())?;
            return Ok(text);
        }
        Request::Watch { id, query } => {
            let (request, shape) = query.compile(&open.classes, Limits::NONE)?;
            let new_answers = open.new_answers.clone();
            let deliver = move |answer: core::result::Result<&Arc<Answer>, &nmdb_bridge::Error>| {
                new_answers.lock().unwrap_or_else(PoisonError::into_inner).push((id, answer.cloned().map_err(Clone::clone)));
            };
            let number = open.store.watch(&request, Box::new(deliver));
            if let Some((old, _)) = open.lives.insert(id, (number, shape)) {
                open.store.forget(old);
            }
        }
        Request::Forget(id) => {
            if let Some((number, _)) = open.lives.remove(&id) {
                open.store.forget(number);
            }
        }
        Request::Close => *engine = None,
    }
    text.add(b"null")?;
    Ok(text)
}

impl Engine {
    fn add_new_answers(&mut self, text: &mut Vec<u8>) {
        let answers = core::mem::take(&mut *self.new_answers.lock().unwrap_or_else(PoisonError::into_inner));
        let mut before = "\"live\":[";
        for (id, answer) in answers {
            let Some((_, shape)) = self.lives.get(&id) else { continue };
            let answer = answer.map_err(Error::from).and_then(|answer| {
                let mut text = new_text();
                shape.to_json(&mut text, &self.classes, &answer)?;
                Ok(text)
            });
            text.extend_from_slice(format!(",{before}{{\"id\":{id},").as_bytes());
            add_result(text, answer);
            text.push(b'}');
            before = "";
        }
        if before.is_empty() {
            text.push(b']');
        }
    }
}
