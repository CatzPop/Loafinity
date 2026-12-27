//! Ends the parts by force at random moments and counts what is left: what was sent, what the agent got, what the history holds.
//!
//! - `world`: an engine with one chat, and what can be seen of it from outside. `procs`: ending and freezing its programs.
//! - Here: the runs side by side, and the plan of a run, which follows from its number.
//!
//! Not there yet: `--now`, stop, take-back, a no, and playing the logs again (board).

pub mod procs;
pub mod world;

use anyhow::{Context, Result, ensure};
use loaf_core::{event::*, status::ChatState};
use loaf_fake_agent::tally::{self, What};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use std::{collections::{BTreeMap, VecDeque}, fmt, path::Path, sync::Mutex, time::Duration};
use world::World;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent { Claude, Acp, Grok }

#[derive(Default)]
pub struct Report { pub runs: usize, pub sent: usize, /** How often which program was ended at which spot. */ pub ended: BTreeMap<(Spot, Victim), usize>, pub failed: Vec<(u64, String)> }
impl Report {
    /// What never came up. In a big run nothing may be missing.
    pub fn missing(&self) -> Vec<(Spot, Victim)> { SPOTS.into_iter().flat_map(|s| s.victims().iter().map(move |v| (s, *v))).filter(|k| !self.ended.contains_key(k)).collect() }
}
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} runs, {} messages, {} failed", self.runs, self.sent, self.failed.len())?;
        self.ended.iter().try_for_each(|((spot, victim), n)| write!(f, "\n{n:5} x {spot:?}: {victim:?}"))?;
        self.failed.iter().try_for_each(|(seed, why)| write!(f, "\nrun {seed}: {why}"))
    }
}

pub fn run(programs: &Path, seeds: Vec<u64>, jobs: usize) -> Report {
    let (left, report) = (Mutex::new(VecDeque::from(seeds)), Mutex::new(Report::default()));
    std::thread::scope(|s| for _ in 0..jobs.max(1) {
        s.spawn(|| loop {
            let Some(seed) = left.lock().unwrap().pop_front() else { return };
            let r = one(programs, seed);
            let mut all = report.lock().unwrap();
            all.runs += 1;
            match r { Ok((n, ended)) => { all.sent += n; for k in ended { *all.ended.entry(k).or_default() += 1; } } Err(e) => all.failed.push((seed, format!("{e:#}"))) }
        });
    });
    report.into_inner().unwrap()
}

/// Who is ended by force.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Victim { Engine, Keeper, Agent, EngineAndKeeper, EngineAndAgent, /** The `loaf` that sends. */ Loaf }

/// When. The exact ones are held there by freezing the next program in the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Spot { /** Some time around sending. */ Random, /** Saved as sent, not in the keeper's log. */ Saved, /** In the log, and the agent didn't get it. */ Logged, /** In the middle of a block of text. */ InText, /** With an approval open. */ Asking }
const SPOTS: [Spot; 5] = [Spot::Random, Spot::Saved, Spot::Logged, Spot::InText, Spot::Asking];
impl Spot {
    fn victims(self) -> &'static [Victim] {
        use Victim::*;
        const ALL: [Victim; 6] = [Engine, Keeper, Agent, EngineAndKeeper, EngineAndAgent, Loaf];
        // Only at random is `loaf` still there.
        if self == Self::Random { &ALL } else { &ALL[..5] }
    }
}

struct Step { spot: Spot, victim: Victim, text: String, after_turn: bool, wait: Duration }

/// Drawn before the run starts: what happens then depends on the timing.
fn plan(seed: u64) -> Vec<Step> {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut spots = vec![Spot::InText, Spot::Asking, [Spot::Saved, Spot::Logged][rng.random_range(0..2)], Spot::Random, Spot::Random, Spot::Random, Spot::Random];
    for i in (1..spots.len()).rev() { spots.swap(i, rng.random_range(0..=i)); }
    // An agent that dies before it told its session is a new chat to the fake agent, and would crash there each time. An exact spot begins with a whole turn.
    let known = spots.iter().position(|s| *s != Spot::Random).unwrap_or(spots.len());
    spots.into_iter().enumerate().map(|(n, spot)| {
        let turn = match spot { Spot::InText => "half", Spot::Asking => "ask", Spot::Saved | Spot::Logged => "plain", Spot::Random => ["plain", "half", "tool", "long", "ask", "got", "cut", "kept", "die"][rng.random_range(0..if n > known { 9 } else { 5 })] };
        let most = [1_000, 10_000, 100_000, 400_000][rng.random_range(0..4)];
        let victim = spot.victims()[rng.random_range(0..spot.victims().len())];
        Step { spot, victim, text: format!("m{n}-{turn}"), after_turn: spot == Spot::Random && rng.random_range(0..4) == 0, wait: Duration::from_micros(rng.random_range(0..most)) }
    }).collect()
}

type Ended = Vec<(Spot, Victim)>;

fn one(programs: &Path, seed: u64) -> Result<(usize, Ended)> {
    let mut w = World::new([Agent::Claude, Agent::Acp, Agent::Grok][(seed % 3) as usize], programs).context("the start")?;
    let r = play(&mut w, plan(seed));
    // What happened is in its folder.
    if r.is_err() { w.dir.disable_cleanup(true); }
    r.with_context(|| format!("{:?}, see {}", w.agent, w.dir.path().display()))
}

/// Ends them. Gives how many agents that may have cost.
fn end(w: &mut World, victim: Victim) -> Result<usize> {
    use Victim::*;
    let other = match victim { Keeper | EngineAndKeeper => w.keeper(), Agent | EngineAndAgent => w.agent_program(), Engine | Loaf => None };
    if matches!(victim, Engine | EngineAndKeeper | EngineAndAgent) { w.kill_engine()?; }
    Ok(usize::from(other.is_some_and(|p| p.kill())))
}

fn play(w: &mut World, plan: Vec<Step>) -> Result<(usize, Ended)> {
    let (mut accepted, mut unsure, mut kills, mut ended) = (vec![], vec![], 0, vec![]);
    let message = |r: serde_json::Value| Ok::<_, anyhow::Error>(r["message"].as_str().with_context(|| format!("not accepted: {r}"))?.to_string());
    for (n, s) in plan.into_iter().enumerate() {
        let at = |what: &str| format!("{what} of {} ({:?}, {:?})", s.text, s.spot, s.victim);
        let send = [&["send", &w.chat, &s.text][..], if s.after_turn { &["--after-turn"] } else { &[] }].concat();
        if s.spot == Spot::Random {
            let mut child = w.spawn(&send)?;
            std::thread::sleep(s.wait);
            if s.victim == Victim::Loaf {
                child.kill()?;
                child.wait()?;
                unsure.push(s.text.clone());
            } else {
                kills += end(w, s.victim)?;
                w.start_engine()?;
                accepted.push((s.text.clone(), message(World::answer(child).with_context(|| at("the sending"))?)?));
            }
        } else {
            // An agent that is there and has nothing to do.
            finish(w).with_context(|| at("before the sending"))?;
            let ready = format!("r{n}-plain");
            accepted.push((ready.clone(), message(w.loaf(&["send", &w.chat, &ready])?)?));
            finish(w).with_context(|| at("before the sending"))?;
            let frozen = match s.spot { Spot::Saved => Some(w.keeper().context("no keeper")?.freeze()), Spot::Logged => Some(w.agent_program().context("no agent")?.freeze()), _ => None };
            let id = message(w.loaf(&send)?)?;
            w.wait(&at("the spot"), |w| Ok(match s.spot {
                Spot::Saved => state(&w.history()?, &id) == Some(MessageState::Sent),
                Spot::Logged => w.logged(&s.text),
                Spot::InText => w.in_log(|l| l.contains(&format!("begun:{}", s.text))),
                _ => !w.line()?.asks.is_empty(),
            }))?;
            match s.spot {
                Spot::Saved => ensure!(!w.logged(&s.text), "{}", at("a frozen keeper wrote")),
                Spot::Logged => ensure!(w.got(&s.text)? == (0, 0), "{}", at("a frozen agent got something")),
                Spot::Asking => ensure!(w.line()?.state == ChatState::YourTurn, "{}", at("not shown as your turn: the approval")),
                _ => {}
            }
            kills += end(w, s.victim)?;
            drop(frozen);
            w.start_engine()?;
            accepted.push((s.text.clone(), id));
        }
        ended.push((s.spot, s.victim));
    }
    finish(w)?;
    ensure!(w.loaf(&["close", &w.chat])?["kind"] == "ok", "it can't be closed");
    check(w, &accepted, &unsure, kills)?;
    Ok((accepted.len() + unsure.len(), ended))
}

fn state(all: &[Event], id: &str) -> Option<MessageState> { all.iter().rev().find_map(|e| match &e.body { EventBody::MessageMoved { message, state } if message.to_string() == id => Some(*state), _ => None }) }
fn added(all: &[Event]) -> Vec<(String, String)> { all.iter().filter_map(|e| match &e.body { EventBody::MessageAdded { message, text, .. } => Some((message.to_string(), text.clone())), _ => None }).collect() }
/// Taken up, and the agent ended before it was done. Told by the end itself, or by the next agent, and then no line of a turn stands behind it.
fn cut_off(all: &[Event], id: &str) -> bool {
    let at = all.iter().rposition(|e| matches!(&e.body, EventBody::MessageMoved { message, state: MessageState::TakenUp } if message.to_string() == id));
    at.is_some_and(|at| all[at].origin.is_none() || all[at..].iter().any(|e| matches!(e.body, EventBody::RunEnded { .. })))
}

/// The user does what is left to do, until every message is answered, cut off or left.
fn finish(w: &World) -> Result<()> {
    w.wait("every message is done", |w| {
        let (line, all) = (w.line()?, w.history()?);
        // Newer than the line: what is unclear in both was so all the time.
        let sent = added(&all);
        let (mut open, mut stuck) = (false, false);
        for (id, text) in &sent {
            match state(&all, id) {
                Some(MessageState::Answered | MessageState::TakenBack) => {}
                Some(MessageState::TakenUp) if cut_off(&all, id) => {}
                Some(MessageState::Unclear) => {
                    let now = w.line()?;
                    ensure!(now.state == ChatState::YourTurn, "{text} is unclear, and the chat shows as {:?}", now.state);
                    w.loaf(&["settle", &w.chat, id, if w.had(text) > 0 { "--leave" } else { "--send-again" }])?;
                    open = true;
                }
                Some(MessageState::TakenUp) => open = true,
                _ => (open, stuck) = (true, true),
            }
        }
        // It may be gone by now.
        for a in &line.asks { w.loaf(&["answer", &w.chat, &a.id.0, "--allow"]).ok(); }
        if stuck && !line.running { w.loaf(&["resume", &w.chat])?; }
        if open { std::thread::sleep(Duration::from_millis(20)); }
        Ok(!open)
    })
}

fn check(w: &World, accepted: &[(String, String)], unsure: &[String], kills: usize) -> Result<()> {
    let all = w.history()?;
    ensure!(all.iter().enumerate().all(|(i, e)| e.seq == i as u64 + 1), "the history has gaps");
    let sent = added(&all);
    for (text, id) in accepted { ensure!(sent.iter().filter(|s| s.0 == *id && s.1 == *text).count() == 1, "{text} was accepted, and isn't in the history once"); }
    for (_, text) in &sent { ensure!(sent.iter().filter(|s| s.1 == *text).count() == 1, "{text} is in the history twice"); }
    for text in unsure { if !sent.iter().any(|s| s.1 == *text) { ensure!((w.got(text)?, w.had(text)) == ((0, 0), 0), "{text} isn't in the history, and the agent has it"); } }
    let said: String = all.iter().filter_map(|e| match &e.body { EventBody::Text { text, .. } => Some(text.as_str()), _ => None }).collect();
    for (id, text) in &sent {
        // The agent writes its history before the tally.
        let (taken, had, said) = (w.got(text)?.1, w.had(text), said.matches(&format!("<{text}>")).count());
        let answered = all.iter().filter(|e| matches!(&e.body, EventBody::MessageMoved { message, state: MessageState::Answered } if message.to_string() == *id)).count();
        ensure!(had == 1 && taken <= 1 && said <= 1 && answered <= 1 && (answered == 0 || (taken, said) == (1, 1)), "{text}, {:?}: taken up {taken}, in the agent's history {had}, said {said}, answered {answered}", state(&all, id));
    }
    let n = |f: fn(&EventBody) -> bool| all.iter().filter(|e| f(&e.body)).count();
    let started = tally::read(&w.dir.path().join("agent"))?.iter().filter(|g| matches!(g.what, What::Started { .. })).count();
    let died = kills + std::fs::read_dir(w.dir.path().join("agent/crashed")).map_or(0, |d| d.count());
    let runs = n(|e| matches!(e, EventBody::RunStarted { .. }));
    ensure!(started <= runs && runs <= died + 1, "{runs} runs with {started} agents, and {died} died");
    ensure!(runs == n(|e| matches!(e, EventBody::RunEnded { .. })), "a run has no end, or two");
    let asks: Vec<_> = all.iter().filter_map(|e| match &e.body { EventBody::Asked { ask } => Some(&ask.id), _ => None }).collect();
    for ask in asks {
        let (yes, gone) = all.iter().fold((0, 0), |n, e| match &e.body { EventBody::AskAnswered { ask: a, .. } if a == ask => (n.0 + 1, n.1), EventBody::AskGone { ask: a } if a == ask => (n.0, n.1 + 1), _ => n });
        ensure!(yes + gone == 1, "the approval {ask} was answered {yes} times and gone {gone} times");
    }
    ensure!(w.line()?.state == ChatState::Closed, "it is closed, and shows as {:?}", w.line()?.state);
    w.wait("the watcher has it all", |w| Ok(w.seen().last().map(|e| e.seq) == all.last().map(|e| e.seq)))?;
    ensure!(w.seen() == all, "`loaf watch` told something else than the history holds");
    Ok(())
}
