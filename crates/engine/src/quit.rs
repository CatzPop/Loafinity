//! Ending the engine. The chats go on in their keepers and the next engine finds them there; or all of them are stopped first.
//!
//! A chat that was stopped so isn't closed: it shows as after a restart of the PC, and goes on when the user says so. When an agent can't be
//! ended the engine stays and says which: the user believes that nothing works any more.

use crate::{commands::failed, heart::{Heart, Msg, now}};
use loaf_core::{command::*, ids::*};
use std::time::{Duration, Instant};
use tokio::{sync::mpsc::Receiver, time::{Instant as At, sleep, timeout_at}};

const LOOK: Duration = Duration::from_millis(200);
/// For the last words to the screens.
const HANG_UP: Duration = Duration::from_secs(1);
/// For agents that are just asked what they can do. One that isn't gone by then is ended by the next engine.
const END_ASKED: Duration = Duration::from_secs(5);

/// `who`: wants to know when all chats are stopped. `since`: they are being stopped.
pub(crate) struct Quitting { who: Vec<(u64, CommandId)>, since: Instant }

impl Heart {
    /// `true`: the engine is to end now. Also while the chats are being stopped, when the user doesn't want to wait for that. A newer engine does
    /// wait: agents that weren't told yet would go on.
    pub(crate) fn quit(&mut self, screen: u64, id: CommandId, stop_chats: bool) -> bool {
        // Asked again after a lost connection, maybe of the next engine: that one is not meant.
        match self.store.command_answer(id) {
            Ok(Some(result)) => { self.tell(screen, FromEngine::Answer { id, result }); return false; }
            Ok(None) => {}
            Err(e) => tracing::warn!("whether this was asked before can't be read: {e}"),
        }
        let engine = self.screens.get(&screen).is_some_and(|s| s.engine);
        if !stop_chats && !(engine && self.quitting.is_some()) {
            let who = self.quitting.take().map(|q| q.who).unwrap_or_default();
            self.done_quitting(&who, &Err(failed("the engine was told not to wait, so some agents may still run")));
            self.done_quitting(&[(screen, id)], &Ok(Reply::Ok));
            return true;
        }
        match &mut self.quitting {
            Some(q) => q.who.push((screen, id)),
            None => {
                self.quitting = Some(Quitting { who: vec![(screen, id)], since: Instant::now() });
                for r in self.runs.values_mut() { r.quit(); }
                // Those that are just asked what they can do run too.
                self.stop_asked();
                let (tx, looks) = (self.tx.clone(), self.stop_within.as_millis() / LOOK.as_millis() + 2);
                tokio::spawn(async move { for _ in 0..looks { sleep(LOOK).await; if tx.send(Msg::LookForQuit).await.is_err() { return; } } });
            }
        }
        false
    }

    /// `true`: all chats were to be stopped and are, so the engine is to end.
    pub(crate) fn all_stopped(&mut self) -> bool {
        let Some(q) = &self.quitting else { return false };
        if q.since.elapsed() < self.stop_within && !(self.runs.is_empty() && self.asked.is_empty()) { return false; }
        // Also those nobody can reach, that have no run here.
        let asked = self.asked.values().map(|a| a.name.clone());
        let left = self.store.chats().map(|all| all.into_iter().filter(|c| c.running).map(|c| c.title).chain(asked).map(|n| format!("\"{n}\"")).collect::<Vec<_>>());
        let result = match left {
            Ok(left) if left.is_empty() => Ok(Reply::Ok),
            Ok(left) => Err(failed(&format!("the engine stays, because these couldn't be ended: {}", left.join(", ")))),
            Err(e) => Err(e.into()),
        };
        let who = self.quitting.take().map(|q| q.who).unwrap_or_default();
        self.done_quitting(&who, &result);
        if result.is_err() {
            self.stop_asking.send_replace(false);
            for r in self.runs.values_mut() { r.stay(); }
        }
        result.is_ok()
    }

    fn done_quitting(&mut self, who: &[(u64, CommandId)], result: &Result<Reply, Problem>) {
        for (screen, id) in who {
            if let Err(e) = self.store.write(|w| w.command_done(*id, now(), result)) { tracing::warn!("the answer to a command isn't kept: {e}"); }
            self.tell(*screen, FromEngine::Answer { id: *id, result: result.clone() });
        }
    }

    /// The last thing the engine does: a screen has its answer before the engine is gone, and no agent that has no chat stays behind.
    pub(crate) async fn hang_up(&mut self, mut rx: Receiver<Msg>) {
        let bye = FromEngine::Bye { reason: "the engine was told to quit".into() };
        self.tell_all(&bye);
        self.stop_asking.send_replace(true);
        let now = At::now();
        loop {
            let until = if self.any_asked() { now + END_ASKED } else if !self.screens.is_empty() { now + HANG_UP } else { return };
            match timeout_at(until, rx.recv()).await {
                Ok(Some(Msg::Left(id))) => { self.screens.remove(&id); }
                Ok(Some(Msg::Screen { id, screen })) => if screen.tell(bye.clone()) { self.screens.insert(id, screen); },
                Ok(Some(Msg::AskOver(run, over))) => self.ask_over(run, over),
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return,
            }
        }
    }
}
