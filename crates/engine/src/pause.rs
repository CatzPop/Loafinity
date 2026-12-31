//! Pausing all chats, and going on.
//!
//! An agent can't be frozen in the middle of a turn: its connection to its company would run out. So a pause stops the turn, as Catz Code does.
//! Other than there, messages that wait are kept, and what was paused is remembered, also over a restart, so all of it can go on at once.

use crate::heart::{Heart, now};
use loaf_core::{command::*, event::MessageState, ids::*, status::ChatState};

/// To a chat whose turn was stopped by the pause.
pub(crate) const GO_ON: &str = "All chats were paused, and may go on now. Go on with what you were doing, if it wasn't finished.";

impl Heart {
    /// A chat with an open question is left alone: a stop would take the question away, and it waits for the user as it is.
    pub(crate) fn pause_all(&mut self, id: CommandId) -> Result<Reply, Problem> {
        let waiting: Vec<ChatId> = self.store.messages(MessageState::Waiting)?.into_iter().map(|m| m.chat).collect();
        // With each: whether it has a turn to stop.
        let (mut pause, mut left) = (vec![], vec![]);
        for l in self.store.chats()?.into_iter().filter(|l| l.running && l.asks.is_empty()) {
            let Some(c) = self.store.chat(l.id)? else { continue };
            // One that is paused already may have begun a turn by itself. One that the user stops isn't to be told to go on.
            let (works, users) = (c.status.works(), c.stop.is_some() && !c.to_stop);
            let (cut, holds) = (works && !users, !l.paused && waiting.contains(&l.id));
            if (cut || holds) && self.run_of(l.id).is_some() { pause.push((l.id, cut)); } else if works || holds || l.state == ChatState::Waiting { left.push(l.id); }
        }
        let reply = Reply::Did { chats: pause.iter().map(|p| p.0).collect(), left };
        // First saved: an engine that dies now stops them when it is back.
        self.store.write(|w| { for (c, cut) in &pause { w.pause(*c, *cut)?; } w.command_done(id, now(), &Ok(reply.clone())) })?;
        for (chat, cut) in pause {
            if cut && let Some(r) = self.run_of(chat) { r.stir = true; }
            self.line_changed(chat);
        }
        Ok(reply)
    }

    /// One that can't go on stays paused. The same command again, after a crash in the middle, finds only those that are left.
    pub(crate) fn go_on(&mut self, id: CommandId) -> Result<Reply, Problem> {
        let (mut chats, mut left) = (vec![], vec![]);
        for l in self.store.chats()?.into_iter().filter(|l| l.paused) {
            match self.goes_on(l.id) { Ok(()) => chats.push(l.id), Err(e) => { tracing::warn!(chat = %l.id, "it doesn't go on: {e}"); left.push(l.id); } }
        }
        let reply = Reply::Did { chats, left };
        self.store.write(|w| w.command_done(id, now(), &Ok(reply.clone())))?;
        Ok(reply)
    }

    fn goes_on(&mut self, chat: ChatId) -> Result<(), Problem> {
        let Some(c) = self.store.chat(chat)? else { return Ok(()) };
        // The stop may still be on its way: then this goes to the agent after it. Or not even given, which isn't known before the log is read: so it still
        // goes out if it has to, and the turn is stopped once and goes on once. Only in a turn: its end takes the stop away before this goes out.
        // A message takes the mark away with it, and what waited goes first.
        let (when, stop) = (if c.status.works() { When::After } else { When::Soon }, c.stop.filter(|_| c.to_stop && c.status.in_turn()));
        if c.cut && (when == When::After || c.line.state == ChatState::Stopped) { return self.send_after(CommandId::new(), chat, GO_ON.into(), vec![], when, stop).map(|_| ()); }
        // Its agent ended meanwhile, and a message still waits.
        if c.line.state == ChatState::Stopped && !c.status.running && self.waits(chat)? { return self.resume(CommandId::new(), chat).map(|_| ()); }
        self.unpause(chat);
        Ok(())
    }

    pub(crate) fn unpause(&mut self, chat: ChatId) {
        if !self.store.chat(chat).is_ok_and(|c| c.is_some_and(|c| c.line.paused)) { return; }
        if let Err(e) = self.store.write(|w| w.unpause(chat)) { tracing::error!(%chat, "it stays paused: {e}"); return; }
        if let Some(r) = self.run_of(chat) { r.stir = true; }
        self.line_changed(chat);
    }
}
