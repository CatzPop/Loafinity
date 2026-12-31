//! Saving and reading events: the heart of it.

use crate::{Error, Result, Store, Writer, line, n, search, u, word};
use loaf_core::{Millis, event::*, ids::*, status::ChatState};
use rusqlite::{Connection, OptionalExtension, Row, params, types::ValueRef};
use serde_json::Value;
use uuid::Uuid;
use zstd::stream::raw::{Decoder, InBuffer, Operation, OutBuffer};

/// Longer than this as JSON, and an event is kept apart and compressed.
const BIG: usize = 8 << 10;
/// A page of events ends early after about this much, so it always fits in one message to a screen. Unless a single event is bigger.
const PAGE: usize = 16 << 20;

/// What one record of a keeper's log led to.
#[derive(Clone, Debug, PartialEq)]
pub struct FromRecord {
    /// [`loaf_core::keeper::Record::pos`].
    pub pos: u64,
    pub at: Millis,
    /// All of them, in order. May be none: then only the position is noted.
    pub events: Vec<EventBody>,
}

/// From where to read on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// [`Event::seq`]. 0 = from the start.
    Seq(u64),
    /// [`Event::pos`], for a screen that lost its connection.
    Pos(u64),
}

impl Store {
    /// The position of the last event there ever was.
    pub fn last_pos(&self) -> Result<u64> {
        self.look(|c| Ok(u(c.query_row("SELECT seq FROM sqlite_sequence WHERE name = 'events'", [], |r| r.get(0)).optional()?.unwrap_or(0))))
    }

    /// The next events of a chat, oldest first, at most `limit`. `true`: there are more.
    pub fn events_after(&self, chat: ChatId, from: After, limit: u32) -> Result<(Vec<Event>, bool)> { self.look(|c| after(c, chat, from, limit)) }

    /// The last events before `before_seq` (`None` = the end), oldest first, at most `limit`. `true`: there are older ones.
    pub fn history(&self, chat: ChatId, before_seq: Option<u64>, limit: u32) -> Result<(Vec<Event>, bool)> {
        self.look(|c| {
            let (mut events, more) = page(c, "e.seq < ? ORDER BY e.seq DESC", chat, before_seq.map_or(i64::MAX, n), limit)?;
            events.reverse();
            Ok((events, more))
        })
    }

    /// What this tool was given each time the chat's agents used it, and when, oldest first. Most events are passed over without being read, so
    /// it is quick in a long chat too.
    pub fn uses_of(&self, chat: ChatId, tool: &str) -> Result<Vec<(Millis, Value)>> {
        self.look(|c| {
            let mut find = c.prepare_cached(&format!("SELECT {EVENT} WHERE e.chat = ? AND (e.body IS NULL OR instr(e.body, ?) > 0) ORDER BY e.seq"))?;
            let mut rows = find.query(params![chat.0.as_bytes(), format!("\"name\":{}", serde_json::to_string(tool)?)])?;
            let (mut uses, mut open) = (vec![], Decoder::new()?);
            while let Some(r) = rows.next()? {
                if let ValueRef::Blob(big) = r.get_ref(8)? && !starts_a_tool(&mut open, big) { continue; }
                if let EventBody::ToolStarted { name, input, .. } = event(r)?.0.body && name == tool { uses.push((u(r.get(3)?), input)); }
            }
            Ok(uses)
        })
    }
}

impl Writer<'_> {
    /// Saves events that no line of an agent caused: what the user or the engine did.
    pub fn add_events(&self, chat: ChatId, at: Millis, events: Vec<EventBody>) -> Result<Vec<Event>> {
        self.whole(|| self.put(chat, events.into_iter().map(|e| (at, None, e)).collect()))
    }

    /// Saves what these records of a run's log led to, and "read up to here", in one step. Records that were saved before are skipped, so after a
    /// restart the whole log can be played again. Gives back what is new, for the screens. A record without events may be left out.
    pub fn add_records(&self, run: RunId, records: Vec<FromRecord>) -> Result<Vec<Event>> {
        let (chat, before): (Uuid, i64) = self.conn().prepare_cached("SELECT chat, read_pos FROM runs WHERE id = ?")?
            .query_row([run.0.as_bytes()], |r| Ok((uuid(r, 0)?, r.get(1)?))).optional()?.ok_or(Error::NotThere("run"))?;
        let mut upto = u(before);
        let mut new = Vec::new();
        for r in records {
            if r.pos <= upto { continue; }
            upto = r.pos;
            new.extend(r.events.into_iter().enumerate().map(|(part, e)| (r.at, Some(Origin { run, pos: r.pos, part: part as u32 }), e)));
        }
        if n(upto) == before { return Ok(vec![]); }
        self.whole(|| {
            self.run("UPDATE runs SET read_pos = ? WHERE id = ?", params![n(upto), run.0.as_bytes()])?;
            self.put(ChatId(chat), new)
        })
    }

    fn put(&self, chat: ChatId, new: Vec<(Millis, Option<Origin>, EventBody)>) -> Result<Vec<Event>> {
        let c = self.conn();
        let (mut seq, line, agent, project): (i64, String, String, Uuid) = c.prepare_cached("SELECT last_seq, line, agent, project FROM chats WHERE id = ?")?
            .query_row([chat.0.as_bytes()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, uuid(r, 3)?))).optional()?.ok_or(Error::NotThere("chat"))?;
        if new.is_empty() { return Ok(vec![]); }
        let mut line = line::read(c, chat, &line)?;
        let id = chat.0.as_bytes();
        let mut saved = Vec::with_capacity(new.len());
        let (mut changed, mut ended, mut seen, mut by_user, mut goes_on, mut over, mut before) = (0, 0, 0, false, false, false, line.status.state());
        for (at, origin, mut body) in new {
            seq += 1;
            // JSON has no word for infinity: it could be written, but never read again.
            if let EventBody::LimitsSeen { limits } = &mut body { limits.retain(|l| l.used_percent.is_finite()); }
            let json = serde_json::to_string(&body)?;
            let big = json.len() > BIG;
            self.run("INSERT INTO events (chat, seq, at, run, record, part, body) VALUES (?, ?, ?, ?, ?, ?, ?)",
                params![id, seq, n(at), origin.map(|o| *o.run.0.as_bytes()), origin.map(|o| n(o.pos)), origin.map(|o| o.part), (!big).then_some(&json)])?;
            let pos = c.last_insert_rowid();
            if big { self.run("INSERT INTO big VALUES (?, ?)", params![pos, zstd::encode_all(json.as_bytes(), 3)?])?; }
            if let Some(text) = search::said(&body) {
                self.run("INSERT INTO words (rowid, chat, said) VALUES (?, ?, ?)", params![pos, search::chat_word(chat), text])?;
            }
            self.note(chat, &agent, project, pos, at, &body)?;
            let in_turn = line.status.in_turn();
            line.apply(&body);
            // An agent that is ended on purpose, maybe only because it was idle, is nothing new in its chat: it keeps its place in the list.
            if !matches!(body, EventBody::RunEnded { end: RunEnd::Asked, .. }) { changed = changed.max(at); }
            match &body {
                EventBody::TurnEnded { end, .. } if *end != TurnEnd::Stopped => ended = seq,
                // One that was only idle, as all are after the PC was started again, leaves nothing new to read. A message that didn't get there is.
                EventBody::RunEnded { end, .. } if matches!(end, RunEnd::CouldNotStart { .. }) || *end != RunEnd::Asked && (line.status.state() != before || line.status.holds()) => ended = seq,
                EventBody::MessageAdded { .. } => (by_user, goes_on) = (true, true),
                // Only the user closes a chat, and that may cut off a turn.
                EventBody::Closed => (by_user, seen) = (true, seq),
                EventBody::RunStarted { .. } | EventBody::Reopened => goes_on = true,
                _ => {}
            }
            // A question that goes with its agent belongs to that end, and its tool.
            if !matches!(body, EventBody::AskGone { .. } | EventBody::ToolEnded { .. }) { before = line.status.state(); }
            // The turn that was to be stopped. Right here, because the next one may begin with the next event. Not when a message was only taken up: its turn
            // is about to begin. And between two turns an end can be told again, while a message is on its way.
            let ends = matches!(&body, EventBody::TurnEnded { .. } | EventBody::RunEnded { .. }) || matches!(&body, EventBody::MessageMoved { state, .. } if !matches!(state, MessageState::Sent | MessageState::TakenUp));
            over |= ends && !line.status.works() || in_turn && !line.status.in_turn();
            saved.push(Event { pos: u(pos), chat, seq: u(seq), at, origin, body });
        }
        self.run("UPDATE chats SET last_seq = ?1, line = ?2, changed = max(changed, ?3), end_seq = max(end_seq, ?4), seen_seq = max(seen_seq, ?5), paused = CASE WHEN ?6 THEN 0 WHEN ?7 THEN min(paused, 2) ELSE paused END, stop = CASE WHEN ?7 OR ?6 AND paused > 2 THEN NULL ELSE stop END WHERE id = ?8",
            params![seq, serde_json::to_string(&line)?, n(changed), ended, seen, by_user, over, id])?;
        // Together with that, so that nothing the user should know of is ever hidden with its project.
        if goes_on && line.status.state() != ChatState::Closed || line.status.state().is_open() { self.run("UPDATE projects SET removed = 0 WHERE id = ? AND removed", [project.as_bytes()])?; }
        Ok(saved)
    }

    /// Keeps the tables beside the events up to date. Nothing in here may fail because of what an agent said: its line could then never be
    /// saved, and the chat would be stuck.
    fn note(&self, chat: ChatId, agent: &str, project: Uuid, pos: i64, at: Millis, body: &EventBody) -> Result<()> {
        use EventBody as E;
        let id = chat.0.as_bytes();
        match body {
            E::MessageAdded { message, attachments, .. } => {
                self.run("INSERT INTO messages VALUES (?, ?, ?, ?, 'soon') ON CONFLICT DO NOTHING", params![message.0.as_bytes(), id, pos, word(&MessageState::Waiting)?])?;
                for a in attachments {
                    let Attachment::Image { name, .. } = a else { continue };
                    self.run("INSERT OR IGNORE INTO image_uses SELECT name, ? FROM images WHERE name = ?", params![id, name])?;
                }
            }
            E::MessageMoved { message, state } => { self.run("UPDATE messages SET state = ? WHERE id = ? AND chat = ?", params![word(state)?, message.0.as_bytes(), id])?; }
            E::Asked { ask } => {
                self.run("INSERT INTO asks (chat, id, state, ask) VALUES (?, ?, 'open', ?) ON CONFLICT DO UPDATE SET state = 'open', ask = excluded.ask, answer = NULL",
                    params![id, ask.id.0, serde_json::to_string(ask)?])?;
            }
            E::AskAnswered { ask, answer } => { self.run("UPDATE asks SET state = 'answered', answer = ? WHERE chat = ? AND id = ?", params![serde_json::to_string(answer)?, id, ask.0])?; }
            E::AskGone { ask } => { self.run("UPDATE asks SET state = 'gone' WHERE chat = ? AND id = ? AND state != 'answered'", params![id, ask.0])?; }
            E::RunEnded { run, .. } => {
                self.run("UPDATE runs SET ended = 1 WHERE id = ? AND chat = ?", params![run.0.as_bytes(), id])?;
                self.run("UPDATE asks SET state = 'gone' WHERE chat = ? AND state IN ('open', 'given')", [id])?;
            }
            E::TokensUsed { tokens: t } => {
                // Far above anything real, and still safe to add up.
                let cap = |v: Option<u64>| v.map(|v| n(v.min(1 << 40)));
                self.run("INSERT INTO tokens VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                    params![pos, id, project.as_bytes(), agent, n(at), t.model, cap(t.input), cap(t.output), cap(t.cache_read), cap(t.cache_write), cap(t.thinking)])?;
            }
            E::LimitsSeen { limits } => for l in limits {
                // Two chats of one account: what was seen last counts, also when it is saved first.
                self.run("INSERT INTO limits VALUES (?, ?, ?, ?, ?) ON CONFLICT DO UPDATE SET used_percent = excluded.used_percent, resets_at = excluded.resets_at, seen_at = excluded.seen_at WHERE excluded.seen_at >= seen_at",
                    params![agent, l.window, l.used_percent, l.resets_at.map(n), n(at)])?;
            },
            _ => {}
        }
        Ok(())
    }
}

pub(crate) fn uuid(r: &Row, i: usize) -> rusqlite::Result<Uuid> { Ok(Uuid::from_bytes(r.get(i)?)) }

pub(crate) fn after(c: &Connection, chat: ChatId, from: After, limit: u32) -> Result<(Vec<Event>, bool)> {
    match from {
        After::Seq(seq) => page(c, "e.seq > ? ORDER BY e.seq", chat, n(seq), limit),
        After::Pos(pos) => page(c, "e.pos > ? ORDER BY e.seq", chat, n(pos), limit),
    }
}

fn page(c: &Connection, which: &str, chat: ChatId, from: i64, limit: u32) -> Result<(Vec<Event>, bool)> {
    let mut find = c.prepare_cached(&format!("SELECT {EVENT} WHERE e.chat = ? AND {which}"))?;
    let mut rows = find.query(params![chat.0.as_bytes(), from])?;
    let (mut events, mut size) = (Vec::new(), 0);
    while let Some(r) = rows.next()? {
        if events.len() >= limit as usize { return Ok((events, true)); }
        let (event, bytes) = event(r)?;
        size += bytes;
        if size > PAGE && !events.is_empty() { return Ok((events, true)); }
        events.push(event);
    }
    Ok((events, false))
}

/// The columns and tables [`event`] reads.
pub(crate) const EVENT: &str = "e.pos, e.chat, e.seq, e.at, e.run, e.record, e.part, e.body, b.data FROM events e LEFT JOIN big b ON b.pos = e.pos";

/// The event, and how long it is as JSON. When what happened can't be read, the event says so in its place: one bad spot must not close a
/// whole chat, or the search in all others. What is in the file stays as it is.
pub(crate) fn event(r: &Row) -> Result<(Event, usize)> {
    let pos: i64 = r.get(0)?;
    let run: Option<[u8; 16]> = r.get(4)?;
    let origin = match run { Some(run) => Some(Origin { run: RunId(Uuid::from_bytes(run)), pos: u(r.get(5)?), part: r.get(6)? }), None => None };
    let (body, len) = match body(r) {
        Err(Error::Unreadable(why)) => {
            tracing::error!(pos, "an event can't be read: {why}");
            (EventBody::Notice { level: NoticeLevel::Error, text: UNREADABLE.into() }, UNREADABLE.len())
        }
        body => body?,
    };
    Ok((Event { pos: u(pos), chat: ChatId(uuid(r, 1)?), seq: u(r.get(2)?), at: u(r.get(3)?), origin, body }, len))
}

/// Whether this compressed event may be a [`EventBody::ToolStarted`], from its first letters alone. `true` when they can't be read. `open`: one for
/// all, because a new one for each takes longer than the rest.
fn starts_a_tool(open: &mut Decoder, big: &[u8]) -> bool {
    const BEGINS: &[u8] = br#"{"kind":"tool_started""#;
    let mut first = [0; BEGINS.len()];
    let (mut from, mut to) = (InBuffer::around(big), OutBuffer::around(&mut first[..]));
    if open.reinit().is_err() { return true; }
    while to.pos() < BEGINS.len() {
        let before = (from.pos(), to.pos());
        if open.run(&mut from, &mut to).is_err() || (from.pos(), to.pos()) == before { return true; }
    }
    first == BEGINS
}

const UNREADABLE: &str = "This part of the history can't be read.";

fn body(r: &Row) -> Result<(EventBody, usize)> {
    let json: String = match r.get(7)? {
        Some(json) => json,
        None => {
            let data: Option<Vec<u8>> = r.get(8)?;
            let data = zstd::decode_all(&data.ok_or_else(|| Error::Unreadable("it is missing".into()))?[..]).map_err(|e| Error::Unreadable(e.to_string()))?;
            String::from_utf8(data).map_err(|e| Error::Unreadable(e.to_string()))?
        }
    };
    Ok((serde_json::from_str(&json)?, json.len()))
}
