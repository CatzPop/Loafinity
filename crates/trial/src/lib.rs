//! Ends the parts by force at random moments and counts what is left: what was sent, what the agent got, what the history holds.
//!
//! - `world`: an engine with one chat, and what can be seen of it from outside. `procs`: ending and freezing its programs.
//! - Here: the runs side by side, and the plan of a run, which follows from its number.
//!
//! Not there yet: only the engine is ended, and only around sending (board).

pub mod procs;
pub mod world;

use anyhow::{Context, Result, ensure};
use loaf_core::event::*;
use rand::{RngExt, SeedableRng, rngs::StdRng};
use std::{collections::VecDeque, fmt, path::Path, sync::Mutex, time::Duration};
use world::World;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent { Claude, Acp, Grok }

#[derive(Default)]
pub struct Report { pub runs: usize, pub sent: usize, pub failed: Vec<(u64, String)> }
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} runs, {} messages, {} failed", self.runs, self.sent, self.failed.len())?;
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
            match r { Ok(n) => all.sent += n, Err(e) => all.failed.push((seed, format!("{e:#}"))) }
        });
    });
    report.into_inner().unwrap()
}

/// The engine is ended while each message is sent. Gives how many there were.
fn one(programs: &Path, seed: u64) -> Result<usize> {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut w = World::new([Agent::Claude, Agent::Acp, Agent::Grok][(seed % 3) as usize], programs).context("the start")?;
    let mut sent = vec![];
    for n in 0..8 {
        let text = format!("m{n}-{}", ["plain", "half", "tool", "long"][rng.random_range(0..4)]);
        let most = [1_000, 10_000, 100_000, 400_000][rng.random_range(0..4)];
        let wait = Duration::from_micros(rng.random_range(0..most));
        let child = w.spawn(&["send", &w.chat, &text])?;
        std::thread::sleep(wait);
        w.kill_engine()?;
        w.start_engine()?;
        let r = World::answer(child).with_context(|| text.clone())?;
        sent.push((text, r["message"].as_str().with_context(|| format!("not accepted: {r}"))?.to_string()));
    }
    let answered = |all: &[Event], id: &str| all.iter().filter(|e| matches!(&e.body, EventBody::MessageMoved { message, state: MessageState::Answered } if message.to_string() == id)).count();
    w.wait("every message is answered", |w| { let all = w.seen(); Ok(sent.iter().all(|(_, id)| answered(&all, id) > 0)) })?;
    ensure!(w.loaf(&["close", &w.chat])?["kind"] == "ok", "it can't be closed");
    let all = w.history()?;
    ensure!(all.iter().enumerate().all(|(i, e)| e.seq == i as u64 + 1), "the history has gaps");
    let added = all.iter().filter(|e| matches!(e.body, EventBody::MessageAdded { .. })).count();
    ensure!(added == sent.len(), "{} sent, {added} in the history", sent.len());
    let said: String = all.iter().filter_map(|e| match &e.body { EventBody::Text { text, .. } => Some(text.as_str()), _ => None }).collect();
    for (text, id) in &sent {
        let counts = (w.got(text)?, w.had(text), answered(&all, id), said.matches(&format!("<{text}>")).count());
        ensure!(counts == ((1, 1), 1, 1, 1), "{text}: got, taken up, in the agent's history, answered, said: {counts:?}");
    }
    let runs = all.iter().filter(|e| matches!(e.body, EventBody::RunStarted { .. })).count();
    ensure!(runs == 1, "{runs} agents were started, and none died");
    w.wait("the watcher has it all", |w| Ok(w.seen().last().map(|e| e.seq) == all.last().map(|e| e.seq)))?;
    ensure!(w.seen() == all, "`loaf watch` told something else than the history holds");
    Ok(sent.len())
}
