//! The language between a screen (window, phone, test program) and the engine: JSON lines, the same for all of them.
//!
//! 1. The screen says [`ToEngine::Hello`]. After a lost connection it says up to which [`Event::pos`] it has everything, and which chats it watches.
//! 2. The engine answers [`FromEngine::Hello`] with a [`Picture`] of how things are, and then the events the screen missed in those chats.
//! 3. After that come only changes, and an answer to each command.
//!
//! Two numbers: `pos` counts over all chats and is only for step 1. Within a chat everything goes by `seq`.

use crate::{Millis, event::*, ids::*, plugin::{Abilities, Env, ImageData, Launch}, status::ChatState};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::{Path, PathBuf}, time::Duration};

pub const PROTOCOL: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToEngine {
    Hello { protocol: u32, /** For the log: `loaf 0.1.0`. */ screen: String, #[serde(default)] have_pos: Option<u64>, #[serde(default)] watch: Vec<ChatId> },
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
    Area { area: Area },
    AreaRemoved { area: AreaId },
    Agent { agent: Box<AgentLine> },
    AgentRemoved { agent: AgentId },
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
        #[serde(default)] attachments: Vec<Attachment>,
        #[serde(default)] model: Option<String>,
        #[serde(default)] effort: Option<String>,
        #[serde(default)] permissions: Permissions,
        #[serde(default)] folders: Vec<PathBuf>,
    },
    Send { chat: ChatId, text: String, #[serde(default)] attachments: Vec<Attachment>, #[serde(default)] when: When },
    /// Hand over a picture. The answer is [`Reply::Image`] with the name to put in an [`Attachment::Image`].
    AddImage { image: ImageData },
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
    /// Put the chat in an area of its project, or in none.
    File { chat: ChatId, area: Option<AreaId> },
    AddArea { project: ProjectId, name: String, #[serde(default)] parent: Option<AreaId> },
    RenameArea { area: AreaId, name: String },
    /// Its chats and the areas in it move up one level.
    RemoveArea { area: AreaId },
    /// From now on send this chat's events, first those after this `seq` (0 = all).
    Watch { chat: ChatId, #[serde(default)] after_seq: u64 },
    Unwatch { chat: ChatId },
    List,
    /// The last `limit` events before this `seq` (`None` = the end), oldest first. For scrolling back, and to open a [`Hit`].
    History { chat: ChatId, #[serde(default)] before_seq: Option<u64>, limit: u32 },
    Search { text: String, #[serde(default)] chat: Option<ChatId>, limit: u32 },
    /// Tokens and limits.
    Usage { #[serde(default)] chat: Option<ChatId> },
    Agents,
    /// It is started once and asked what it can do; one that doesn't answer isn't saved, unless it is new and one of [`AgentSetup::known`]. `change`: one of this short name may be there, and is
    /// started like this from now on. Else it is refused, so that nobody's agent is written over unseen.
    /// `keep`: variables that aren't in its `env` and keep the value they have, as a screen is never told one. Refused when one of them isn't there;
    /// one that is there and named in neither is taken away.
    /// Runs a program on this PC, so a phone may not.
    AddAgent { agent: AgentSetup, #[serde(default)] change: bool, #[serde(default)] keep: Vec<String> },
    /// Start it once and ask again what it can do, for example which models it has. Without a message, so it costs no tokens.
    AskAgent { agent: AgentId },
    /// Ask its own program whether the user is signed in, where [`AgentLine::tells_sign_in`] says so; else it is refused. Costs no tokens. The answer stands in
    /// [`AgentLine::signed_in`], and every screen is told that before this is answered.
    AskSignIn { agent: AgentId },
    /// The agents of the public list, with how to start each. Fetched from the internet; nothing is installed or added.
    PublicAgents,
    /// Its chats stay. Refused while one of them runs.
    RemoveAgent { agent: AgentId },
    /// Whether somebody has tried this agent with a real chat, and it worked.
    SetTested { agent: AgentId, tested: bool },
    /// The user lets agents work in this folder. Asked once per project: without it no agent is started there.
    TrustFolder { folder: PathBuf },
    /// Put this folder in the list of projects, or back in it. It isn't trusted with that.
    AddProject { folder: PathBuf },
    RenameProject { project: ProjectId, name: String },
    /// These first, in this order. Those that aren't named come behind them, in the order they had.
    OrderProjects { projects: Vec<ProjectId> },
    /// Out of the list only: its chats, its history and its folder stay. Refused while a chat in it works, waits, or wants something of the user.
    /// It comes back by itself when something of that begins in it, see [`Project::removed`].
    RemoveProject { project: ProjectId },
    /// The user has seen this chat up to this `seq` (`None`: all of it). For every screen, see [`ChatLine::unseen`].
    Looked { chat: ChatId, #[serde(default)] seq: Option<u64> },
    /// Stop the turn of every chat that works, and hold the messages that wait there. What waits for the user, or for work in the background, is
    /// left alone. The answer is [`Reply::Did`], and comes before the agents have stopped.
    PauseAll,
    /// Every chat that is still paused goes on: one whose turn was stopped gets a message that says so. The answer is [`Reply::Did`].
    GoOn,
    /// What a screen keeps for itself, such as its text size. `screen`: which kind, `window` or `phone`. `None` as the value takes it away.
    KeepSetting { screen: String, name: String, #[serde(default)] value: Option<Value> },
    ScreenSettings { screen: String },
    /// End the engine. Running chats go on, unless `stop_chats`.
    Quit { #[serde(default)] stop_chats: bool },
}

impl Command {
    /// How long a screen waits for the answer before it takes the engine for stuck. Longer than an agent gets that is asked what it can do.
    /// `agents`: those the screen knows.
    pub fn answer_within(&self, agents: &[AgentLine]) -> Duration {
        let asked = match self {
            Command::AddAgent { agent, .. } => tells_within(&agent.program),
            Command::AskAgent { agent } => agents.iter().find(|a| a.id == *agent).map_or(WITH_DOWNLOAD, |a| tells_within(&a.program)),
            _ => return Duration::from_secs(60),
        };
        asked + Duration::from_secs(15)
    }
}

/// How long an agent gets to tell what it can do, when it may have to be downloaded first.
const WITH_DOWNLOAD: Duration = Duration::from_secs(300);

/// Whether this program downloads the agent when it isn't there.
fn downloads(program: &Path) -> bool { program.file_stem().and_then(|p| p.to_str()).is_some_and(|p| ["npx", "uvx", "bunx", "pnpx"].iter().any(|d| p.eq_ignore_ascii_case(d))) }
fn tells_within(program: &Path) -> Duration { if downloads(program) { WITH_DOWNLOAD } else { Duration::from_secs(45) } }

/// Whether this program says by itself if the user is signed in: Claude's. Not one that only starts it, such as `npx`, because that may take the words otherwise.
fn tells_sign_in(talk: Talk, program: &Path) -> bool { talk == Talk::Claude && program.file_stem().and_then(|p| p.to_str()).is_some_and(|p| p.eq_ignore_ascii_case("claude")) }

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
    Image { name: String },
    AreaAdded { area: AreaId },
    /// `note`: what the user still has to do, for example sign in.
    AgentAdded { agent: AgentId, #[serde(default)] note: Option<String> },
    Chats { chats: Vec<ChatLine> },
    Events { events: Vec<Event>, /** There are older ones. */ more: bool },
    Found { hits: Vec<Hit> },
    Usage { total: Tokens, by_agent: Vec<AgentUsage> },
    Agents { agents: Vec<AgentLine> },
    PublicAgents { agents: Vec<PublicAgent> },
    ProjectAdded { project: ProjectId },
    /// Something for all chats at once. `left`: those that should have and couldn't, or that may still do something by themselves.
    Did { chats: Vec<ChatId>, #[serde(default)] left: Vec<ChatId> },
    ScreenSettings { settings: BTreeMap<String, Value> },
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
    pub areas: Vec<Area>,
    pub chats: Vec<ChatLine>,
    pub agents: Vec<AgentLine>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub folder: PathBuf,
    #[serde(default)] pub trusted: bool,
    /// The lowest comes first; equal ones by id.
    #[serde(default)] pub place: u32,
    /// The user took it out of the list, so a list shows neither it nor its chats. It is still told, because those can be found by a search.
    #[serde(default)] pub removed: bool,
}

/// A part of a project that chats are filed under.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area { pub id: AreaId, pub project: ProjectId, #[serde(default)] pub parent: Option<AreaId>, pub name: String }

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
    /// Besides the project folder.
    #[serde(default)] pub folders: Vec<PathBuf>,
    #[serde(default)] pub tokens: Tokens,
    /// Paid on top of a plan, as far as the agent tells.
    #[serde(default)] pub costs_extra: bool,
    /// A turn ended, or its agent did in the middle of something, and no screen has shown that to the user yet. Not for a turn the user stopped, and
    /// not in a chat the user closed.
    #[serde(default)] pub unseen: bool,
    /// By [`Command::PauseAll`]. Until it goes on, or the user writes in it, no message goes to its agent.
    #[serde(default)] pub paused: bool,
    pub made: Millis,
    /// The last time something happened.
    pub changed: Millis,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSetup { pub id: AgentId, pub name: String, pub talk: Talk, pub program: PathBuf, #[serde(default)] pub args: Vec<String>, #[serde(default)] pub env: Env }

impl AgentSetup {
    /// Those the app knows by itself, and how to start them once they are installed. Everybody signs in to them in their own program.
    pub fn known() -> [Self; 2] {
        let agent = |id: &str, name: &str, talk, args: &[&str]| Self { id: id.into(), name: name.into(), talk, program: id.into(), args: args.iter().map(|a| a.to_string()).collect(), env: Env::default() };
        [agent("claude", "Claude Code", Talk::Claude, &[]), agent("grok", "Grok Build", Talk::Acp, &["--no-auto-update", "agent", "--no-leader", "stdio"])]
    }
    /// Whether it is one of those, maybe under another name.
    pub fn is_known(&self) -> bool { Self::known().into_iter().any(|k| Self { name: self.name.clone(), ..k } == *self) }
    pub fn launch(&self, cwd: PathBuf) -> Launch { Launch { program: self.program.clone(), args: self.args.clone(), env: self.env.clone(), cwd } }
    /// Whether its start command is a program that downloads the agent when it isn't there.
    pub fn may_download(&self) -> bool { downloads(&self.program) }
    /// How long it gets to tell what it can do.
    pub fn tells_within(&self) -> Duration { tells_within(&self.program) }
    /// See [`Command::AskSignIn`].
    pub fn tells_sign_in(&self) -> bool { tells_sign_in(self.talk, &self.program) }
}

/// An agent of the public list. Everything in it was written by strangers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PublicAgent {
    pub id: String,
    pub name: String,
    #[serde(default)] pub about: String,
    #[serde(default)] pub version: String,
    /// Where to read about it.
    #[serde(default)] pub page: Option<String>,
    /// Filled in for [`Command::AddAgent`], for the user to look at first. `None`: there is none for this system.
    #[serde(default)] pub setup: Option<AgentSetup>,
    #[serde(default)] pub gets: Gets,
}

/// How the program of a public agent gets on this PC.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Gets {
    /// The user installs it. What it is called then is a guess, from the name in the download.
    #[default]
    ByHand,
    /// The start command downloads it, the first time it is run. It needs this program.
    AtStart { with: String },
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
    /// Whether its program was found. `None`: not known yet.
    #[serde(default)] pub found: Option<bool>,
    /// What its program said when it was last asked ([`Command::AskSignIn`]). `None`: it wasn't asked since the engine began, or didn't say.
    #[serde(default)] pub signed_in: Option<bool>,
    /// Someone has tried it with real chats.
    #[serde(default)] pub tested: bool,
    #[serde(default)] pub abilities: Abilities,
    #[serde(default)] pub limits: Vec<Limit>,
}
impl AgentLine {
    /// See [`Command::AskSignIn`].
    pub fn tells_sign_in(&self) -> bool { tells_sign_in(self.talk, &self.program) }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentUsage { pub agent: AgentId, pub tokens: Tokens, #[serde(default)] pub limits: Vec<Limit> }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hit { pub chat: ChatId, pub seq: u64, pub at: Millis, /** The text around the find. */ pub text: String }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_that_is_downloaded_first_gets_the_time_for_it() {
        for (program, long) in [("npx", true), ("NPX.cmd", true), ("tools/uvx.exe", true), ("claude", false), ("my-npx", false)] {
            let agent = AgentSetup { id: "x".into(), name: "X".into(), talk: Talk::Acp, program: program.into(), args: vec![], env: Env::default() };
            assert_eq!((agent.may_download(), agent.tells_within() > Duration::from_secs(120)), (long, long), "{program}");
            // Else the screen gives up before the engine can say why.
            let line = AgentLine { id: "x".into(), name: "X".into(), talk: Talk::Acp, program: program.into(), args: vec![], env_names: vec![], found: None, signed_in: None, tested: false, abilities: Abilities::default(), limits: vec![] };
            for c in [Command::AskAgent { agent: "x".into() }, Command::AddAgent { agent: agent.clone(), change: false, keep: vec![] }] {
                let within = c.answer_within(std::slice::from_ref(&line));
                // And one that isn't downloaded is not waited for so long.
                assert!(within > agent.tells_within() && (long || within <= Duration::from_secs(60)), "{program}: {within:?}");
            }
            assert!(Command::AskAgent { agent: "new".into() }.answer_within(&[line]) > WITH_DOWNLOAD, "one the screen doesn't know");
        }
    }
}
