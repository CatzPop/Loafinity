//! The language between a screen (window, phone, test program) and the engine: JSON lines, the same for all of them.
//!
//! 1. The screen says [`ToEngine::Hello`], with the last position it has.
//! 2. The engine answers [`FromEngine::Hello`], and a [`Picture`] of everything.
//! 3. After that come only changes, and an answer to each command.

use crate::{Millis, event::*, ids::*, plugin::{Abilities, Launch}, status::ChatState};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const PROTOCOL: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToEngine {
    Hello { protocol: u32, /** For the log: `loaf 0.1.0`. */ screen: String },
    /// The same id twice does it once, and gives the same answer.
    Do { id: CommandId, command: Command },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FromEngine {
    Hello { protocol: u32, engine: String, picture: Box<Picture> },
    Answer { id: CommandId, result: Result<Reply, Problem> },
    /// Something happened in a chat this screen watches.
    Event { event: Event },
    Live { chat: ChatId, live: Live },
    /// The line of a chat in the list changed, watched or not.
    Chat { chat: Box<ChatLine> },
    ChatDeleted { chat: ChatId },
    Project { project: Project },
    Agent { agent: Box<AgentLine> },
    /// This screen was too slow, or the engine is ending. Connect again and go on from the last position.
    Bye { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    /// A new chat, with its first message or still empty.
    Start {
        agent: AgentId,
        folder: PathBuf,
        #[serde(default)] text: Option<String>,
        #[serde(default)] model: Option<String>,
        #[serde(default)] effort: Option<String>,
        #[serde(default)] permissions: Permissions,
        #[serde(default)] folders: Vec<PathBuf>,
    },
    Send { chat: ChatId, text: String, #[serde(default)] attachments: Vec<Attachment>, #[serde(default)] when: When },
    /// Take back a message that is still waiting.
    TakeBack { chat: ChatId, message: MessageId },
    /// For a message of which nobody knows whether it arrived.
    Settle { chat: ChatId, message: MessageId, send_again: bool },
    Answer { chat: ChatId, ask: AskId, answer: Answer },
    /// Stop the turn; the chat stays.
    Stop { chat: ChatId },
    /// Start the agent again for a chat whose agent has ended.
    Resume { chat: ChatId },
    /// End the agent and put the chat away.
    Close { chat: ChatId },
    /// Close it and remove its history from the app. The agent's own history stays.
    Delete { chat: ChatId },
    Set { chat: ChatId, setting: Setting },
    Rename { chat: ChatId, title: String },
    /// From now on send this chat's events, first those after `after` (0 = all).
    Watch { chat: ChatId, #[serde(default)] after: u64 },
    Unwatch { chat: ChatId },
    List,
    /// At most `limit` events before position `before`, the newest first. For scrolling back.
    History { chat: ChatId, #[serde(default)] before: Option<u64>, limit: u32 },
    Search { text: String, #[serde(default)] chat: Option<ChatId>, limit: u32 },
    /// Tokens and limits.
    Usage { #[serde(default)] chat: Option<ChatId> },
    Agents,
    /// Runs a program on this PC, so a phone may not.
    AddAgent { agent: AgentSetup },
    RemoveAgent { agent: AgentId },
    TrustFolder { folder: PathBuf },
    /// End the engine. Running chats go on, unless `stop_chats`.
    Quit { #[serde(default)] stop_chats: bool },
}

/// When a message goes to an agent that is working.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// Into the running turn where the agent can, else after it.
    #[default]
    Soon,
    /// After the turn.
    After,
    /// Break into the turn.
    Now,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reply {
    Ok,
    Started { chat: ChatId, #[serde(default)] message: Option<MessageId> },
    /// Saved: it is not lost any more.
    Accepted { message: MessageId },
    Chats { chats: Vec<ChatLine> },
    Events { events: Vec<Event>, /** There are older ones. */ more: bool },
    Found { hits: Vec<Hit> },
    Usage { total: Tokens, by_agent: Vec<AgentUsage> },
    Agents { agents: Vec<AgentLine> },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Problem {
    #[error("there is no such {what}")]
    NotThere { what: String },
    /// Another screen, or an earlier click, was first.
    #[error("already answered")]
    AlreadyAnswered,
    #[error("the agent no longer waits for this")]
    AskGone,
    #[error("this agent can't do that")]
    CannotDo,
    /// The screen asks the user, sends `TrustFolder`, and tries again.
    #[error("{} is not trusted yet", folder.display())]
    NotTrusted { folder: PathBuf },
    #[error("not allowed from here")]
    NotAllowed,
    #[error("{text}")]
    Failed { text: String },
}

/// Everything a screen needs to draw its first frame.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Picture {
    /// All events up to here are in it.
    pub pos: u64,
    pub projects: Vec<Project>,
    pub chats: Vec<ChatLine>,
    pub agents: Vec<AgentLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project { pub id: ProjectId, pub name: String, pub folder: PathBuf, #[serde(default)] pub trusted: bool }

/// A chat as it stands in a list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatLine {
    pub id: ChatId,
    pub project: ProjectId,
    #[serde(default)] pub area: Option<AreaId>,
    pub agent: AgentId,
    pub title: String,
    pub state: ChatState,
    /// What the chat waits for, in the agent's words.
    #[serde(default)] pub need: Option<Need>,
    /// Open questions, whole, so they can be answered from the list.
    #[serde(default)] pub asks: Vec<Ask>,
    /// Whether an agent's program runs for it.
    pub running: bool,
    #[serde(default)] pub model: Option<String>,
    #[serde(default)] pub effort: Option<String>,
    #[serde(default)] pub permissions: Permissions,
    #[serde(default)] pub tokens: Tokens,
    /// Paid on top of a plan, as far as the agent tells.
    #[serde(default)] pub costs_extra: bool,
    pub made: Millis,
    /// The last time something happened.
    pub changed: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSetup { pub id: AgentId, pub name: String, pub talk: Talk, pub program: PathBuf, #[serde(default)] pub args: Vec<String>, #[serde(default)] pub env: std::collections::BTreeMap<String, String> }

impl AgentSetup {
    pub fn launch(&self, cwd: PathBuf) -> Launch { Launch { program: self.program.clone(), args: self.args.clone(), env: self.env.clone(), cwd } }
}

/// Which plug-in speaks with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Talk { Claude, Acp }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentLine {
    pub id: AgentId,
    pub name: String,
    pub talk: Talk,
    pub program: PathBuf,
    #[serde(default)] pub args: Vec<String>,
    /// Only the names of what the user put in the agent's environment: a value can be a key, and keys go to no screen.
    #[serde(default)] pub env_names: Vec<String>,
    /// Whether its program was found.
    pub found: bool,
    /// Someone has tried it with real chats.
    #[serde(default)] pub tested: bool,
    #[serde(default)] pub abilities: Abilities,
    #[serde(default)] pub limits: Vec<Limit>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentUsage { pub agent: AgentId, pub tokens: Tokens, #[serde(default)] pub limits: Vec<Limit> }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit { pub chat: ChatId, pub seq: u64, pub at: Millis, /** The text around the find. */ pub text: String }
