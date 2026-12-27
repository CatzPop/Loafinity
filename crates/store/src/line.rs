//! What a chat looks like in a list. It follows from the chat's events alone, so it can always be made again from them.

use crate::{Result, Store, events::{self, After}, n};
use loaf_core::{event::*, ids::*, status::{ChatState, Status}};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Raise it when [`Line::apply`] or [`Status`] works differently from before: every line is made again at the next start.
const RULES: i64 = 2;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Line {
    pub status: Status,
    pub title: String,
    pub title_by: Option<TitleBy>,
    pub need: Option<Need>,
    pub asks: Vec<Ask>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub permissions: Permissions,
    pub folders: Vec<PathBuf>,
    pub tokens: Tokens,
    pub session: Option<SessionId>,
    pub agent_version: Option<String>,
}

impl Line {
    pub fn apply(&mut self, e: &EventBody) {
        use EventBody as E;
        self.status.apply(e);
        match e {
            E::SessionKnown { session, agent_version } => {
                self.session = Some(session.clone());
                if agent_version.is_some() { self.agent_version.clone_from(agent_version); }
            }
            E::TurnStarted => self.need = None,
            E::TurnEnded { need, .. } => self.need.clone_from(need),
            // Cut off: nobody waits for that answer any more.
            E::RunEnded { .. } if self.status.state() == ChatState::Stopped => self.need = None,
            E::Asked { ask } => { self.asks.retain(|a| a.id != ask.id); self.asks.push(ask.clone()); }
            E::SettingChanged { setting } => match setting {
                Setting::Model(m) => self.model = Some(m.clone()),
                Setting::Effort(e) => self.effort = Some(e.clone()),
                Setting::Permissions(p) => self.permissions = *p,
                Setting::Folders(f) => self.folders.clone_from(f),
            },
            E::TitleChanged { title, by } if self.title_by.is_none_or(|old| rank(*by) >= rank(old)) => (self.title, self.title_by) = (title.clone(), Some(*by)),
            E::TokensUsed { tokens } => add(&mut self.tokens, tokens),
            _ => {}
        }
        if !self.asks.is_empty() { self.asks.retain(|a| self.status.open_asks().any(|open| *open == a.id)); }
    }
}

fn rank(by: TitleBy) -> u8 { match by { TitleBy::FirstMessage => 0, TitleBy::Agent => 1, TitleBy::User => 2 } }

/// Counts add up, and "didn't say" plus "didn't say" stays that. How full the memory is and the model are those of the last turn.
fn add(sum: &mut Tokens, t: &Tokens) {
    for (sum, t) in [(&mut sum.input, t.input), (&mut sum.output, t.output), (&mut sum.cache_read, t.cache_read), (&mut sum.cache_write, t.cache_write), (&mut sum.thinking, t.thinking)] {
        if let Some(t) = t { *sum = Some(sum.unwrap_or(0).saturating_add(t)); }
    }
    if t.model.is_some() { sum.model.clone_from(&t.model); }
    if t.context.is_some() { sum.context = t.context; }
    if t.context_size.is_some() { sum.context_size = t.context_size; }
}

/// The saved line, or one made from the events when the saved one has a form this app doesn't know.
pub(crate) fn read(c: &Connection, chat: ChatId, saved: &str) -> Result<Line> {
    if let Ok(line) = serde_json::from_str(saved) { return Ok(line); }
    make(c, chat)
}

pub(crate) fn make(c: &Connection, chat: ChatId) -> Result<Line> {
    let (mut line, mut seq) = (Line::default(), 0);
    loop {
        let (some, more) = events::after(c, chat, After::Seq(seq), 1000)?;
        for e in &some { line.apply(&e.body); seq = e.seq; }
        if !more { return Ok(line); }
    }
}

pub(crate) fn renew(store: &mut Store) -> Result<()> {
    let by: Option<i64> = store.look(|c| Ok(c.query_row("SELECT value FROM about WHERE key = 'line_rules'", [], |r| r.get(0)).optional()?))?;
    if by == Some(RULES) { return Ok(()); }
    let chats = store.chat_ids()?;
    store.write(|w| {
        for chat in &chats { w.run("UPDATE chats SET line = ? WHERE id = ?", (serde_json::to_string(&make(w.conn(), *chat)?)?, chat.0.as_bytes()))?; }
        w.run("INSERT INTO about VALUES ('line_rules', ?) ON CONFLICT DO UPDATE SET value = excluded.value", [RULES])?;
        tracing::info!(chats = n(chats.len() as u64), "made the lines of the chats anew");
        Ok(())
    })
}
