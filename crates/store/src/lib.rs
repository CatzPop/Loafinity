//! The database: history, search and tokens. One SQLite file; only the engine opens it. The why is in `docs/design.md`.
//!
//! - [`Store::open`] checks the file first. What is damaged, newer or not ours is refused and left as it was, never replaced.
//! - [`Store::write`] saves all that is done in it in one step, or nothing.
//! - [`Writer::add_records`] saves what an agent's lines led to together with "read up to here", so after a crash nothing is lost and
//!   nothing is saved twice.
//!
//! What a chat looks like in a list follows from its events and is kept beside them (`line.rs`).

mod events;
#[cfg(test)]
mod full_disk;
mod line;
mod open;
mod read;
mod search;
mod write;

pub use events::{After, FromRecord};
pub use read::{AskState, Run, SavedAgent, SavedAsk, SavedChat, SavedMessage};
pub use write::{NewChat, Writer};

use loaf_core::command::Problem;
use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior, config::DbConfig};
use std::{cell::Cell, fs::File, io, path::{Path, PathBuf}};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the history file is damaged ({0}). It was left as it is")]
    Damaged(String),
    #[error("the history file was made by a newer version of the app (version {file}, this app knows up to {known}). It was left as it is")]
    Newer { file: i64, known: i64 },
    #[error("this is not a history file of this app. It was left as it is")]
    NotOurs,
    #[error("the history file is in use by another program")]
    InUse,
    #[error("the disk is full, so this was not saved")]
    DiskFull,
    /// One thing in the file has a form this app can't read. The rest is fine.
    #[error("a part of the history can't be read: {0}")]
    Unreadable(String),
    #[error("there is no such {0}")]
    NotThere(&'static str),
    #[error("{0}")]
    Refused(String),
    #[error("the history file can't be used: {0}")]
    Io(io::Error),
    #[error("the history file can't be used: {0}")]
    Sql(rusqlite::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        use rusqlite::Error as E;
        match e.sqlite_error_code() {
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase) => Self::Damaged(e.to_string()),
            Some(ErrorCode::DiskFull) => Self::DiskFull,
            // The small helper file beside it could not be made longer.
            _ if e.sqlite_extended_error_code() == Some(rusqlite::ffi::SQLITE_IOERR_SHMSIZE) => Self::DiskFull,
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::InUse,
            _ if matches!(e, E::FromSqlConversionFailure(..) | E::InvalidColumnType(..) | E::IntegralValueOutOfRange(..)) => Self::Unreadable(e.to_string()),
            _ => Self::Sql(e),
        }
    }
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self { if e.kind() == io::ErrorKind::StorageFull { Self::DiskFull } else { Self::Io(e) } }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self { Self::Unreadable(e.to_string()) }
}
impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        match e { Error::NotThere(what) => Self::NotThere { what: what.into() }, e => Self::Failed { text: e.to_string() } }
    }
}

/// The open database. Belongs to one thread at a time.
pub struct Store {
    conn: Connection,
    file: PathBuf,
    /// Damage was met while working. From then on nothing is written any more.
    broken: Cell<bool>,
    /// Held as long as the store is open, and let go by the system when the engine dies: one engine at a time.
    _lock: File,
}

impl Store {
    /// Opens the file, or makes it when there is none. Waits up to a second for an engine that is just ending.
    pub fn open(file: impl AsRef<Path>) -> Result<Self> { open::open(file.as_ref(), open::STEPS) }

    pub fn file(&self) -> &Path { &self.file }

    /// Everything `f` saves is saved in one step, on the disk when this returns. When `f` or the saving fails, nothing of it is.
    pub fn write<T>(&mut self, f: impl FnOnce(&Writer) -> Result<T>) -> Result<T> {
        if self.broken.get() { return Err(Error::Damaged("found earlier; nothing is written to it any more".into())); }
        self.look(|c| {
            let tx = Transaction::new_unchecked(c, TransactionBehavior::Immediate)?;
            let w = Writer::new(self);
            let out = f(&w)?;
            // An error `f` swallowed: half of something may be in there.
            if let Some(e) = w.failed() { return Err(e); }
            tx.commit()?;
            Ok(out)
        })
    }

    /// Every use of the connection goes through here, so damage is noticed wherever it shows.
    fn look<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        f(&self.conn).inspect_err(|e| if matches!(e, Error::Damaged(_)) && !self.broken.replace(true) {
            tracing::error!(file = %self.file.display(), "{e}");
            // Else closing would still move the last changes into the damaged file.
            if let Err(e) = self.conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true) { tracing::error!("{e}"); }
        })
    }
}

/// SQLite counts with a sign. Nothing we count gets near the end of it.
fn n(v: u64) -> i64 { i64::try_from(v).unwrap_or(i64::MAX) }
fn u(v: i64) -> u64 { v.max(0) as u64 }

/// The word a simple enum has in JSON, without the quotes.
fn word<T: serde::Serialize>(v: &T) -> Result<String> {
    match serde_json::to_value(v)? { serde_json::Value::String(s) => Ok(s), other => Ok(other.to_string()) }
}
fn from_word<T: serde::de::DeserializeOwned>(s: String) -> Result<T> { Ok(serde_json::from_value(serde_json::Value::String(s))?) }
