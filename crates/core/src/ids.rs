//! Ids. Each kind has its own type, so a chat's id can't be passed where a message's belongs.

use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};
use uuid::Uuid;

macro_rules! uuid_ids { ($($(#[$doc:meta])* $name:ident),* $(,)?) => { $(
    $(#[$doc])*
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct $name(pub Uuid);
    impl $name {
        /// A new one. Later ones sort after earlier ones.
        #[allow(clippy::new_without_default)]
        pub fn new() -> Self { Self(Uuid::now_v7()) }
    }
    impl fmt::Display for $name { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { self.0.fmt(f) } }
    impl FromStr for $name { type Err = uuid::Error; fn from_str(s: &str) -> Result<Self, Self::Err> { Uuid::parse_str(s).map(Self) } }
)* } }

macro_rules! text_ids { ($($(#[$doc:meta])* $name:ident),* $(,)?) => { $(
    $(#[$doc])*
    #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
    #[serde(transparent)]
    pub struct $name(pub String);
    impl fmt::Display for $name { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
    impl From<&str> for $name { fn from(s: &str) -> Self { Self(s.into()) } }
    impl From<String> for $name { fn from(s: String) -> Self { Self(s) } }
)* } }

uuid_ids! {
    ProjectId,
    AreaId,
    ChatId,
    /// One start of an agent's program for a chat. Resuming a chat gives a new run.
    RunId,
    /// A message of the user. The agent gets it too, so its own history can tell whether the message arrived.
    MessageId,
    /// Given by the screen. The same id twice does the command once.
    CommandId,
}

text_ids! {
    /// The user's agents: `claude`, `grok`, or a name for one they added.
    AgentId,
    /// The agent's own name for a chat, needed to resume it.
    SessionId,
    /// One use of a tool, as the agent names it.
    ToolId,
    /// One question or request for approval. Unique within a chat, over all its runs: an agent may count from 0 again after a
    /// restart, and a late "allow" must never land on another question. So a plug-in puts the run in it.
    AskId,
    /// One piece of text or thinking. Unique within a run.
    BlockId,
    /// One line for the agent. The keeper passes each id on once.
    LineId,
}
