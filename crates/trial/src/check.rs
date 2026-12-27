//! What is right at the end of a run, however it went.

use crate::{Agent, Done, Reached, world::{World, records}};
use anyhow::{Context, Result, ensure};
use loaf_agent_acp::Acp;
use loaf_agent_claude::Claude;
use loaf_core::{Millis, event::*, ids::*, keeper::{Record, Said}, plugin::{Out, Plugin}, status::ChatState};
use loaf_fake_agent::tally::{self, What};
use std::collections::BTreeMap;

fn moves<'a>(all: &'a [Event], id: &'a str) -> impl DoubleEndedIterator<Item = (usize, MessageState)> + 'a {
    all.iter().enumerate().filter_map(move |(i, e)| match &e.body { EventBody::MessageMoved { message, state } if message.to_string() == id => Some((i, *state)), _ => None })
}
pub fn state(all: &[Event], id: &str) -> Option<MessageState> { moves(all, id).next_back().map(|m| m.1) }
pub fn added(all: &[Event]) -> Vec<(String, String)> { all.iter().filter_map(|e| match &e.body { EventBody::MessageAdded { message, text, .. } => Some((message.to_string(), text.clone())), _ => None }).collect() }
/// Whether this approval gets a no.
pub fn is_no(ask: &Ask) -> bool { format!("{ask:?}").contains("echo no") }

fn died(e: &Event) -> bool { matches!(e.body, EventBody::RunEnded { end: RunEnd::Died { .. } | RunEnd::Lost, .. }) }
/// Whether this move was told because the agent that was sent the message had ended: right before that end, or later by the next agent.
fn by_death(all: &[Event], id: &str, at: usize) -> bool {
    let sent = moves(all, id).take_while(|m| m.0 < at).filter(|m| m.1 == MessageState::Sent).last().map_or(0, |m| m.0);
    all[sent..at].iter().any(died) || all[at..].iter().take_while(|e| matches!(e.body, EventBody::MessageMoved { .. } | EventBody::TurnEnded { .. } | EventBody::RunEnded { .. })).any(died)
}
/// Taken up, and the agent ended before it was done.
pub fn cut_off(all: &[Event], id: &str) -> bool {
    let Some((at, _)) = moves(all, id).rfind(|m| m.1 == MessageState::TakenUp) else { return false };
    // The agent that took it up, not any later one. Taken up during a turn it may still wait for its own, but the one after that isn't its own any more.
    let over = all[at..].iter().position(|e| matches!(e.body, EventBody::RunEnded { .. }));
    by_death(all, id, at) || over.is_some_and(|n| died(&all[at + n]) && all[at..at + n].iter().filter(|e| matches!(e.body, EventBody::TurnStarted)).count() <= 1)
}
/// The turn it was answered in was stopped.
fn stopped(all: &[Event], id: &str) -> bool {
    let at = |s| moves(all, id).rfind(|m| m.1 == s).map(|m| m.0);
    let (Some(from), Some(to)) = (at(MessageState::TakenUp), at(MessageState::Answered)) else { return false };
    all.iter().enumerate().skip(from).find(|(_, e)| matches!(e.body, EventBody::TurnEnded { .. })).is_some_and(|(i, e)| i <= to + 1 && matches!(e.body, EventBody::TurnEnded { end: TurnEnd::Stopped, .. }))
}

/// The turn around it ended because it was stopped, or was broken into. Not one before that, nor one that began later.
fn by_a_stop(all: &[Event], at: usize) -> bool {
    let edge = |e: &&Event| matches!(e.body, EventBody::TurnEnded { .. } | EventBody::TurnStarted);
    [all[at..].iter().find(edge), all[..at].iter().rfind(edge)].into_iter().flatten().any(|e| matches!(e.body, EventBody::TurnEnded { end: TurnEnd::Stopped, .. }))
}

/// Everything that is counted. It ends the engine at last, to look into its database.
pub(crate) fn check(w: &mut World, d: &mut Done) -> Result<()> {
    let all = w.history()?;
    ensure!(all.iter().enumerate().all(|(i, e)| e.seq == i as u64 + 1), "the history has gaps");
    messages(w, d, &all)?;
    agents(w, d, &all)?;
    ensure!(w.line()?.state == ChatState::Closed, "it is closed, and shows as {:?}", w.line()?.state);
    w.wait("the watcher has it all", |w| Ok(w.seen().last().map(|e| e.seq) == all.last().map(|e| e.seq)))?;
    ensure!(w.seen() == all, "`loaf watch` told something else than the history holds");
    let logs = play_again(w, &all)?;
    if w.agent == Agent::Acp { never_guessed(&all, &logs)?; }
    d.reached = d.sending.iter().map(|(text, when)| reached(&all, &logs, text, *when)).collect();
    Ok(())
}

fn messages(w: &World, d: &Done, all: &[Event]) -> Result<()> {
    let sent = added(all);
    for (text, id) in &d.accepted { ensure!(sent.iter().filter(|s| s.0 == *id && s.1 == *text).count() == 1, "{text} was accepted, and isn't in the history once"); }
    for (_, text) in &sent {
        ensure!(sent.iter().filter(|s| s.1 == *text).count() == 1, "{text} is in the history twice");
        ensure!(d.unsure.contains(text) || d.accepted.iter().any(|a| a.0 == *text), "{text} is in the history, and wasn't accepted");
    }
    for text in &d.unsure { if !sent.iter().any(|s| s.1 == *text) { ensure!((w.got(text)?, w.had(text)) == ((0, 0), 0), "{text} isn't in the history, and the agent has it"); } }
    let said: String = all.iter().filter_map(|e| match &e.body { EventBody::Text { text, .. } => Some(text.as_str()), _ => None }).collect();
    for (id, text) in &sent {
        let way: Vec<_> = moves(all, id).collect();
        // The agent writes its history before the tally.
        let ((came, taken), had, said) = (w.got(text)?, w.had(text), said.matches(&format!("<{text}>")).count());
        let what = || format!("{text}, {:?}: came in {came}, taken up {taken}, in the agent's history {had}, said {said}", way.iter().map(|m| m.1).collect::<Vec<_>>());
        for (i, state) in &way {
            // Else the user would be asked for nothing. A stop drops what joined the turn and wasn't begun.
            if *state == MessageState::Unclear { ensure!(by_death(all, id, *i) || all[*i].origin.is_some() && by_a_stop(all, *i), "unclear, and no agent ended: {}", what()); }
        }
        if let (Some((_, MessageState::TakenBack)), true) = (way.last(), way.iter().rev().nth(1).is_none_or(|m| m.1 != MessageState::Unclear)) {
            ensure!(d.back.iter().any(|b| b.0 == *id && b.1 != Some(false)), "taken back, and nobody did that, or was told it can't be: {}", what());
            ensure!((came, taken, had, said) == (0, 0, 0, 0), "taken back, and the agent has it: {}", what());
            continue;
        }
        ensure!(!d.back.iter().any(|b| b.0 == *id && b.1 == Some(true)), "taken back, and it isn't: {}", what());
        let answered = way.iter().filter(|m| m.1 == MessageState::Answered).count();
        ensure!(had == 1 && taken <= 1 && said <= 1 && answered <= 1, "{}", what());
        // Answered, cut off, or unclear and in the agent's history: `finish` waited for one of them.
        ensure!(answered == 0 || taken == 1 && (said == 1 || stopped(all, id)), "answered, and not whole: {}", what());
    }
    Ok(())
}

fn agents(w: &World, d: &Done, all: &[Event]) -> Result<()> {
    let n = |f: &dyn Fn(&EventBody) -> bool| all.iter().filter(|e| f(&e.body)).count();
    let tally = tally::read(&w.dir.path().join("agent"))?;
    let got = |f: &dyn Fn(&What) -> bool| tally.iter().filter(|g| f(&g.what)).count();

    let mut runs = 0;
    let mut open = None;
    for e in all {
        match &e.body {
            EventBody::RunStarted { run, .. } => { ensure!(open.replace(*run).is_none(), "two agents at once"); runs += 1; }
            EventBody::RunEnded { run, .. } => ensure!(open.take() == Some(*run), "an end of an agent that wasn't there"),
            _ => {}
        }
    }
    ensure!(open.is_none(), "an agent has no end");
    let started = got(&|g| matches!(g, What::Started { .. }));
    let dead = d.kills + std::fs::read_dir(w.dir.path().join("agent/crashed")).map_or(0, |d| d.count());
    let (ended, lost) = (all.iter().filter(|e| died(e)).count(), n(&|e| matches!(e, EventBody::RunEnded { end: RunEnd::Lost, .. })));
    ensure!(started <= runs && runs <= ended + 1 && ended <= dead && lost <= d.keepers, "{runs} runs with {started} agents, {ended} ends of which {lost} lost, and {dead} died of which {} with their keeper", d.keepers);

    ensure!(got(&|g| matches!(g, What::Bad { .. } | What::Refused { .. })) == 0, "the agent got a line it can't take: {:?}", tally.iter().find(|g| matches!(g.what, What::Bad { .. } | What::Refused { .. })));
    let stops = got(&|g| matches!(g, What::Stop));
    ensure!(stops <= d.stops, "the agent was stopped {stops} times, and the user did it {} times", d.stops);
    let mut answers = BTreeMap::new();
    for g in &tally { if let What::Answer { to, .. } = &g.what { *answers.entry((g.pid, to)).or_insert(0) += 1; } }
    ensure!(answers.values().all(|n| *n == 1), "the agent was answered twice: {answers:?}");
    let late = got(&|g| matches!(g, What::Answer { open: false, .. }));
    ensure!(late <= stops + d.nows, "{late} answers to nothing, and only {stops} stops and {} that broke in", d.nows);

    let mut denied = 0;
    for ask in all.iter().filter_map(|e| match &e.body { EventBody::Asked { ask } => Some(ask), _ => None }) {
        let answers: Vec<_> = all.iter().filter_map(|e| match &e.body { EventBody::AskAnswered { ask: a, answer } if *a == ask.id => Some(answer), _ => None }).collect();
        let gone = n(&|e| matches!(e, EventBody::AskGone { ask: a } if *a == ask.id));
        ensure!(answers.len() + gone == 1, "the approval {} was answered {} times and gone {gone} times", ask.id, answers.len());
        let AskWhat::Approval { options, .. } = &ask.what else { continue };
        for a in answers {
            let kind = options.iter().find(|c| matches!(a, Answer::Choice { id, .. } if *id == c.id)).map(|c| c.what);
            ensure!(kind == Some(if is_no(ask) { ChoiceKind::DenyOnce } else { ChoiceKind::AllowOnce }), "the approval {} was answered with {a:?}", ask.id);
            denied += usize::from(is_no(ask));
        }
    }
    let cut = n(&|e| matches!(e, EventBody::TurnEnded { end: TurnEnd::Stopped, .. }));
    ensure!(cut <= stops + d.nows + if w.agent == Agent::Grok { denied } else { 0 }, "{cut} turns were stopped, by {stops} stops, {} messages that broke in and {denied} times no", d.nows);
    Ok(())
}

/// The first are in the others, in this order. Gives what is left of those.
fn without<'a>(all: &[&'a EventBody], these: &[EventBody]) -> Option<Vec<&'a EventBody>> {
    let (mut these, mut left) = (these.iter().peekable(), vec![]);
    for e in all { if these.peek() == Some(e) { these.next(); } else { left.push(*e); } }
    these.next().is_none().then_some(left)
}
fn events(out: Vec<Out>) -> Vec<EventBody> { out.into_iter().filter_map(|o| match o { Out::Event(e) => Some(e), _ => None }).collect() }

/// Each log played to a new plug-in gives what the history holds, but for what the engine adds at the end. Gives the logs.
fn play_again(w: &mut World, all: &[Event]) -> Result<Vec<Vec<Record>>> {
    w.kill_engine()?;
    let mut logs = vec![];
    for r in w.store()?.runs(w.chat.parse::<ChatId>()?)? {
        let run = r.spec.run;
        let mut plugin: Box<dyn Plugin> = if w.agent == Agent::Claude { Box::new(Claude::new(r.spec)) } else { Box::new(Acp::new(r.spec)) };
        // An agent that was ended with its keeper right at its start left no log.
        let log = if r.log.exists() { records(&r.log).with_context(|| format!("{}", r.log.display()))? } else { vec![] };
        let mut saved: BTreeMap<u64, Vec<&EventBody>> = BTreeMap::new();
        for e in all { if let Some(o) = e.origin.filter(|o| o.run == run) { saved.entry(o.pos).or_default().push(&e.body); } }
        let mut ended = false;
        for record in &log {
            let (made, has) = (events(plugin.on_record(record.at, &record.what)), saved.remove(&record.pos).unwrap_or_default());
            ended = matches!(record.what, Said::Ended { .. } | Said::CouldNotStart { .. });
            let left = without(&has, &made);
            let right = left.as_ref().is_some_and(|l| l.iter().all(|e| ended && matches!(e, EventBody::MessageMoved { .. } | EventBody::RunEnded { .. } | EventBody::TurnEnded { end: TurnEnd::CutOff, .. })));
            ensure!(right, "record {} of {run} gives {made:?}, and the history holds {has:?}", record.pos);
        }
        ensure!(saved.is_empty(), "the history holds more than the log of {run}: {saved:?}");
        if !ended {
            let (from, to) = (all.iter().position(|e| matches!(e.body, EventBody::RunStarted { run: r, .. } if r == run)), all.iter().position(|e| matches!(e.body, EventBody::RunEnded { run: r, .. } if r == run)));
            let has: Vec<_> = all[from.context("a run without a start")?..to.context("a run without an end")?].iter().filter(|e| e.origin.is_none()).map(|e| &e.body).collect();
            let made = events(plugin.on_lost());
            // What comes without a line of the agent: from the user, and what the engine tells at the end.
            let right = without(&has, &made).is_some_and(|l| l.iter().all(|e| matches!(e, EventBody::RunStarted { .. } | EventBody::MessageAdded { .. } | EventBody::MessageMoved { .. } | EventBody::Notice { .. } | EventBody::TurnEnded { end: TurnEnd::CutOff, .. })));
            ensure!(right, "the lost {run} gives {made:?}, and the history holds {has:?}");
        }
        logs.push(log);
    }
    Ok(logs)
}

/// Plain ACP can't tell whether a message arrived. So one that is in the keeper's log goes again only when the user says so.
fn never_guessed(all: &[Event], logs: &[Vec<Record>]) -> Result<()> {
    for (id, text) in added(all) {
        let way: Vec<_> = moves(all, &id).collect();
        for w in way.windows(2) {
            if let [(from, MessageState::Sent), (to, MessageState::Waiting)] = w {
                let (from, to) = (all[*from].at, all[*to].at);
                ensure!(!logs.iter().flatten().any(|r| r.at >= from && r.at <= to && matches!(&r.what, Said::Out { id: line, .. } if line.0.contains(&id))), "{text} may have reached the agent, and waits to be sent again without a question");
            }
        }
    }
    Ok(())
}

/// By the clock, which is only good enough to see that every step comes up.
fn reached(all: &[Event], logs: &[Vec<Record>], text: &str, when: Millis) -> Reached {
    let Some(id) = added(all).into_iter().find(|a| a.1 == text).map(|a| a.0) else { return Reached::NotSaved };
    let before = |f: &dyn Fn(&EventBody) -> bool| all.iter().any(|e| e.at <= when && f(&e.body));
    let is = |s| before(&|e| matches!(e, EventBody::MessageMoved { message, state } if message.to_string() == id && *state == s));
    if is(MessageState::Answered) { return Reached::Answered; }
    if is(MessageState::TakenUp) { return Reached::TakenUp; }
    if logs.iter().flatten().any(|r| r.at <= when && matches!(&r.what, Said::Out { id: line, .. } if line.0.contains(&id))) { return Reached::Logged; }
    if is(MessageState::Sent) { return Reached::Sent; }
    if before(&|e| matches!(e, EventBody::MessageAdded { message, .. } if message.to_string() == id)) { Reached::Waiting } else { Reached::NotSaved }
}
