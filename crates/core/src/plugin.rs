//! What a plug-in for one way of talking (Claude's own, ACP) must offer.
//!
//! **It translates and nothing else.** It opens no file, starts no program and decides nothing.
//!
//! **It must be repeatable.** After a restart the engine makes a fresh plug-in and plays the run's whole log to it again. The same
//! log must give the same [`Out`]s in the same order. So a plug-in uses no clock, no chance and no id of its own making: only what is in
//! the lines. For the same reason it learns what was sent from the log too: [`Plugin::compose`] changes nothing, and the line
//! comes back through [`Plugin::on_record`] once the keeper has written it down.

use crate::{Millis, event::*, ids::*, keeper::Said};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt, path::PathBuf};

/// What is added to an agent's environment. The values can be keys, so printing it for a log shows only the names.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Env(pub BTreeMap<String, String>);
impl fmt::Debug for Env {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.debug_set().entries(self.0.keys()).finish() }
}

/// How to start the agent's program.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Launch {
    pub program: PathBuf,
    #[serde(default)]
    pub args: Vec<String>,
    /// Added to the environment the engine itself has.
    #[serde(default)]
    pub env: Env,
    pub cwd: PathBuf,
}

/// What a plug-in is made with. It stays the same for the whole run, and is saved with it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    /// Goes into every [`AskId`], so a late answer can't land on a question of another run.
    pub run: RunId,
    /// The agent's program, arguments and environment as the user set them up; `cwd` is the project folder.
    pub agent: Launch,
    /// The chat to go on with, or `None` for a new one.
    #[serde(default)]
    pub resume: Option<SessionId>,
    /// A name for a new chat, for agents that let us choose it.
    pub new_session: SessionId,
    /// Folders the agent may use besides the project folder.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permissions: Permissions,
    /// Extra instructions for the agent, where it takes any.
    #[serde(default)]
    pub note: Option<String>,
    /// The user's own folder, for agents that keep their history there.
    pub home: PathBuf,
}

/// A line for the agent. `id` follows from what the line is for, never from chance: after a restart the same line is given out
/// again with the same id, and the keeper ignores it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendLine { pub id: LineId, pub line: String }

#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    /// To be saved.
    Event(EventBody),
    /// For whoever is watching.
    Live(Live),
    /// The plug-in answers its agent, for example the next step of signing in.
    Send(SendLine),
    /// The agent is ready for a message. Comes again when that changes, for example at the end of a turn.
    Ready(Readiness),
    /// While resuming: this message is in the agent's own history.
    HistoryHas(MessageId),
    /// While resuming: the whole history has been seen, so a message that didn't come up is not in it.
    HistoryDone,
    /// What this agent can do is known now, or has changed.
    Abilities(Box<Abilities>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Readiness {
    /// Starting up, or in a turn it takes nothing in.
    No,
    /// Nothing is running: a message starts a turn.
    ForTurn,
    /// In a turn, and a message joins it.
    InTurn,
}

/// What the user wants from the agent of a chat.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToAgent {
    /// `now`: break into the running turn. Only where [`Abilities::send_now`] says so.
    Message { message: MessageId, text: String, #[serde(default)] images: Vec<ImageData>, #[serde(default)] paths: Vec<String>, #[serde(default)] now: bool },
    Answer { ask: AskId, answer: Answer },
    /// Stop the turn. The agent stays.
    Stop { command: CommandId },
    Set { command: CommandId, setting: Setting },
    /// Ask for the account's limits, where [`Abilities::ask_limits`] says so.
    AskLimits { command: CommandId },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageData { pub mime: String, pub base64: String }

/// What an agent can do, as far as it told. The screens offer this and nothing more.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Abilities {
    #[serde(default)] pub version: Option<String>,
    #[serde(default)] pub models: Vec<Model>,
    #[serde(default)] pub permissions: Vec<Permissions>,
    #[serde(default)] pub resume: bool,
    /// A message sent during a turn is read in that turn.
    #[serde(default)] pub joins_turn: bool,
    /// A message can break into a turn.
    #[serde(default)] pub send_now: bool,
    #[serde(default)] pub images: bool,
    #[serde(default)] pub ask_limits: bool,
    /// Its folders can change while it runs. Else the engine starts it again between two turns.
    #[serde(default)] pub folders_live: bool,
    /// The agent tells when work goes on in the background after a turn.
    #[serde(default)] pub tells_background: bool,
    /// It is paid per use with an API key, so every model costs extra. `None`: it hasn't told, or never does.
    #[serde(default)] pub by_key: Option<bool>,
    /// How the names of the models begin that are in the user's plan, where any other model is paid on top of it. Empty: it has no such rule.
    #[serde(default)] pub in_plan: Vec<String>,
}

impl Abilities {
    /// The model of the list with this name, or with this real name. Its own choice (`default`) may stand for the same model as another one: then
    /// it is the other, which says more. What stands behind a name in `[]`, as in `x[1m]`, counts only when both are listed.
    pub fn model(&self, name: &str) -> Option<&Model> {
        let bare = |n: &str| n.split('[').next().map(String::from);
        let find = |is: &dyn Fn(&str) -> bool| {
            let of = |own: bool| self.models.iter().find(|m| (m.id == "default") == own && m.real.as_deref().is_some_and(is));
            of(false).or_else(|| of(true))
        };
        self.models.iter().find(|m| m.id == name).or_else(|| find(&|r| r == name)).or_else(|| find(&|r| bare(r) == bare(name)))
    }

    /// Whether a model is paid on top of the user's plan. One that isn't in the list, because it is new or gone from it, goes by its name. `None`: not known.
    pub fn costs_extra(&self, model: &str) -> Option<bool> {
        let by_name = || (!self.in_plan.is_empty()).then(|| !self.in_plan.iter().any(|p| model.starts_with(p.as_str())));
        self.model(model).map(|m| m.costs_extra).or_else(by_name)
    }

    /// What an agent tells when it is started, with what it can't know yet as it was told before.
    pub fn after(mut self, old: &Self) -> Self {
        if self.version.is_none() { self.version.clone_from(&old.version); }
        if self.by_key.is_none() {
            self.by_key = old.by_key;
            if self.by_key == Some(true) { self.models.iter_mut().for_each(|m| m.costs_extra = true); }
        }
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Model {
    pub id: String,
    /// The full name of the model that `id` stands for now, where the agent tells. It may report the model in use by this one.
    #[serde(default)] pub real: Option<String>,
    pub name: String,
    #[serde(default)] pub about: String,
    #[serde(default)] pub efforts: Vec<String>,
    /// Paid on top of the user's plan, as far as known.
    #[serde(default)] pub costs_extra: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("this agent can't do that")]
    CannotDo,
    #[error("not now: {0}")]
    NotNow(String),
    #[error("no open question {0}")]
    NoSuchAsk(AskId),
}

/// How to find out, after a crash, whether a message arrived.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryWay {
    /// The agent tells it while resuming: [`Out::HistoryHas`] and [`Out::HistoryDone`].
    WhenResuming,
    /// In a file with this name, somewhere under this folder. The engine reads it and asks [`Plugin::arrived`].
    File { under: PathBuf, name: String },
    /// No way: ask the user.
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrived { Yes, No, CannotTell }

pub trait Plugin: Send {
    /// The program to start, with the arguments this way of talking needs.
    fn launch(&self) -> Launch;
    /// What to send before anything has come in.
    fn opening(&self) -> Vec<SendLine>;
    /// The lines that do this. Changes nothing: see the top of this file.
    fn compose(&self, what: &ToAgent) -> Result<Vec<SendLine>, Refused>;
    /// The next record of the log, whichever way it went. A line it doesn't know becomes [`EventBody::Unknown`]; an
    /// unknown request is also answered with a refusal, so the agent doesn't wait forever.
    ///
    /// At [`Said::Ended`] and [`Said::CouldNotStart`] it closes what is still open: [`EventBody::AskGone`] and [`TurnEnd::CutOff`].
    /// The engine adds [`EventBody::RunEnded`] itself.
    ///
    /// An open question stays open until it is answered or an [`EventBody::AskGone`] comes, so a stopped turn must give one for each.
    fn on_record(&mut self, at: Millis, said: &Said) -> Vec<Out>;
    /// Like `on_record` for a keeper that is gone without a last record.
    fn on_lost(&mut self) -> Vec<Out>;
    fn history(&self) -> HistoryWay;
    /// Whether the message is in the text of the agent's history file.
    fn arrived(&self, history: &str, message: MessageId) -> Arrived;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_an_agent_has_not_told_yet_stays_as_it_was() {
        let told = |key, version: Option<&str>, extra| Abilities { by_key: key, version: version.map(Into::into), models: vec![Model { id: "m".into(), costs_extra: extra, ..Model::default() }], ..Abilities::default() };
        let old = told(Some(true), Some("1"), true);
        assert_eq!(told(None, None, false).after(&old), old);
        assert_eq!(told(Some(false), Some("2"), false).after(&old), told(Some(false), Some("2"), false));
        // Marked for another reason than a key.
        assert_eq!(told(None, None, false).after(&told(None, None, true)), told(None, None, false));
    }

    #[test]
    fn a_model_that_is_not_listed_costs_extra_by_its_name() {
        let listed = |id: &str, costs_extra| Model { id: id.into(), costs_extra, ..Model::default() };
        let mut a = Abilities { models: vec![listed("own-1", false), listed("own-dear", true)], in_plan: vec!["own".into()], ..Abilities::default() };
        assert_eq!(["own-1", "own-dear", "own-2", "other"].map(|m| a.costs_extra(m)), [Some(false), Some(true), Some(false), Some(true)]);
        a.models.clear();
        assert_eq!(["own-1", "other"].map(|m| a.costs_extra(m)), [Some(false), Some(true)]);
        a.in_plan.clear();
        assert_eq!(a.costs_extra("other"), None);
    }

    #[test]
    fn a_model_is_found_by_its_real_name_too() {
        let listed = |id: &str, real: Option<&str>| Model { id: id.into(), real: real.map(Into::into), costs_extra: id == "big", ..Model::default() };
        let mut a = Abilities { models: vec![listed("default", Some("big-2")), listed("big", Some("big-2")), listed("own", None)], ..Abilities::default() };
        let found = |a: &Abilities, name: &str| a.model(name).map(|m| m.id.clone());
        assert_eq!(["big-2", "big", "default", "own", "big-1"].map(|n| found(&a, n)), [Some("big".into()), Some("big".into()), Some("default".into()), Some("own".into()), None]);
        assert_eq!(a.costs_extra("big-2"), Some(true));
        assert_eq!(found(&a, "big-2[1m]"), Some("big".into()), "the same model with more room");
        a.models.push(listed("big[1m]", Some("big-2[1m]")));
        assert_eq!(["big-2[1m]", "big-2"].map(|n| found(&a, n)), [Some("big[1m]".into()), Some("big".into())]);
        a.models.remove(1);
        assert_eq!(found(&a, "big-2"), Some("default".into()), "better than none");
    }

    // The engine keeps plug-ins of different kinds side by side.
    #[test]
    fn a_plugin_can_be_boxed() { fn _takes(_: Box<dyn Plugin>) {} }
}
