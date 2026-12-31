//! Reading, except events (`events.rs`) and search.

use crate::{Error, Result, Store, events::{self, uuid}, from_word, line, u, word, write::folder_key};
use loaf_core::{Millis, command::*, event::*, ids::*, plugin::{Abilities, ImageData, RunSpec}, status::Status};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::path::{Path, PathBuf};

/// A chat with what only the engine needs.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedChat { pub line: ChatLine, pub status: Status, /** Needed to resume it. */ pub session: Option<SessionId>, pub agent_version: Option<String>, /** It is paused, and its turn was stopped for that. */ pub cut: bool, /** That turn still goes on. */ pub to_stop: bool, /** The stop meant for the turn that goes on. With `to_stop` it is that of the pause, else the user's. */ pub stop: Option<CommandId> }

#[derive(Clone, Debug, PartialEq)]
pub struct SavedAgent { pub setup: AgentSetup, pub tested: bool, pub abilities: Abilities, pub limits: Vec<Limit> }

/// One start of an agent's program.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub chat: ChatId,
    /// What its plug-in was made with; [`RunSpec::run`] is its id.
    pub spec: RunSpec,
    pub log: PathBuf,
    pub pipe: String,
    pub started: Millis,
    /// Every record of its log up to here is saved.
    pub read_pos: u64,
    pub ended: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedMessage { pub id: MessageId, pub chat: ChatId, pub seq: u64, pub at: Millis, pub text: String, pub attachments: Vec<Attachment>, pub state: MessageState, pub when: When }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskState {
    Open,
    /// The user has answered, and the answer is on its way to the agent.
    Given,
    Answered,
    /// The agent stopped waiting for it.
    Gone,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedAsk { pub ask: Ask, pub state: AskState, pub answer: Option<Answer> }

const CHAT: &str = "SELECT id, project, area, agent, made, changed, costs_extra, line, end_seq > seen_seq, paused, stop FROM chats";
const PROJECT: &str = "SELECT id, name, folder, trusted, place, removed FROM projects";
const AGENT: &str = "SELECT setup, tested, abilities FROM agents";
const RUN: &str = "SELECT chat, spec, log, pipe, started, read_pos, ended FROM runs";

impl Store {
    pub fn projects(&self) -> Result<Vec<Project>> { self.all(&format!("{PROJECT} ORDER BY place, id"), [], project) }
    pub fn project(&self, project: ProjectId) -> Result<Option<Project>> { self.one(&format!("{PROJECT} WHERE id = ?"), [project.0.as_bytes()], self::project) }
    /// The project of this folder, however its name is written.
    pub fn project_of(&self, folder: &Path) -> Result<Option<Project>> {
        let Some(folder) = folder.to_str() else { return Ok(None) };
        self.one(&format!("{PROJECT} WHERE folder_key = ?"), [folder_key(folder)], project)
    }
    pub fn areas(&self) -> Result<Vec<Area>> {
        self.all("SELECT id, project, parent, name FROM areas ORDER BY id", [], |r| {
            let parent: Option<[u8; 16]> = r.get(2)?;
            Ok(Area { id: AreaId(uuid(r, 0)?), project: ProjectId(uuid(r, 1)?), parent: parent.map(|p| AreaId(uuid::Uuid::from_bytes(p))), name: r.get(3)? })
        })
    }

    /// One that can't be read is left out, so that the others still work; [`Store::agent`] says what is wrong with it.
    pub fn agents(&self) -> Result<Vec<SavedAgent>> {
        let found = self.all(&format!("{AGENT} ORDER BY id"), [], |r| match self.saved_agent(r) {
            Err(Error::Unreadable(why)) => { tracing::error!("an agent is left out, it can't be read: {why}"); Ok(None) }
            a => a.map(Some),
        })?;
        Ok(found.into_iter().flatten().collect())
    }
    pub fn agent(&self, agent: &AgentId) -> Result<Option<SavedAgent>> { self.one(&format!("{AGENT} WHERE id = ?"), [&agent.0], |r| self.saved_agent(r)) }
    fn saved_agent(&self, r: &Row) -> Result<SavedAgent> {
        let setup: AgentSetup = serde_json::from_str(&r.get::<_, String>(0)?)?;
        Ok(SavedAgent { limits: self.limits(&setup.id)?, setup, tested: r.get(1)?, abilities: serde_json::from_str(&r.get::<_, String>(2)?)? })
    }
    /// The limits of the agent's account, as last seen.
    pub fn limits(&self, agent: &AgentId) -> Result<Vec<Limit>> {
        self.all("SELECT win, used_percent, resets_at FROM limits WHERE agent = ? ORDER BY win", [&agent.0], |r| Ok(Limit { window: r.get(0)?, used_percent: r.get(1)?, resets_at: r.get::<_, Option<i64>>(2)?.map(u) }))
    }

    /// All chats, the last changed first.
    pub fn chats(&self) -> Result<Vec<ChatLine>> { Ok(self.all(&format!("{CHAT} ORDER BY changed DESC, id DESC"), [], |r| self.saved_chat(r))?.into_iter().map(|c| c.line).collect()) }
    pub fn chat(&self, chat: ChatId) -> Result<Option<SavedChat>> { self.one(&format!("{CHAT} WHERE id = ?"), [chat.0.as_bytes()], |r| self.saved_chat(r)) }
    pub(crate) fn chat_ids(&self) -> Result<Vec<ChatId>> { self.all("SELECT id FROM chats", [], |r| Ok(ChatId(uuid(r, 0)?))) }
    fn saved_chat(&self, r: &Row) -> Result<SavedChat> {
        let id = ChatId(uuid(r, 0)?);
        let area: Option<[u8; 16]> = r.get(2)?;
        let l = line::read(&self.conn, id, &r.get::<_, String>(7)?)?;
        let paused: i64 = r.get(9)?;
        let line = ChatLine {
            id, project: ProjectId(uuid(r, 1)?), area: area.map(|a| AreaId(uuid::Uuid::from_bytes(a))), agent: AgentId(r.get(3)?), title: l.title, state: l.status.state(), need: l.need, asks: l.asks,
            running: l.status.running, model: l.model, effort: l.effort, permissions: l.permissions, folders: l.folders, tokens: l.tokens, costs_extra: r.get(6)?, unseen: r.get(8)?, paused: paused > 0, made: u(r.get(4)?), changed: u(r.get(5)?),
        };
        Ok(SavedChat { line, status: l.status, session: l.session, agent_version: l.agent_version, cut: paused > 1, to_stop: paused > 2, stop: r.get::<_, Option<[u8; 16]>>(10)?.map(|s| CommandId(uuid::Uuid::from_bytes(s))) })
    }

    pub fn run(&self, run: RunId) -> Result<Option<Run>> { self.one(&format!("{RUN} WHERE id = ?"), [run.0.as_bytes()], saved_run) }
    /// The runs without an end: after a restart of the engine their keepers may still be there.
    pub fn open_runs(&self) -> Result<Vec<Run>> { self.all(&format!("{RUN} WHERE ended = 0 ORDER BY started, id"), [], saved_run) }
    /// All runs of a chat, oldest first.
    pub fn runs(&self, chat: ChatId) -> Result<Vec<Run>> { self.all(&format!("{RUN} WHERE chat = ? ORDER BY started, id"), [chat.0.as_bytes()], saved_run) }

    pub fn message(&self, message: MessageId) -> Result<Option<SavedMessage>> { self.one(&message_sql("m.id = ?"), [message.0.as_bytes()], saved_message) }
    /// The messages in this state, of all chats, oldest first. One that can't be read is left out: it can't be sent, it must not hold up
    /// the others, and its chat shows an error in its place. Every other list, but that of the agents, gives an error instead: a run or an answer that is quietly missing
    /// would never be missed.
    pub fn messages(&self, state: MessageState) -> Result<Vec<SavedMessage>> { 
        let found = self.all(&message_sql("m.state = ?"), [word(&state)?], |r| match saved_message(r) {
            Err(Error::Unreadable(why)) => { tracing::error!("a message is left out, it can't be read: {why}"); Ok(None) }
            m => m.map(Some),
        })?;
        Ok(found.into_iter().flatten().collect())
    }

    pub fn ask(&self, chat: ChatId, ask: &AskId) -> Result<Option<SavedAsk>> {
        self.one("SELECT ask, state, answer FROM asks WHERE chat = ? AND id = ?", params![chat.0.as_bytes(), ask.0], |r| {
            let answer: Option<String> = r.get(2)?;
            Ok(SavedAsk { ask: serde_json::from_str(&r.get::<_, String>(0)?)?, state: from_word(r.get(1)?)?, answer: answer.map(|a| serde_json::from_str(&a)).transpose()? })
        })
    }
    /// Answers that are saved, but of which the agent hasn't shown yet that it has them.
    pub fn answers_given(&self) -> Result<Vec<(ChatId, AskId, Answer)>> {
        self.all("SELECT chat, id, answer FROM asks WHERE state = 'given'", [], |r| Ok((ChatId(uuid(r, 0)?), AskId(r.get(1)?), serde_json::from_str(&r.get::<_, String>(2)?)?)))
    }

    /// What was used, by one chat or by all, deleted ones included, and by which agent. The limits are those of the whole account.
    pub fn usage(&self, chat: Option<ChatId>) -> Result<(Tokens, Vec<AgentUsage>)> {
        if let Some(id) = chat {
            let line = self.chat(id)?.ok_or(Error::NotThere("chat"))?.line;
            let by = AgentUsage { limits: self.limits(&line.agent)?, agent: line.agent, tokens: line.tokens.clone() };
            return Ok((line.tokens, vec![by]));
        }
        const SUMS: &str = "sum(input), sum(output), sum(cache_read), sum(cache_write), sum(thinking) FROM tokens";
        fn sums(r: &Row, i: usize) -> rusqlite::Result<Tokens> {
            let at = |i: usize| Ok::<_, rusqlite::Error>(r.get::<_, Option<i64>>(i)?.map(u));
            Ok(Tokens { input: at(i)?, output: at(i + 1)?, cache_read: at(i + 2)?, cache_write: at(i + 3)?, thinking: at(i + 4)?, ..Default::default() })
        }
        let total = self.one(&format!("SELECT {SUMS}"), [], |r| Ok(sums(r, 0)?))?.unwrap_or_default();
        let mut by_agent = self.all(&format!("SELECT agent, {SUMS} GROUP BY agent ORDER BY agent"), [], |r| Ok(AgentUsage { agent: AgentId(r.get(0)?), tokens: sums(r, 1)?, limits: vec![] }))?;
        for a in self.all("SELECT DISTINCT agent FROM limits ORDER BY agent", [], |r| Ok(AgentId(r.get(0)?)))? {
            if !by_agent.iter().any(|b| b.agent == a) { by_agent.push(AgentUsage { agent: a, tokens: Tokens::default(), limits: vec![] }); }
        }
        for a in &mut by_agent { a.limits = self.limits(&a.agent)?; }
        Ok((total, by_agent))
    }

    pub fn image(&self, name: &str) -> Result<Option<ImageData>> {
        self.one("SELECT mime, data FROM images WHERE name = ?", [name], |r| {
            let bad = |e: &dyn std::fmt::Display| Error::Unreadable(format!("picture {name}: {e}"));
            let data = zstd::decode_all(&r.get::<_, Vec<u8>>(1)?[..]).map_err(|e| bad(&e))?;
            Ok(ImageData { mime: r.get(0)?, base64: String::from_utf8(data).map_err(|e| bad(&e))? })
        })
    }

    /// What this command was answered, if it was done before.
    pub fn command_answer(&self, command: CommandId) -> Result<Option<Result<Reply, Problem>>> { self.one("SELECT answer FROM commands WHERE id = ?", [command.0.as_bytes()], |r| Ok(serde_json::from_str(&r.get::<_, String>(0)?)?)) }

    pub fn setting<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> { self.one("SELECT value FROM settings WHERE key = ?", [key], |r| Ok(serde_json::from_str(&r.get::<_, String>(0)?)?)) }

    fn all<T>(&self, sql: &str, with: impl rusqlite::Params, make: impl Fn(&Row) -> Result<T>) -> Result<Vec<T>> {
        self.look(|c| {
            let mut find = c.prepare_cached(sql)?;
            let mut rows = find.query(with)?;
            let mut all = Vec::new();
            while let Some(r) = rows.next()? { all.push(make(r)?); }
            Ok(all)
        })
    }
    fn one<T>(&self, sql: &str, with: impl rusqlite::Params, make: impl Fn(&Row) -> Result<T>) -> Result<Option<T>> {
        self.look(|c| c.prepare_cached(sql)?.query_row(with, |r| Ok(make(r))).optional()?.transpose())
    }
}

fn project(r: &Row) -> Result<Project> { Ok(Project { id: ProjectId(uuid(r, 0)?), name: r.get(1)?, folder: r.get::<_, String>(2)?.into(), trusted: r.get(3)?, place: r.get(4)?, removed: r.get(5)? }) }

/// Behind the columns of the event: 9 to 11.
fn message_sql(which: &str) -> String { format!("SELECT {} JOIN messages m ON m.pos = e.pos WHERE {which} ORDER BY e.pos", events::EVENT.replacen(" FROM ", ", m.id, m.state, m.send_when FROM ", 1)) }
fn saved_message(r: &Row) -> Result<SavedMessage> {
    let (e, _) = events::event(r)?;
    let EventBody::MessageAdded { text, attachments, .. } = e.body else { return Err(Error::Unreadable(format!("the message in event {}", e.pos))) };
    Ok(SavedMessage { id: MessageId(uuid(r, 9)?), chat: e.chat, seq: e.seq, at: e.at, text, attachments, state: from_word(r.get(10)?)?, when: from_word(r.get(11)?)? })
}

fn saved_run(r: &Row) -> Result<Run> {
    Ok(Run { chat: ChatId(uuid(r, 0)?), spec: serde_json::from_str(&r.get::<_, String>(1)?)?, log: r.get::<_, String>(2)?.into(), pipe: r.get(3)?, started: u(r.get(4)?), read_pos: u(r.get(5)?), ended: r.get(6)? })
}
