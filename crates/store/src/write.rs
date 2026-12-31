//! Changing things. Every change is made through a [`Writer`], inside [`Store::write`].

use crate::{Error, Result, Store, events::uuid, line::Line, n, read::AskState, word};
use loaf_core::{Millis, command::*, event::*, ids::*, plugin::{Abilities, ImageData, RunSpec}};
use rusqlite::{Connection, OptionalExtension, Params, params};
use serde::Serialize;
use std::{cell::Cell, ops::Deref, path::Path};
use uuid::Uuid;

/// Can also read: it sees what it has changed itself.
pub struct Writer<'a> { store: &'a Store, failed: Cell<Option<Error>>, was: Cell<bool> }

impl Deref for Writer<'_> {
    type Target = Store;
    fn deref(&self) -> &Store { self.store }
}

/// A chat without events yet. Its model, title and so on come as events, right after it in the same [`Store::write`].
#[derive(Clone, Debug, PartialEq)]
pub struct NewChat { pub id: ChatId, pub project: ProjectId, pub agent: AgentId, pub at: Millis }

impl<'a> Writer<'a> {
    pub(crate) fn new(store: &'a Store) -> Self { Self { store, failed: Cell::new(None), was: Cell::new(false) } }
    pub(crate) fn failed(&self) -> Option<Error> { self.failed.take() }
    pub(crate) fn conn(&self) -> &Connection { &self.store.conn }

    /// Every change goes through here. After one that failed, none is made any more: SQLite may have undone everything before it, and what
    /// came next would be saved on its own.
    pub(crate) fn run(&self, sql: &str, with: impl Params) -> Result<usize> {
        if self.was.get() || self.conn().is_autocommit() { return Err(Error::Refused("an earlier part of this change failed".into())); }
        self.whole(|| Ok(self.conn().prepare_cached(sql)?.execute(with)?))
    }

    /// For what is only right as a whole: when it fails, the entire [`Store::write`] fails, also if its caller goes on as if nothing happened.
    pub(crate) fn whole<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        f().inspect_err(|e| if !self.was.replace(true) {
            // The caller gets the error itself; this one is for when the caller doesn't pass it on.
            self.failed.set(Some(match e { Error::Damaged(why) => Error::Damaged(why.clone()), Error::DiskFull => Error::DiskFull, e => Error::Refused(e.to_string()) }));
        })
    }

    fn change(&self, what: &'static str, sql: &str, with: impl Params) -> Result<()> { if self.run(sql, with)? == 0 { Err(Error::NotThere(what)) } else { Ok(()) } }

    // Projects and areas

    /// The project of this folder; made when there is none, named after the folder. One that was taken out of the list is in it again.
    pub fn project_for(&self, folder: &Path) -> Result<Project> {
        if let Some(p) = self.project_of(folder)? {
            if p.removed { self.set_removed(p.id, false)?; }
            return Ok(Project { removed: false, ..p });
        }
        let text = folder.to_str().ok_or_else(|| Error::Refused(format!("the name of the folder {} can't be saved", folder.display())))?;
        let name = folder.file_name().map_or_else(|| text.to_string(), |n| n.to_string_lossy().into_owned());
        let place = self.projects()?.last().map_or(0, |p| p.place + 1);
        let p = Project { id: ProjectId::new(), name, folder: folder.into(), trusted: false, place, removed: false };
        self.run("INSERT INTO projects (id, name, folder, folder_key, place) VALUES (?, ?, ?, ?, ?)", params![p.id.0.as_bytes(), p.name, text, folder_key(text), place])?;
        Ok(p)
    }
    pub fn trust(&self, project: ProjectId, trusted: bool) -> Result<()> { self.change("project", "UPDATE projects SET trusted = ? WHERE id = ?", params![trusted, project.0.as_bytes()]) }
    pub fn rename_project(&self, project: ProjectId, name: &str) -> Result<()> { self.change("project", "UPDATE projects SET name = ? WHERE id = ?", params![name, project.0.as_bytes()]) }
    /// Out of the list, or back in it. Nothing of it is deleted.
    pub fn set_removed(&self, project: ProjectId, removed: bool) -> Result<()> { self.change("project", "UPDATE projects SET removed = ? WHERE id = ?", params![removed, project.0.as_bytes()]) }
    /// These first, the others behind them as they were. Gives those that have another place now.
    pub fn order_projects(&self, first: &[ProjectId]) -> Result<Vec<Project>> {
        let mut all = self.projects()?;
        if first.iter().any(|f| !all.iter().any(|p| p.id == *f)) { return Err(Error::NotThere("project")); }
        all.sort_by_key(|p| first.iter().position(|f| *f == p.id).unwrap_or(usize::MAX));
        let mut moved = vec![];
        for (place, p) in (0..).zip(all).filter(|(place, p)| *place != p.place) {
            self.change("project", "UPDATE projects SET place = ? WHERE id = ?", params![place, p.id.0.as_bytes()])?;
            moved.push(Project { place, ..p });
        }
        Ok(moved)
    }

    pub fn add_area(&self, project: ProjectId, name: &str, parent: Option<AreaId>) -> Result<Area> {
        if !self.conn().prepare_cached("SELECT 1 FROM projects WHERE id = ?")?.exists([project.0.as_bytes()])? { return Err(Error::NotThere("project")); }
        if let Some(parent) = parent { self.same_project(parent, project)?; }
        let area = Area { id: AreaId::new(), project, parent, name: name.into() };
        self.run("INSERT INTO areas VALUES (?, ?, ?, ?)", params![area.id.0.as_bytes(), project.0.as_bytes(), parent.map(|p| *p.0.as_bytes()), name])?;
        Ok(area)
    }
    pub fn rename_area(&self, area: AreaId, name: &str) -> Result<()> { self.change("area", "UPDATE areas SET name = ? WHERE id = ?", params![name, area.0.as_bytes()]) }
    /// Its chats and the areas in it move up one level.
    pub fn remove_area(&self, area: AreaId) -> Result<()> {
        let id = area.0.as_bytes();
        let up: Option<[u8; 16]> = self.conn().query_row("SELECT parent FROM areas WHERE id = ?", [id], |r| r.get(0)).optional()?.ok_or(Error::NotThere("area"))?;
        self.run("UPDATE areas SET parent = ? WHERE parent = ?", params![up, id])?;
        self.run("UPDATE chats SET area = ? WHERE area = ?", params![up, id])?;
        self.change("area", "DELETE FROM areas WHERE id = ?", [id])
    }
    /// Puts a chat in an area of its project, or in none.
    pub fn file_chat(&self, chat: ChatId, area: Option<AreaId>) -> Result<()> {
        let project = self.conn().query_row("SELECT project FROM chats WHERE id = ?", [chat.0.as_bytes()], |r| uuid(r, 0)).optional()?.ok_or(Error::NotThere("chat"))?;
        if let Some(area) = area { self.same_project(area, ProjectId(project))?; }
        self.change("chat", "UPDATE chats SET area = ? WHERE id = ?", params![area.map(|a| *a.0.as_bytes()), chat.0.as_bytes()])
    }
    fn same_project(&self, area: AreaId, project: ProjectId) -> Result<()> {
        let of: Uuid = self.conn().query_row("SELECT project FROM areas WHERE id = ?", [area.0.as_bytes()], |r| uuid(r, 0)).optional()?.ok_or(Error::NotThere("area"))?;
        if of == project.0 { Ok(()) } else { Err(Error::Refused("this area belongs to another project".into())) }
    }

    // Agents

    /// Adds an agent, or changes how it is started.
    /// Another start command is another program, and nobody has tried that.
    pub fn save_agent(&self, setup: &AgentSetup) -> Result<()> {
        let same = matches!(self.agent(&setup.id), Ok(Some(a)) if AgentSetup { name: setup.name.clone(), ..a.setup.clone() } == *setup);
        self.run("INSERT INTO agents (id, setup, abilities) VALUES (?1, ?2, ?3) ON CONFLICT DO UPDATE SET setup = excluded.setup, tested = tested AND ?4",
            params![setup.id.0, serde_json::to_string(setup)?, serde_json::to_string(&Abilities::default())?, same])?;
        Ok(())
    }
    pub fn set_abilities(&self, agent: &AgentId, abilities: &Abilities) -> Result<()> { self.change("agent", "UPDATE agents SET abilities = ? WHERE id = ?", params![serde_json::to_string(abilities)?, agent.0]) }
    /// Someone has tried it with real chats.
    pub fn set_tested(&self, agent: &AgentId, tested: bool) -> Result<()> { self.change("agent", "UPDATE agents SET tested = ? WHERE id = ?", params![tested, agent.0]) }
    /// Its chats and what they used stay.
    pub fn remove_agent(&self, agent: &AgentId) -> Result<()> {
        self.run("DELETE FROM limits WHERE agent = ?", [&agent.0])?;
        self.change("agent", "DELETE FROM agents WHERE id = ?", [&agent.0])
    }

    // Chats

    pub fn add_chat(&self, chat: &NewChat) -> Result<()> {
        self.run("INSERT INTO chats (id, project, agent, made, changed, line) VALUES (?, ?, ?, ?, ?, ?)",
            params![chat.id.0.as_bytes(), chat.project.0.as_bytes(), chat.agent.0, n(chat.at), n(chat.at), serde_json::to_string(&Line::default())?])?;
        Ok(())
    }
    pub fn set_costs_extra(&self, chat: ChatId, extra: bool) -> Result<()> { self.change("chat", "UPDATE chats SET costs_extra = ? WHERE id = ?", params![extra, chat.0.as_bytes()]) }
    /// The user has seen it up to this event, or all of it. What isn't there yet can't have been seen.
    pub fn looked(&self, chat: ChatId, seq: Option<u64>) -> Result<()> { self.change("chat", "UPDATE chats SET seen_seq = max(seen_seq, min(last_seq, ?)) WHERE id = ?", params![seq.map_or(i64::MAX, n), chat.0.as_bytes()]) }
    /// `cut`: its turn is to be stopped for it, see [`crate::SavedChat::to_stop`]: until that turn has ended. A message of the user, or closing it, takes this away by itself.
    pub fn pause(&self, chat: ChatId, cut: bool) -> Result<()> {
        self.change("chat", "UPDATE chats SET paused = CASE WHEN NOT ?1 THEN max(paused, 1) WHEN paused IN (2, 4) THEN 4 ELSE 3 END, stop = CASE WHEN ?1 THEN coalesce(stop, ?2) ELSE stop END WHERE id = ?3", params![cut, CommandId::new().0.as_bytes(), chat.0.as_bytes()])
    }
    /// The user stops its turn, with this command. That is the last word: nothing in this chat counts as stopped for a pause any more. Messages are still held.
    pub fn stop(&self, chat: ChatId, stop: CommandId) -> Result<()> { self.change("chat", "UPDATE chats SET stop = ?, paused = min(paused, 1) WHERE id = ?", params![stop.0.as_bytes(), chat.0.as_bytes()]) }
    /// This stop came when there was nothing to stop, as far as can be told. So the next pause gives another one. The turn still counts as stopped for this
    /// pause: a word too much is better than work that is never gone on with.
    pub fn stopped_nothing(&self, chat: ChatId, stop: CommandId) -> Result<()> {
        self.run("UPDATE chats SET stop = NULL, paused = min(paused, 2) WHERE id = ? AND stop = ?", params![chat.0.as_bytes(), stop.0.as_bytes()]).map(|_| ())
    }
    /// The turn that this stop was meant for goes on after all. Messages are still held. Nothing changes when that turn is over, or another stop is meant for it.
    pub fn keep_turn(&self, chat: ChatId, stop: CommandId) -> Result<()> {
        self.run("UPDATE chats SET stop = NULL, paused = CASE paused WHEN 4 THEN 2 WHEN 3 THEN 1 ELSE paused END WHERE id = ? AND stop = ?", params![chat.0.as_bytes(), stop.0.as_bytes()]).map(|_| ())
    }
    /// A stop of the user's stays.
    pub fn unpause(&self, chat: ChatId) -> Result<()> { self.change("chat", "UPDATE chats SET stop = CASE WHEN paused > 2 THEN NULL ELSE stop END, paused = 0 WHERE id = ?", [chat.0.as_bytes()]) }
    /// Its whole history goes, and pictures no other chat uses. How many tokens it used stays in the total.
    pub fn delete_chat(&self, chat: ChatId) -> Result<()> {
        let id = chat.0.as_bytes();
        if self.chat(chat)?.is_none() { return Err(Error::NotThere("chat")); }
        self.run("DELETE FROM words WHERE rowid IN (SELECT pos FROM events WHERE chat = ?)", [id])?;
        self.run("DELETE FROM images WHERE name IN (SELECT image FROM image_uses WHERE chat = ?1) AND NOT EXISTS (SELECT 1 FROM image_uses WHERE image = name AND chat != ?1)", [id])?;
        self.change("chat", "DELETE FROM chats WHERE id = ?", [id])
    }

    /// Notes a start of an agent's program, before its keeper is started. Nothing of its log is read yet.
    pub fn add_run(&self, chat: ChatId, spec: &RunSpec, log: &Path, pipe: &str, at: Millis) -> Result<()> {
        let log = log.to_str().ok_or_else(|| Error::Refused(format!("the name of the file {} can't be saved", log.display())))?;
        self.run("INSERT INTO runs (id, chat, spec, log, pipe, started) VALUES (?, ?, ?, ?, ?, ?)", params![spec.run.0.as_bytes(), chat.0.as_bytes(), serde_json::to_string(spec)?, log, pipe, n(at)])?;
        Ok(())
    }

    /// When a message that still waits should go. A new one goes [`When::Soon`].
    pub fn set_when(&self, message: MessageId, when: When) -> Result<()> { self.change("message", "UPDATE messages SET send_when = ? WHERE id = ?", params![word(&when)?, message.0.as_bytes()]) }

    /// Notes the user's answer before it is sent to the agent. Only the first one counts: it is kept if this gives back [`AskState::Open`], and
    /// anything else tells why it was not. The question is over when the agent has it ([`EventBody::AskAnswered`]); until then it is
    /// in [`Store::answers_given`], so an engine that died in between can send it again.
    pub fn give_answer(&self, chat: ChatId, ask: &AskId, answer: &Answer) -> Result<AskState> {
        let was = self.ask(chat, ask)?.ok_or(Error::NotThere("question"))?.state;
        if was == AskState::Open { self.run("UPDATE asks SET state = 'given', answer = ? WHERE chat = ? AND id = ?", params![serde_json::to_string(answer)?, chat.0.as_bytes(), ask.0])?; }
        Ok(was)
    }

    // Pictures, commands, settings

    /// Keeps a picture and gives it a name. It belongs to every chat that then has a message with it.
    pub fn add_image(&self, image: &ImageData, at: Millis) -> Result<String> {
        let kind = image.mime.strip_prefix("image/").filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric())).unwrap_or("img");
        let name = format!("{}.{kind}", Uuid::now_v7().simple());
        // Base64 has a third of air in it, and compressing takes that out again.
        self.run("INSERT INTO images VALUES (?, ?, ?, ?)", params![name, image.mime, n(at), zstd::encode_all(image.base64.as_bytes(), 1)?])?;
        Ok(name)
    }

    /// Keeps the answer to a command, together with what the command did. See [`Store::command_answer`].
    pub fn command_done(&self, command: CommandId, at: Millis, answer: &Result<Reply, Problem>) -> Result<()> {
        self.run("INSERT INTO commands VALUES (?, ?, ?)", params![command.0.as_bytes(), n(at), serde_json::to_string(answer)?])?;
        Ok(())
    }

    /// Forgets the answers to commands, and pictures that never came into a message, from before this time. A picture that a setting names stays:
    /// a screen keeps what isn't sent yet in its settings.
    pub fn tidy(&self, before: Millis) -> Result<()> {
        self.run("DELETE FROM commands WHERE at < ?", [n(before)])?;
        self.run("DELETE FROM images WHERE at < ? AND NOT EXISTS (SELECT 1 FROM image_uses WHERE image = name) AND NOT EXISTS (SELECT 1 FROM settings WHERE instr(value, images.name))", [n(before)])?;
        Ok(())
    }

    pub fn set_setting(&self, key: &str, value: &impl Serialize) -> Result<()> {
        self.run("INSERT INTO settings VALUES (?, ?) ON CONFLICT DO UPDATE SET value = excluded.value", params![key, serde_json::to_string(value)?])?;
        Ok(())
    }
}

/// Two spellings of one folder give the same key. Windows doesn't tell capitals apart, nor `/` from `\`.
#[cfg(windows)]
pub(crate) fn folder_key(folder: &str) -> String { folder.replace('/', "\\").trim_end_matches('\\').to_lowercase() }

/// `Work` and `work` are two folders, and `\` is a letter like any other.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn folder_key(folder: &str) -> String { plain(folder) }

/// Whether capitals count, and which of two ways to write an `é`, is up to the disk. So the name is taken as the disk has it: a project is trusted,
/// and a guess could give that trust to another folder. A folder that isn't there now goes by the name as given, so at worst it is asked about again.
#[cfg(target_os = "macos")]
pub(crate) fn folder_key(folder: &str) -> String {
    std::fs::canonicalize(folder).ok().and_then(|f| f.into_os_string().into_string().ok()).unwrap_or_else(|| plain(folder))
}

/// Without a `/` at the end, a `//` or a `/./`.
#[cfg(unix)]
fn plain(folder: &str) -> String { Path::new(folder).components().collect::<std::path::PathBuf>().to_string_lossy().into_owned() }
