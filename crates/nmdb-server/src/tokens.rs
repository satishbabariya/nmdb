//! Who can use which database. The tokens are in a database too, `server.nmdb`.

use std::path::Path;
use std::time::{Duration, SystemTime};

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use nmdb::{Config, Model};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::values::hex;

#[derive(Model)]
struct Token {
    /// The SHA-256 of the token. With this file, nobody can find the token itself, which is random.
    #[key]
    hash: String,
    /// `None` if it is for all databases
    #[index]
    database: Option<String>,
    can_write: bool,
    created: SystemTime,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Access {
    /// All databases, and the tokens
    Admin,
    Database { name: String, can_write: bool },
}

pub struct Tokens {
    config: Config,
}

impl Tokens {
    pub fn open(folder: &Path) -> Result<Self> {
        let config = Config::new(folder.join("server.nmdb")).model::<Token>();
        config.open()?;
        // A file opens in microseconds if it is open already. Another program can change the tokens, so each request opens it.
        let its_config = config.clone();
        std::thread::spawn(move || {
            let mut database = its_config.open()?;
            loop {
                database.changed().wait(Duration::from_secs(3600))?;
                database.refresh()?;
            }
            #[allow(unreachable_code)]
            nmdb::Result::Ok(())
        });
        Ok(Tokens { config })
    }

    /// Makes a token. It cannot be shown again.
    pub fn create(&self, access: &Access) -> Result<String> {
        let mut random = [0; 32];
        getrandom::fill(&mut random).map_err(Error::internal)?;
        let token = format!("nmdb_{}", BASE64_URL_SAFE_NO_PAD.encode(random));
        let (database, can_write) = match access {
            Access::Admin => (None, true),
            Access::Database { name, can_write } => (Some(name.clone()), *can_write),
        };
        self.config.open()?.write(|tx| tx.insert(&Token { hash: hash(&token), database, can_write, created: SystemTime::now() }).map(drop))?;
        Ok(token)
    }

    /// `None` if the token is not valid.
    pub fn find(&self, token: &str) -> Result<Option<Access>> {
        let database = self.config.open()?;
        let Some(token) = database.find::<Token>(&*hash(token))? else { return Ok(None) };
        Ok(Some(match token.database()? {
            None => Access::Admin,
            Some(name) => Access::Database { name: name.into(), can_write: token.can_write()? },
        }))
    }

    pub fn revoke(&self, token: &str) -> Result<bool> {
        let hash = hash(token);
        Ok(self.config.open()?.write(|tx| {
            let key = tx.find::<Token>(&*hash)?.map(|token| token.key());
            key.map_or(Ok(false), |key| tx.delete(key))
        })?)
    }

    /// Makes the tokens of a database invalid, or those for all databases. Returns how many there were.
    pub fn revoke_all(&self, database: Option<&str>) -> Result<usize> {
        Ok(self.config.open()?.write(|tx| tx.delete_where::<Token, _>(|token| match database {
            Some(name) => token.database.eq(name),
            None => token.database.is_none(),
        }))?)
    }
}

fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}
