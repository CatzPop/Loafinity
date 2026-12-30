//! Pausing all chats, and going on.
//!
//! An agent can't be frozen in the middle of a turn: its connection to its company would run out. So a pause stops the turn, as Catz Code does.
//! Other than there, messages that wait are kept, and what was paused is remembered, also over a restart, so all of it can go on at once.

use crate::{heart::Heart};
use loaf_core::{command::*, event::MessageState, ids::*, plugin::ToAgent, status::ChatState};

/// To a chat whose turn was stopped by the pause.
const GO_ON: &str = "All chats were paused, and may go on now. Go on with what you were doing, if it wasn't finished.";

impl Heart {
    /// A chat with an open question is left alone: a stop would take the question away, and it waits for the user as it is.
    pub(crate) fn pause_all(&mut self, id: CommandId) -> Result<Reply, Problem> {
        let waiting: Vec<ChatId> = self.store.messages(MessageState::Waiting)?.into_iter().map(|m| m.chat).collect();
        let (mut stop, mut left) = (vec![], vec![]);
        for l in self.store.chats()?.into_iter().filter(|l| !l.paused && l.asks.is_empty()) {
            let works = l.state == ChatState::Working || l.running && waiting.contains(&l.id);
            if works && self.run_of(l.id).is_some() { stop.push(l.id); } else if works || l.running && l.state == ChatState::Waiting { left.push(l.id); }
        }
        let reply = Reply::Did { chats: stop.clone(), left };
        // First saved: an engine that dies now stops them when it is back.
        self.store.write(|w| { for c in &stop { w.set_paused(*c, true)?; } w.command_done(id, crate::heart::now(), &Ok(reply.clone())) })?;
        for chat in stop {
            if let Some(r) = self.run_of(chat) { r.order(CommandId::new(), ToAgent::Stop { command: CommandId::new() }); }
            self.line_changed(chat);
        }
        Ok(reply)
    }

    /// One that can't go on stays paused. The same command again, after a crash in the middle, finds only those that are left.
    pub(crate) fn go_on(&mut self, id: CommandId) -> Result<Reply, Problem> {
        let (mut chats, mut left) = (vec![], vec![]);
        for l in self.store.chats()?.into_iter().filter(|l| l.paused) {
            let went = match l.state {
                // Takes the mark away with it, and what waited goes first.
                ChatState::Stopped => self.send(CommandId::new(), l.id, GO_ON.into(), vec![], When::Soon).map(|_| ()),
                _ => { self.unpause(l.id); Ok(()) }
            };
            match went { Ok(()) => chats.push(l.id), Err(e) => { tracing::warn!(chat = %l.id, "it doesn't go on: {e}"); left.push(l.id); } }
        }
        let reply = Reply::Did { chats, left };
        self.store.write(|w| w.command_done(id, crate::heart::now(), &Ok(reply.clone())))?;
        Ok(reply)
    }

    pub(crate) fn unpause(&mut self, chat: ChatId) {
        if !self.store.chat(chat).is_ok_and(|c| c.is_some_and(|c| c.line.paused)) { return; }
        if let Err(e) = self.store.write(|w| w.set_paused(chat, false)) { tracing::error!(%chat, "it stays paused: {e}"); return; }
        if let Some(r) = self.run_of(chat) { r.stir = true; }
        self.line_changed(chat);
    }
}
