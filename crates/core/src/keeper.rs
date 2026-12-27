//! The language between engine and keeper: JSON lines over a named pipe.
//!
//! A keeper outlives many versions of the engine, so this changes as little as possible. New fields get a default; a new
//! kind of message or a changed meaning gets a new [`PROTOCOL`] number, and the engine keeps speaking the older ones.

use crate::{Millis, ids::*, plugin::Launch};
use serde::{Deserialize, Serialize};

pub const PROTOCOL: u32 = 1;

/// How long a line may get as a JSON text, quotes and escapes counted. It must fit in one message on the pipe with room to spare, or
/// the engine could never read past it. The keeper cuts a longer line of the agent and marks it, and refuses a longer one for it.
pub const MAX_LINE: usize = 48 << 20;

/// What a keeper is started with, in a file named on its command line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KeeperSpec {
    pub run: RunId,
    pub chat: ChatId,
    pub launch: Launch,
    /// The log it writes: one [`Record`] per line.
    pub log: std::path::PathBuf,
    pub pipe: String,
}

/// One line of the keeper's log. Written, and handed to Windows, before the line is passed on.
///
/// Records are counted from 1, without gaps; that number is the read position.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record { pub pos: u64, pub at: Millis, pub what: Said }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Said {
    /// Always the first record.
    Started { pid: u32 },
    /// From the agent.
    In { line: String, /** It was longer than [`MAX_LINE`]; this is its beginning. */ #[serde(default, skip_serializing_if = "std::ops::Not::not")] cut: bool },
    /// To the agent. Written before it is passed on, so "is in the log" means "may have arrived".
    Out { id: LineId, line: String },
    /// What the agent wrote on its error output.
    Err { line: String },
    /// Always the last record, unless the keeper itself was ended.
    Ended { #[serde(default)] code: Option<i32>, #[serde(default)] asked: bool },
    CouldNotStart { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToKeeper {
    /// First, always.
    Hello { protocol: u32 },
    /// Send every record from this position on, and then each new one.
    ReadFrom { pos: u64 },
    /// Pass this line to the agent, unless this id was passed on before.
    Deliver { id: LineId, line: String },
    /// Close the agent's input so it can end by itself; after `wait_ms` end it and all it started by force.
    End { wait_ms: u64 },
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FromKeeper {
    Hello { protocol: u32, run: RunId, chat: ChatId, /** The last record there is. */ last: u64, /** Whether the agent still runs. */ running: bool },
    Record { record: Record },
    /// The line is in the log. `again`: it was there before, and wasn't passed on a second time.
    Delivered { id: LineId, #[serde(default)] again: bool },
    NotDelivered { id: LineId, reason: String },
    /// Another engine took over this keeper; this connection ends.
    Replaced,
    #[serde(other)]
    Other,
}
