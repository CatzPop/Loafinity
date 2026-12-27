//! What happens in a chat. Every plug-in turns its agent's messages into these.

use crate::{Millis, ids::*};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One saved event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Counts up over all chats. A screen that lost its connection says "I have up to this one".
    pub pos: u64,
    pub chat: ChatId,
    /// Counts up within the chat, from 1, without gaps.
    pub seq: u64,
    pub at: Millis,
    /// Where it came from, if an agent's line caused it. See [`Origin`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    pub body: EventBody,
}

/// The record of the keeper's log an event came from. All events of a record are saved in one step together with its position,
/// so after a restart, when the log is played again, everything up to that position is skipped. It goes by position and not by
/// counting events, because after an update the plug-in may make more or fewer events of an old line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub run: RunId,
    /// [`crate::keeper::Record::pos`].
    pub pos: u64,
    /// The how-manieth event of this record, from 0.
    #[serde(default)]
    pub part: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventBody {
    /// An agent's program was started for this chat.
    RunStarted { run: RunId, resumed: bool },
    /// The agent named the chat. Needed to resume it.
    SessionKnown { session: SessionId, #[serde(default)] agent_version: Option<String> },
    /// The agent's program ended. Whatever was still open in this run is over.
    RunEnded { run: RunId, end: RunEnd },

    TurnStarted,
    TurnEnded { end: TurnEnd, #[serde(default)] need: Option<Need> },

    /// The user wrote something. Its text never changes; [`EventBody::MessageMoved`] tells how far it got.
    MessageAdded { message: MessageId, text: String, #[serde(default)] attachments: Vec<Attachment> },
    MessageMoved { message: MessageId, state: MessageState },

    /// A finished piece. While it is being written it goes out as [`Live`], which is not saved.
    Text { block: BlockId, text: String },
    Thinking { block: BlockId, text: String },

    ToolStarted { tool: ToolId, name: String, what: ToolKind, title: String, #[serde(default)] input: Value },
    ToolEnded { tool: ToolId, ok: bool, #[serde(default)] output: String, #[serde(default)] files: Vec<FileChange> },

    Asked { ask: Ask },
    AskAnswered { ask: AskId, answer: Answer },
    /// The agent no longer waits for it, for example because the turn was stopped. The end of a turn alone doesn't say that.
    AskGone { ask: AskId },

    TokensUsed { tokens: Tokens },
    /// Limits belong to the account, not the chat, but arrive in one.
    LimitsSeen { limits: Vec<Limit> },

    SettingChanged { setting: Setting },
    TitleChanged { title: String, by: TitleBy },
    /// The user put the chat away. Its history stays; a new message opens it again.
    Closed,
    Reopened,
    Notice { level: NoticeLevel, text: String },
    /// A line the plug-in doesn't know. Kept, never dropped.
    Unknown { line: String },
}

/// Pieces for whoever is watching now. Never saved: the finished piece is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Live {
    /// More text for this block.
    Text { block: BlockId, piece: String },
    Thinking { block: BlockId, piece: String },
    /// More of what a running tool prints or is being given.
    Tool { tool: ToolId, piece: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum RunEnd {
    /// Because we asked: the chat was closed, or its agent was idle.
    Asked,
    /// By itself or by force, while nobody asked.
    Died { #[serde(default)] code: Option<i32> },
    /// The keeper is gone too, for example after a restart of the PC. How it ended is not known.
    Lost,
    CouldNotStart { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "how", rename_all = "snake_case")]
pub enum TurnEnd {
    Finished,
    /// The user stopped it, or said no to an agent that ends its turn at a no.
    Stopped,
    Failed { reason: String, #[serde(default)] why: FailWhy },
    /// The agent ended in the middle of it.
    CutOff,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailWhy {
    /// A plan's limit is reached.
    Limit,
    /// The user has to sign in, in the agent's own program.
    SignIn,
    #[default]
    Other,
}

/// What the agent says it needs at the end of a turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", content = "text", rename_all = "snake_case")]
pub enum Need { Reply(String), Decision(String), Waiting(String), Nothing }

/// How far a message of the user got.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageState {
    /// Saved, and held by the engine.
    Waiting,
    /// Given to the keeper. From here on it is never simply sent again.
    Sent,
    /// The agent has it.
    TakenUp,
    /// The turn that answered it has ended.
    Answered,
    /// After a crash nobody can tell whether it arrived: the user is asked.
    Unclear,
    /// The user took it back before it was sent, or nobody could tell whether it arrived and the user left it at that.
    TakenBack,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Attachment {
    /// A picture, kept by the engine under this name.
    Image { name: String, mime: String },
    /// A file or folder on this PC; the agent gets the path.
    Path { path: String },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind { Read, Edit, Command, Search, Web, Agent, #[default] Other }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange { pub path: String, #[serde(default)] pub diff: Option<String> }

/// Something the agent waits for.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ask {
    pub id: AskId,
    #[serde(default)]
    pub tool: Option<ToolId>,
    /// One line: "Run a command", "Change src/main.rs".
    pub title: String,
    /// The whole command or change. Never shortened: the user decides on what is really run.
    #[serde(default)]
    pub details: String,
    pub what: AskWhat,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AskWhat {
    /// May it do this? The buttons are the ones the agent offers.
    Approval { options: Vec<Choice>, #[serde(default)] deny_with_reason: bool },
    Questions { questions: Vec<Question> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice { pub id: String, pub what: ChoiceKind, pub label: String }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceKind { AllowOnce, AllowAlways, DenyOnce, DenyAlways }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub several: bool,
    #[serde(default)]
    pub own_text: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption { pub id: String, pub label: String, #[serde(default)] pub about: String }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    /// One of the [`Choice`]s, with a reason where the agent takes one.
    Choice { id: String, #[serde(default)] reason: Option<String> },
    Questions { answers: Vec<QuestionAnswer> },
    /// The user closed the question without an answer.
    Skipped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer { pub question: String, #[serde(default)] pub options: Vec<String>, #[serde(default)] pub text: Option<String> }

/// What a turn used. `None` = the agent didn't say, which is not the same as 0.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(default)] pub model: Option<String>,
    /// All that was read, the cached part included.
    #[serde(default)] pub input: Option<u64>,
    #[serde(default)] pub output: Option<u64>,
    /// The part of `input` that came from the cache.
    #[serde(default)] pub cache_read: Option<u64>,
    /// The part of `input` that was written to the cache.
    #[serde(default)] pub cache_write: Option<u64>,
    /// The part of `output` that was thinking.
    #[serde(default)] pub thinking: Option<u64>,
    /// How full the chat's memory is now, and how much fits.
    #[serde(default)] pub context: Option<u64>,
    #[serde(default)] pub context_size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    /// `five_hour`, `week`, or the agent's own word.
    pub window: String,
    /// 0 to 100, or more.
    pub used_percent: f64,
    #[serde(default)] pub resets_at: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "what", content = "value", rename_all = "snake_case")]
pub enum Setting { Model(String), Effort(String), Permissions(Permissions), /** Folders besides the project folder: the whole list. */ Folders(Vec<std::path::PathBuf>) }

/// The same four words for every agent. The plug-in matches them to its agent's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permissions { #[default] AskFirst, EditsOk, Auto, PlanOnly }

/// A title the user typed wins over every other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TitleBy { FirstMessage, Agent, User }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel { Info, Warning, Error }
