//! [`Store`]

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use nmdb::dynamic::ObjectMut;
use nmdb::{Config, Database, ErrorKind, Frozen, Transaction};

use crate::data::{receive_object, write_object, Data};
use crate::live::{self, Deliver, Order};
use crate::request::{self, Query};
use crate::schema::{self, Classes};
use crate::wire::{command, invalid, Message, Reader};
use crate::{Error, Result};

/// An open database for all threads of a program.
pub struct Store {
    config: Config,
    /// The same for all stores of a file.
    path: PathBuf,
    shared: Arc<Shared>,
    next_id: AtomicU64,
    /// `None` when the store closes: that ends the thread.
    orders: Option<Sender<Order>>,
    thread: Option<JoinHandle<()>>,
}

pub(crate) struct Shared {
    pub classes: Classes,
    /// The newest version that this program knows. It is `None` only until the store is open.
    newest: Mutex<Option<Arc<Frozen>>>,
}

impl Shared {
    /// Goes to the newest version, and makes it the one that reads use.
    pub fn publish(&self, database: &mut Database) -> Result<()> {
        // With the lock, no other thread can publish an older version after this one.
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        database.refresh()?;
        let old = newest.replace(Arc::new(database.freeze()?));
        drop(newest);
        drop(old);
        Ok(())
    }

    fn newest(&self) -> Arc<Frozen> {
        let newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        newest.clone().expect("a store has a version from the start")
    }
}

thread_local! {
    /// The files to which this thread writes now.
    static WRITING: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Forgets that the thread writes.
struct Writing;

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.with_borrow_mut(Vec::pop);
    }
}

impl Store {
    /// Opens a database. [`wire`](crate::wire) has the format of the message.
    pub fn open(message: &[u8]) -> Result<Self> {
        Self::open_with_limit(message, usize::MAX)
    }

    /// As [`open`](Self::open). A query fails if its answer gets larger than `max_answer` bytes, instead of using all the memory.
    /// All answers of [`watch`](Self::watch) together have the same limit, because each is kept until the next.
    pub fn open_with_limit(message: &[u8], max_answer: usize) -> Result<Self> {
        let (path, config, mut classes) = schema::parse(message)?;
        classes.max_answer = max_answer;
        let shared = Arc::new(Shared { classes, newest: Mutex::default() });
        let (orders, received) = channel();
        let (opened, result) = channel();
        // A database is for one thread, so that thread opens it.
        let (its_config, its_shared) = (config.clone(), shared.clone());
        let run = move || {
            let open = || -> Result<Database> {
                let mut database = its_config.open()?;
                its_shared.publish(&mut database)?;
                Ok(database)
            };
            match open() {
                Ok(database) => {
                    let _ = opened.send(Ok(()));
                    live::run(database, &its_shared, &received);
                }
                Err(error) => {
                    let _ = opened.send(Err(error));
                }
            }
        };
        let failed = |error: std::io::Error| Error::new(ErrorKind::Io, format!("The database has no thread: {error}"));
        let thread = thread::Builder::new().name("nmdb".into()).spawn(run).map_err(failed)?;
        let ended = |_| Error::new(ErrorKind::Other, "The thread of the database ended");
        let mut store = Store { config, path, shared, next_id: AtomicU64::new(1), orders: Some(orders), thread: Some(thread) };
        result.recv().map_err(ended)??;
        // Only now is the file there for sure.
        if let Ok(path) = store.path.canonicalize() {
            store.path = path;
        }
        Ok(store)
    }

    /// Answers a request with the newest version.
    pub fn read(&self, request: &[u8]) -> Result<Vec<u8>> {
        request::read(&self.shared.newest(), &self.shared.classes, request)
    }

    /// Runs `body` in a transaction, which is saved if `body` returns `Ok`. All reads after this have the changes.
    pub fn write<E: From<Error>>(&self, body: impl FnOnce(&mut Writer) -> core::result::Result<(), E>) -> core::result::Result<(), E> {
        let is_nested = WRITING.with_borrow(|files| files.contains(&self.path));
        if is_nested {
            // The thread would wait for itself.
            return Err(Error::new(ErrorKind::NotAllowed, "This thread already writes to the database. Use that transaction").into());
        }
        WRITING.with_borrow_mut(|files| files.push(self.path.clone()));
        let _writing = Writing;
        let mut database = self.config.open().map_err(Error::from)?;
        let mut transaction = database.begin().map_err(Error::from)?;
        let mut writer = Writer { transaction: &mut transaction, classes: &self.shared.classes, broken: None };
        body(&mut writer)?;
        if let Some(error) = writer.broken {
            return Err(error.into());
        }
        transaction.commit().map_err(Error::from)?;
        // The data is saved, so this is no failure of the write. The other thread publishes the version too.
        let _ = self.shared.publish(&mut database);
        Ok(())
    }

    /// Calls `deliver` with the answer to a request, and again each time that it is another one, until [`forget`](Self::forget) with the number
    /// that this returns. An error that says that the database is closed is the last answer.
    pub fn watch(&self, request: &[u8], deliver: Deliver) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.order(Order::Watch { id, request: request.to_vec(), deliver });
        id
    }

    pub fn forget(&self, id: u64) {
        self.order(Order::Forget(id));
    }

    fn order(&self, order: Order) {
        if let (Some(orders), Some(thread)) = (&self.orders, &self.thread) {
            // It fails if the thread has ended by a panic. There are no more changes then.
            let _ = orders.send(order);
            thread.thread().unpark();
        }
    }
}

impl Drop for Store {
    /// Waits until the thread has closed the file.
    fn drop(&mut self) {
        self.orders = None;
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            // A function that gets changes can be the one that closes the store.
            if thread.thread().id() != thread::current().id() {
                let _ = thread.join();
            }
        }
    }
}

/// A transaction of a [`Store`].
pub struct Writer<'t, 'd> {
    transaction: &'t mut Transaction<'d>,
    classes: &'t Classes,
    /// Why an object has only a part of its new values. It must not be saved, also if the program goes on after the error.
    broken: Option<Error>,
}

impl Writer<'_, '_> {
    /// Answers a request with the changes so far.
    pub fn read(&self, request: &[u8]) -> Result<Vec<u8>> {
        request::read(self.transaction, self.classes, request)
    }

    /// Runs a command.
    pub fn apply(&mut self, message: &[u8]) -> Result<Vec<u8>> {
        let mut reader = Reader::new(message);
        let mut answer = Message::default();
        match reader.u8()? {
            what @ (command::INSERT | command::UPDATE | command::PUT) => {
                let index = reader.u16()?;
                let class = self.classes.get(index)?;
                let data = receive_object(&mut reader, self.transaction, self.classes, index.into())?;
                reader.end()?;
                let Data::Value(key) = data[class.key_index()?] else {
                    return Err(invalid("The primary key is not a simple value"));
                };
                let (mut object, is_new): (ObjectMut, bool) = match what {
                    command::INSERT => (self.transaction.dynamic_mut().create_with_key(&class.name, key)?, true),
                    command::PUT => self.transaction.dynamic_mut().find_or_create(&class.name, key)?,
                    _ => match self.transaction.dynamic_mut().find_mut(&class.name, key)? {
                        Some(object) => (object, false),
                        None => {
                            let message = format!("There is no {:?} with the primary key {key:?}", class.name);
                            return Err(Error::new(ErrorKind::NotFound, message));
                        }
                    },
                };
                if let Err(error) = write_object(&mut object, self.classes, index.into(), &data) {
                    self.broken = Some(error.clone());
                    return Err(error);
                }
                answer.u8(is_new.into());
            }
            command::DELETE => {
                let (class, key) = (&self.classes.get(reader.u16()?)?.name, reader.value()?);
                reader.end()?;
                let found = self.transaction.dynamic().find(class, key)?.map(|object| object.key());
                let was_there = match found {
                    Some(key) => self.transaction.dynamic_mut().delete(key)?,
                    None => false,
                };
                answer.u8(was_there.into());
            }
            command::DELETE_WHERE => {
                let query = Query::parse(&mut reader)?;
                let class = &query.declared(self.classes)?.name;
                let (text, arguments) = query.for_engine()?;
                let text = if text.is_empty() { "TRUEPREDICATE" } else { &text };
                answer.u64(self.transaction.dynamic_mut().delete_where(class, text, arguments)? as u64);
            }
            other => return Err(invalid(format!("There is no command with the number {other}"))),
        }
        Ok(answer.0)
    }
}
