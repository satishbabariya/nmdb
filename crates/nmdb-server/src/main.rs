//! A server for nmdb: each user of an app has a database, which is a file. See the README.

#![forbid(unsafe_code)]

mod classes;
mod databases;
mod error;
mod http;
mod live;
mod request;
mod sending;
mod tokens;
mod values;

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use classes::Classes;
use databases::Databases;
use http::Server;
use nmdb_bridge::{Limits, Memory};
use tokens::{Access, Tokens};

const USAGE: &str = "\
nmdb-server serve <folder> [--address 127.0.0.1:7700] [--web <folder>] [--allow-origin <origin>]...
                           [--query-seconds 10] [--memory 1024]
    Answers requests. <folder> must have the file classes.json. A query that takes longer than the seconds fails. All requests and answers
    together can use so many MB of memory.
nmdb-server token <folder> <database> [--read-only]
    Makes a token for a database, and the database if there is none.
nmdb-server token <folder> --admin
    Makes a token for all databases, which can also make other tokens.
nmdb-server revoke <folder> <database>
nmdb-server revoke <folder> --admin
    Makes all tokens of a database, or all for all databases, invalid.
";

type Failure = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    match run(std::env::args().skip(1).collect()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: Vec<String>) -> Result<(), Failure> {
    let mut words = Vec::new();
    let (mut address, mut web, mut origins) = ("127.0.0.1:7700".to_string(), None, Vec::new());
    let (mut seconds, mut memory) = (10u32, 1024u32);
    let (mut is_admin, mut is_read_only) = (false, false);
    let mut arguments = arguments.into_iter();
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
        match &*argument {
            "--address" => address = value()?,
            "--web" => web = Some(PathBuf::from(value()?)),
            "--allow-origin" => origins.push(value()?),
            "--query-seconds" => seconds = value()?.parse()?,
            "--memory" => memory = value()?.parse()?,
            "--admin" => is_admin = true,
            "--read-only" => is_read_only = true,
            option if option.starts_with('-') => return Err(USAGE.into()),
            _ => words.push(argument),
        }
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match (&*words, is_admin) {
        (["serve", folder], false) => {
            let memory = Memory::new((memory as usize).saturating_mul(1 << 20));
            let limits = Limits { max_time: Some(Duration::from_secs(seconds.into())), memory, ..Limits::default() };
            serve(folder.into(), address.parse()?, web, &origins, limits)
        }
        (["token", folder], true) if !is_read_only => {
            println!("{}", Tokens::open(folder.as_ref())?.create(&Access::Admin)?);
            Ok(())
        }
        (["token", folder, database], false) => {
            Databases::new(folder.into(), Classes::load(folder.as_ref())?, Limits::default())?.create(database)?;
            let access = Access::Database { name: database.to_string(), can_write: !is_read_only };
            println!("{}", Tokens::open(folder.as_ref())?.create(&access)?);
            Ok(())
        }
        (["revoke", folder], true) => revoke(folder, None),
        (["revoke", folder, database], false) => revoke(folder, Some(database)),
        _ => Err(USAGE.into()),
    }
}

fn revoke(folder: &str, database: Option<&str>) -> Result<(), Failure> {
    println!("{} tokens are not valid any more.", Tokens::open(folder.as_ref())?.revoke_all(database)?);
    Ok(())
}

fn serve(folder: PathBuf, address: SocketAddr, web: Option<PathBuf>, origins: &[String], limits: Limits) -> Result<(), Failure> {
    let classes = Classes::load(&folder)?;
    let server = Arc::new(Server { tokens: Tokens::open(&folder)?, databases: Databases::new(folder, classes, limits)? });
    let app = http::app(server.clone(), web, origins)?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(async {
        let listener = tokio::net::TcpListener::bind(address).await?;
        println!("The server is at http://{}", listener.local_addr()?);
        std::io::stdout().flush()?;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(databases::SWEEP).await;
                server.databases.close_unused(databases::UNUSED);
            }
        });
        // A write that was answered is on the disk, and one that was not is all or nothing. So the server can stop at any time.
        tokio::select! {
            result = axum::serve(listener, app) => result?,
            () = stop() => {}
        }
        Ok::<_, Failure>(())
    })?;
    std::process::exit(0)
}

/// Waits for a signal to stop. In a container, a program that does not handle them does not get them.
async fn stop() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => return,
                _ = tokio::signal::ctrl_c() => return,
            }
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
