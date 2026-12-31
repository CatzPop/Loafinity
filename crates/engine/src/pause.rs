//! Pausing all chats, and going on.
//!
//! An agent can't be frozen in the middle of a turn: its connection to its company would run out. So a pause stops the turn, as Catz Code does.
//! Other than there, messages that wait are kept, and what was paused is remembered, also over a restart, so all of it can go on at once.

use crate::heart::{Heart, now};
use loaf_core::{command::*, event::MessageState, ids::*, status::ChatState};

/// To a chat whose turn was stopped by the pause.
const GO_ON: &str = "All chats were paused, and may go on now. Go on with what you were doing, if it wasn't finished.";

impl Heart {
    /// A chat with an open question is left alone: a stop would take the question away, and it waits for the user as it is.
    pub(crate) fn pause_all(&mut self, id: CommandId) -> Result<Reply, Problem> {
        let waiting: Vec<ChatId> = self.store.messages(MessageState::Waiting)?.into_iter().map(|m| m.chat).collect();
        // With each: whether it has a turn to stop.
        let (mut pause, mut left) = (vec![], vec![]);
        for l in self.store.chats()?.into_iter().filter(|l| l.running && l.asks.is_empty()) {
            // One that is paused already may have begun a turn by itself.
            let works = self.store.chat(l.id)?.is_some_and(|c| c.status.works());
            // The user stopped it: then it isn't to be told to go on.
            if works && !l.paused && self.run_of(l.id).is_some_and(|r| r.stopping()) {
                if waiting.contains(&l.id) { pause.push((l.id, false)); } else { left.push(l.id); }
                continue;
            }
            let holds = !l.paused && waiting.contains(&l.id);
            if (works || holds) && self.run_of(l.id).is_some() { pause.push((l.id, works)); } else if works || holds || l.state == ChatState::Waiting { left.push(l.id); }
        }
        let reply = Reply::Did { chats: pause.iter().map(|p| p.0).collect(), left };
        // First saved: an engine that dies now stops them when it is back.
        self.store.write(|w| { for (c, works) in &pause { w.pause(*c, *works)?; } w.command_done(id, now(), &Ok(reply.clone())) })?;
        for (chat, works) in pause {
            if works && let Some(r) = self.run_of(chat) { r.look_for_pause(); }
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
        // It wasn't stopped yet, and now it needn't be.
        if c.to_stop && self.run_of(chat).is_some_and(|r| r.is_open() && !r.stopping()) { self.unpause(chat); return Ok(()); }
        // The stop may still be on its way: then this goes to the agent after it. A message takes the mark away with it, and what waited goes first.
        let when = if c.status.works() { When::After } else { When::Soon };
        if c.cut && (when == When::After || c.line.state == ChatState::Stopped) { return self.send(CommandId::new(), chat, GO_ON.into(), vec![], when).map(|_| ()); }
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
