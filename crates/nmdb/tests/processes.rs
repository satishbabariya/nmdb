//! Many processes with one database, some of which are killed at any moment.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nmdb::dynamic::{Class, Property, Type};
use nmdb::{Config, Database, Error, Result};

const PATH: &str = "NMDB_TEST_PROCESSES_PATH";
const WRITERS: i64 = 4;

fn config(path: &Path, key: Option<[u8; 64]>) -> Config {
    let writer = Class::new("Writer").primary_key("id", Type::Int).property(Property::new("written", Type::Int));
    let entry =
        Class::new("Entry").property(Property::new("writer", Type::Int)).property(Property::new("text", Type::String));
    let config = Config::new(path).class(writer).class(entry);
    match key {
        Some(key) => config.encryption_key(key),
        None => config,
    }
}

/// Each number has as many entries as it says, in every version.
fn check(database: &Database) -> Result<i64> {
    let mut sum = 0;
    for writer in database.dynamic().all("Writer")?.iter() {
        let writer = writer?;
        let (id, written) = (writer.get::<i64>("id")?, writer.get::<i64>("written")?);
        assert_eq!(database.dynamic().query("Entry", "writer == $0", &[id.into()])?.len()? as i64, written);
        sum += written;
    }
    assert_eq!(database.dynamic().all("Entry")?.len()? as i64, sum);
    Ok(sum)
}

/// Writes until it is killed. This is a process of its own, and does nothing as a test.
#[test]
fn write_until_killed() {
    let Ok(argument) = std::env::var(PATH) else { return };
    let (what, path) = argument.split_once('=').unwrap();
    let (id, key) = (what[1..].parse::<i64>().unwrap(), what.starts_with('e').then_some([7; 64]));
    let mut database = config(path.as_ref(), key).open().unwrap();
    for number in 0.. {
        let written = database.write(|tx| {
            tx.dynamic_mut().find_or_create("Writer", id)?.0.add("written", 1)?;
            let text = "entry ".repeat(1 + number % 50);
            tx.dynamic_mut().create("Entry")?.set("writer", id)?.set("text", &*text).map(drop)
        });
        // No writer must open the file again because another one was killed.
        written.unwrap();
        if number % 16 == 0 {
            check(&database).unwrap();
        }
    }
}

fn start(path: &Path, id: i64, is_encrypted: bool) -> Child {
    let kind = if is_encrypted { 'e' } else { 'p' };
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "write_until_killed"])
        .env(PATH, format!("{kind}{id}={}", path.display()))
        .stdout(Stdio::null())
        .spawn()
        .unwrap()
}

fn kill_writers(name: &str, is_encrypted: bool) -> Result<()> {
    let directory: PathBuf = std::env::temp_dir().join(format!("nmdb-processes-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("test.nmdb");
    let key = is_encrypted.then_some([7; 64]);
    drop(config(&path, key).open()?);

    let mut writers: Vec<Child> = (0..WRITERS).map(|id| start(&path, id, is_encrypted)).collect();
    let mut last_sum = 0;
    for round in 0..20u64 {
        std::thread::sleep(Duration::from_millis(20 + round * 137 % 400));
        let id = (round * 7 % WRITERS as u64) as usize;
        // It has not ended by itself.
        assert!(writers[id].try_wait().unwrap().is_none());
        writers[id].kill().unwrap();
        writers[id].wait().unwrap();
        if round % 5 == 4 {
            let sum = check(&config(&path, key).open()?)?;
            assert!(sum >= last_sum);
            last_sum = sum;
        }
        writers[id] = start(&path, id as i64, is_encrypted);
    }

    // The locks of the dead are free, so the others go on.
    let start = Instant::now();
    let sum = check(&config(&path, key).open()?)?;
    while check(&config(&path, key).open()?)? < sum + 100 {
        assert!(start.elapsed() < Duration::from_secs(60), "nobody writes any more");
        std::thread::sleep(Duration::from_millis(20));
    }
    for writer in &mut writers {
        writer.kill().unwrap();
        writer.wait().unwrap();
    }
    let mut database = config(&path, key).open()?;
    let sum = check(&database)?;
    database.write(|tx| tx.dynamic_mut().delete_all("Entry"))?;
    assert!(database.compact()? && database.dynamic().all("Entry")?.is_empty()?);
    println!("{sum} commits");
    drop(database);
    std::fs::remove_dir_all(&directory).unwrap();
    Ok::<_, Error>(())
}

#[test]
fn killed_writers() -> Result<()> {
    kill_writers("plain", false)
}

#[test]
fn killed_writers_of_an_encrypted_file() -> Result<()> {
    kill_writers("encrypted", true)
}

/// A process that was killed in the last part of a commit left the lock file like this: the byte at 3 says that the list of versions
/// was changing, and the number of the latest version, at 16, is still the old one.
///
/// Windows lets nobody else change a file that is locked.
#[cfg(unix)]
#[test]
fn the_next_writer_completes_the_commit_of_a_dead_one() -> Result<()> {
    use std::fs::OpenOptions;
    use std::io::{Read, Seek, SeekFrom, Write};

    let directory: PathBuf = std::env::temp_dir().join(format!("nmdb-processes-{}-dead", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("test.nmdb");
    let mut database = config(&path, None).open()?;
    for written in 1..10 {
        let mut lock_file = OpenOptions::new().read(true).write(true).open(directory.join("test.nmdb.lock")).unwrap();
        let mut latest = [0; 8];
        lock_file.seek(SeekFrom::Start(16)).unwrap();
        lock_file.read_exact(&mut latest).unwrap();
        lock_file.seek(SeekFrom::Start(16)).unwrap();
        lock_file.write_all(&(u64::from_ne_bytes(latest) - 1).to_ne_bytes()).unwrap();
        lock_file.seek(SeekFrom::Start(3)).unwrap();
        lock_file.write_all(&[1]).unwrap();

        database.write(|tx| {
            tx.dynamic_mut().find_or_create("Writer", 0)?.0.add("written", 1)?;
            tx.dynamic_mut().create("Entry")?.set("writer", 0)?.set("text", "").map(drop)
        })?;
        assert_eq!(check(&database)?, written);
        lock_file.seek(SeekFrom::Start(3)).unwrap();
        lock_file.read_exact(&mut latest[..1]).unwrap();
        assert_eq!(latest[0], 0);
    }
    drop(database);
    std::fs::remove_dir_all(&directory).unwrap();
    Ok(())
}
