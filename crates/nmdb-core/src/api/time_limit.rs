//! [`with_time_limit`]

use std::time::Duration;

use crate::time_limit;

/// Runs `body`. The queries in it, all of them together, fail with [`ErrorKind::TimedOut`](super::ErrorKind::TimedOut) when this time is over.
///
/// It is for a program that runs queries of others, such as a server: a condition can take very long, such as `LIKE` with a long pattern for
/// a long text. Writes that have no condition go on, and so do everything in other threads and
/// the queries of a [`Watch`](super::Watch), which run again when the database goes to a newer version. A query of
/// [`delete_where`](super::DynamicMut::delete_where) that fails has deleted nothing.
///
/// ```
/// # use nmdb::{Config, ErrorKind, Model};
/// # use std::time::Duration;
/// # #[derive(Model)]
/// # struct Person { #[key] id: i64, name: String }
/// # let directory = std::env::temp_dir().join(format!("nmdb-doc-limit-{}", std::process::id()));
/// # std::fs::create_dir_all(&directory).unwrap();
/// # let mut database = Config::new(directory.join("people.nmdb")).model::<Person>().open()?;
/// # database.write(|tx| tx.insert(&Person { id: 1, name: "Ada".into() }).map(drop))?;
/// let count = |limit| nmdb::with_time_limit(limit, || database.dynamic().query("Person", "name LIKE $0", &["A*".into()])?.len());
/// assert_eq!(count(Duration::from_secs(5))?, 1);
/// assert_eq!(count(Duration::ZERO).unwrap_err().kind(), ErrorKind::TimedOut);
/// # drop(database);
/// # std::fs::remove_dir_all(directory).unwrap();
/// # nmdb::Result::Ok(())
/// ```
pub fn with_time_limit<R>(limit: Duration, body: impl FnOnce() -> R) -> R {
    time_limit::with_time_limit(limit, body)
}
