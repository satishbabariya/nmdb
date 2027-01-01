//! The databases that are open.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::http::StatusCode;
use nmdb_bridge::{Limits, Memory, Store};
use tokio::sync::{OnceCell, Semaphore};
use tokio::task::spawn_blocking;

use nmdb_json::Classes;
use crate::error::{Error, Result};

/// How often to look for databases that nobody uses, and how long nobody used one that is closed then.
pub const SWEEP: Duration = Duration::from_secs(10);
pub const UNUSED: Duration = Duration::from_secs(60);
/// The largest answer, in the form that the engine sends and as JSON.
pub const MAX_ANSWER: usize = 64 << 20;
/// How many reads of one database run at the same time, so that one user cannot use all threads.
const READS: usize = 4;
const STREAMS: usize = 100;
/// What the requests and answers of one database can use of the memory, so that one user cannot use all.
const MEMORY: usize = 256 << 20;
pub const ROWS: nmdb_json::Limits = nmdb_json::Limits { default: 1000, max: 10_000 };

pub struct Open {
    pub store: Store,
    /// For the requests and answers
    pub memory: Arc<Memory>,
    pub reads: Arc<Semaphore>,
    /// Only one can write, and the others wait here instead of in a thread.
    pub writes: Arc<Semaphore>,
    /// Those who wait for changes
    pub streams: Arc<Semaphore>,
}

struct Entry {
    open: Arc<OnceCell<Arc<Open>>>,
    used: Instant,
}

pub struct Databases {
    folder: PathBuf,
    pub classes: Arc<Classes>,
    /// The memory is that of all databases.
    pub limits: Limits,
    entries: Mutex<HashMap<String, Entry>>,
}

impl Databases {
    pub fn new(folder: PathBuf, classes: Classes, limits: Limits) -> Result<Self> {
        let folder = folder.join("databases");
        std::fs::create_dir_all(&folder).map_err(|error| Error::internal(format!("{}: {error}", folder.display())))?;
        Ok(Databases { folder, classes: Arc::new(classes), limits, entries: Mutex::default() })
    }

    /// The file of a database. The names are safe on all systems, also on one that has a device `con` or that ignores upper case.
    fn path(&self, name: &str) -> Result<PathBuf> {
        let is_valid = (1..=64).contains(&name.len())
            && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_'));
        if !is_valid {
            return Err(Error::invalid("The name of a database has 1 to 64 of the characters a-z, 0-9, - and _"));
        }
        Ok(self.folder.join(format!("db-{name}.nmdb")))
    }

    /// Makes the file if there is none.
    pub fn create(&self, name: &str) -> Result<()> {
        open(&self.path(name)?, &self.classes, self.limits.clone()).map(drop)
    }

    /// Opens the database if it is not open.
    pub async fn get(&self, name: &str) -> Result<Arc<Open>> {
        let path = self.path(name)?;
        let cell = {
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = entries.entry(name.into()).or_insert_with(|| Entry { open: Arc::default(), used: Instant::now() });
            entry.used = Instant::now();
            entry.open.clone()
        };
        let classes = self.classes.clone();
        let memory = self.limits.memory.part(MEMORY);
        let limits = Limits { memory: memory.clone(), max_answer: MAX_ANSWER, ..self.limits };
        let opened = cell.get_or_try_init(|| async {
            spawn_blocking(move || {
                if !path.exists() {
                    return Err(Error::new(StatusCode::NOT_FOUND, "noSuchDatabase", "There is no such database. A new token for it makes it"));
                }
                Ok(Arc::new(Open {
                    store: open(&path, &classes, limits)?,
                    memory,
                    reads: Arc::new(Semaphore::new(READS)),
                    writes: Arc::new(Semaphore::new(1)),
                    streams: Arc::new(Semaphore::new(STREAMS)),
                }))
            })
            .await?
        });
        opened.await.cloned()
    }

    /// Forgets a database whose thread has ended, so that the next request opens it again.
    pub fn forget(&self, name: &str) {
        let entry = self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(name);
        close(entry);
    }

    /// Closes the databases that nobody used for this time.
    pub fn close_unused(&self, time: Duration) {
        let mut unused = Vec::new();
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, entry| {
            let is_used = entry.used.elapsed() < time
                || Arc::strong_count(&entry.open) > 1
                || entry.open.get().is_some_and(|open| Arc::strong_count(open) > 1);
            if !is_used {
                unused.push(Entry { open: entry.open.clone(), used: entry.used });
            }
            is_used
        });
        close(unused);
    }
}

/// To close a file can take time.
fn close(entries: impl Send + 'static) {
    spawn_blocking(move || drop(entries));
}

/// The classes in `classes.json`.
pub fn load_classes(folder: &Path) -> Result<Classes> {
    let path = folder.join("classes.json");
    let text = std::fs::read_to_string(&path).map_err(|error| Error::invalid(format!("{}: {error}", path.display())))?;
    Ok(Classes::parse(&text).map_err(|error| error.at(path.display()))?)
}

fn open(path: &Path, classes: &Classes, limits: Limits) -> Result<Store> {
    let name = path.to_str().ok_or_else(|| Error::internal("The path of the databases is not valid UTF-8"))?;
    Ok(Store::open_with_limits(&classes.to_open(name, false)?, limits)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_unused_databases_are_closed() {
        let folder = std::env::temp_dir().join(format!("nmdb-server-{}-unused", std::process::id()));
        let classes = Classes::parse(r#"{"classes": {"A": {"properties": {"id": {"type": "int", "key": true}}}}}"#).unwrap();
        let databases = Databases::new(folder.clone(), classes, Limits::default()).unwrap();
        let mut opened = Vec::new();
        for name in ["a", "b"] {
            databases.create(name).unwrap();
            opened.push(databases.get(name).await.unwrap());
        }
        let count = |time| {
            databases.close_unused(time);
            databases.entries.lock().unwrap().len()
        };
        assert_eq!(count(Duration::ZERO), 2);
        let closed = Arc::downgrade(&opened.remove(0));
        assert_eq!((count(UNUSED), count(Duration::ZERO)), (2, 1));
        while closed.upgrade().is_some() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert!(Arc::ptr_eq(&databases.get("b").await.unwrap(), &opened[0]));
        databases.get("a").await.unwrap();
        assert!(databases.get("c").await.is_err());
        drop((opened, databases));
        let _ = std::fs::remove_dir_all(folder);
    }
}
