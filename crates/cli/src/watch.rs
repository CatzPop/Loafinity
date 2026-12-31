//! Follows one chat, and picks up where it left off after a lost connection.

use crate::show::Printer;
use anyhow::{Result, bail, ensure};
use loaf_core::{command::*, event::*, ids::*, status::{ChatState, Status}};
use loaf_view::Client;
use std::{collections::HashSet, io::{self, Write}, time::Duration};

pub struct Options { pub after: u64, /** Skip what is there already. */ pub only_new: bool, /** End when the chat comes to rest. */ pub until_rest: bool, pub json: bool }

/// Whether anything more is to be expected without the user.
#[derive(Default)]
struct Rest { status: Status, /** Held by the engine, not given to the agent yet. */ held: HashSet<MessageId>, /** The agent ended while something is held. What comes of that is told right behind: the next agent, or a notice. */ ended: bool, /** Nothing goes out before the chat is resumed. */ paused: bool, /** With all chats: the engine keeps what is held until the user wants it to go on. */ all_paused: bool, /** Taken up by the agent, and the turn has not started yet. */ starting: HashSet<MessageId>, unclear: HashSet<MessageId> }

impl Rest {
    fn apply(&mut self, e: &EventBody) {
        self.status.apply(e);
        match e {
            EventBody::MessageAdded { message, .. } => { self.held.insert(*message); self.paused = false; }
            EventBody::MessageMoved { message, state } => {
                self.unclear.remove(message);
                if *state == MessageState::Waiting { self.held.insert(*message); } else { self.held.remove(message); }
                if *state == MessageState::Unclear { self.unclear.insert(*message); }
                if *state == MessageState::TakenUp && !self.status.in_turn() { self.starting.insert(*message); } else { self.starting.remove(message); }
            }
            EventBody::TurnStarted | EventBody::TurnEnded { .. } => self.starting.clear(),
            EventBody::RunEnded { .. } => { (self.ended, self.paused) = (!self.held.is_empty(), false); self.starting.clear(); }
            EventBody::RunStarted { .. } => (self.ended, self.paused) = (false, false),
            EventBody::Notice { .. } if self.ended => (self.ended, self.paused) = (false, true),
            _ => {}
        }
    }
    fn reached(&self) -> bool {
        let asks = self.status.open_asks().next().is_some() || !self.unclear.is_empty();
        asks || match self.status.state() {
            ChatState::Closed => true,
            // Waiting: work of its own goes on in the background, and then so does the chat.
            ChatState::Working | ChatState::Waiting => false,
            _ => self.starting.is_empty() && !self.ended && (self.held.is_empty() || self.paused || self.all_paused),
        }
    }
}

pub async fn run(client: &mut Client, chat: ChatId, o: Options) -> Result<()> {
    let mut printer = Printer::new(io::stdout());
    let mut rest = Rest::default();
    // Up to where it is printed already, up to where events came in, and the position of the last one.
    let (mut skip, mut last, mut pos) = (o.after, None::<u64>, None::<u64>);
    loop {
        // Which events there are now: until the last of them is here, the state is an old one.
        // New ids every time: a repeated id would get the old answer, and a new connection would watch nothing.
        let known = match client.ask_once(CommandId::new(), &Command::History { chat, before_seq: None, limit: 1 }).await? {
            Some(Ok(Reply::Events { events, .. })) => Some(events.last().map_or(0, |e| e.seq)),
            Some(Ok(other)) => bail!("the engine gave a strange answer: {other:?}"),
            Some(Err(Problem::NotThere { .. })) if last.is_some() => return gone(&mut printer, chat, o.json),
            Some(Err(p)) => return Err(p.into()),
            None => None,
        };
        if let Some(known) = known {
            // The state needs all events; the ones not asked for are only not printed.
            if last.is_none() {
                if o.only_new { skip = known; }
                last = Some(if o.until_rest { 0 } else { skip });
            }
            let have = last.unwrap_or(0);
            ensure!(pos.is_none() || known >= have, "the engine lost history: it has {known} events, and {have} were seen");
            let watching = if pos.is_some() { true } else {
                match client.ask_once(CommandId::new(), &Command::Watch { chat, after_seq: have }).await? { Some(r) => { r?; true } None => false }
            };
            if watching {
                rest.all_paused = client.picture.chats.iter().any(|c| c.id == chat && c.paused);
                if o.until_rest && have >= known && rest.reached() { return Ok(printer.break_line()?); }
                while let Some(m) = client.next().await? {
                    match &m {
                        FromEngine::Event { event: e } if e.chat == chat => {
                            let have = last.unwrap_or(0);
                            if e.seq <= have { continue; }
                            ensure!(e.seq == have + 1, "the engine skipped events: after {have} came {}", e.seq);
                            (last, pos) = (Some(e.seq), Some(e.pos));
                            rest.apply(&e.body);
                            if e.seq > skip { if o.json { json(&m)?; } else { printer.event(e)?; } }
                            if o.until_rest && e.seq >= known && rest.reached() { return Ok(printer.break_line()?); }
                        }
                        FromEngine::Live { chat: of, live } if *of == chat => if o.json { json(&m)?; } else { printer.live(live)?; },
                        FromEngine::Chat { chat: line } if line.id == chat => {
                            rest.all_paused = line.paused;
                            if o.until_rest && last.unwrap_or(0) >= known && rest.reached() { return Ok(printer.break_line()?); }
                        }
                        FromEngine::ChatDeleted { chat: of } if *of == chat => return gone(&mut printer, chat, o.json),
                        _ => {}
                    }
                }
            }
        }
        printer.break_line()?;
        eprintln!("loaf: lost the engine, trying to come back");
        tokio::time::sleep(Duration::from_millis(100)).await;
        if pos.is_some() { (client.have_pos, client.watching) = (pos, vec![chat]); }
        client.again().await?;
    }
}

fn json(m: &FromEngine) -> io::Result<()> {
    let mut out = io::stdout().lock();
    writeln!(out, "{}", serde_json::to_string(m)?)?;
    out.flush()
}

fn gone(printer: &mut Printer<io::Stdout>, chat: ChatId, as_json: bool) -> Result<()> {
    printer.break_line()?;
    if as_json { json(&FromEngine::ChatDeleted { chat })?; } else { writeln!(io::stdout(), "-- the chat was deleted")?; }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_with_a_message_on_its_way_is_not_at_rest() {
        use EventBody as E;
        let (m, run) = (MessageId::new(), RunId::new());
        let moved = |state| E::MessageMoved { message: m, state };
        let at_rest = |all: &[E]| { let mut r = Rest::default(); all.iter().for_each(|e| r.apply(e)); r.reached() };
        let done = E::TurnEnded { end: TurnEnd::Finished, need: Some(Need::Reply("r".into())) };
        let added = E::MessageAdded { message: m, text: "t".into(), attachments: vec![] };
        let done_before = done.clone();
        assert!(at_rest(&[]));
        assert!(at_rest(&[E::TurnStarted, done.clone()]));
        assert!(!at_rest(&[E::TurnStarted, done.clone(), added.clone()]));
        assert!(!at_rest(&[done.clone(), added.clone(), moved(MessageState::Waiting)]));
        assert!(!at_rest(&[done.clone(), added.clone(), moved(MessageState::Sent)]));
        assert!(!at_rest(&[done.clone(), added.clone(), moved(MessageState::Sent), moved(MessageState::TakenUp), E::TurnStarted]));
        assert!(at_rest(&[added.clone(), moved(MessageState::Sent), moved(MessageState::TakenUp), E::TurnStarted, done]));
        assert!(at_rest(&[added.clone(), moved(MessageState::Unclear)]));
        // The agent gave it back after it took it up, and then the user did.
        assert!(at_rest(&[added.clone(), moved(MessageState::Sent), moved(MessageState::TakenUp), moved(MessageState::Unclear), moved(MessageState::TakenBack)]));
        // At no point between sending and the end of the turn, whichever of the two the plug-in says first.
        let (sent, taken) = (moved(MessageState::Sent), moved(MessageState::TakenUp));
        for way in [[added.clone(), sent.clone(), taken.clone(), E::TurnStarted], [added.clone(), sent, E::TurnStarted, taken]] {
            for n in 1..=way.len() { assert!(!at_rest(&[&[E::TurnStarted, done_before.clone()], &way[..n]].concat()), "after {:?}", way[n - 1]); }
        }
        // It goes out by itself once the chat is resumed.
        let died = E::RunEnded { run, end: RunEnd::Died { code: None } };
        let waits = E::Notice { level: NoticeLevel::Warning, text: "it waits".into() };
        assert!(at_rest(&[added.clone(), moved(MessageState::Waiting), died.clone(), waits.clone()]));
        assert!(at_rest(&[E::TurnStarted, done_before.clone(), died.clone()]));
        // The next agent is told right behind.
        assert!(!at_rest(&[added.clone(), moved(MessageState::Waiting), died.clone()]));
        assert!(!at_rest(&[added.clone(), moved(MessageState::Waiting), died, E::RunStarted { run, resumed: true }]));
        // Work in the background goes on.
        assert!(!at_rest(&[E::TurnStarted, E::TurnEnded { end: TurnEnd::Finished, need: Some(Need::Waiting("a build".into())) }]));
        for end in [RunEnd::CouldNotStart { reason: "r".into() }, RunEnd::Asked] { assert!(at_rest(&[added.clone(), E::RunEnded { run, end }, waits.clone()])); }
    }
}
