//! Ends the parts by force at random moments and counts what is left: what was sent, what the agent got, what the history holds.
//!
//! - `world`: an engine with one chat, and what can be seen of it from outside. `procs`: ending and freezing its programs.
//! - `check`: whether what is left at the end of a run is right.
//! - Here: the runs side by side, the plan of a run, which follows from its number, and playing it.
//!
//! Tried with faults put in on purpose (2026-12-27). Each of these fails in the short run: a sent message isn't handed over again after a
//! restart; an unclear one is taken for not arrived; one that has gone can be taken back; a line is passed on twice, by the engine and the keeper.
//! Two do no harm alone, because another part guards the same thing, and so no run can show them: the keeper passing a line on twice (the
//! engine reads its log first, and never hands over what is in it; the keeper's own test sees it), and the engine saving a record twice (the
//! store skips what is behind `read_pos`).

mod check;
#[cfg_attr(windows, path = "procs/windows.rs")]
#[cfg_attr(unix, path = "procs/unix.rs")]
pub mod procs;
pub mod world;

use anyhow::{Context, Result, ensure};
use check::{added, cut_off, state};
use loaf_core::{Millis, command::When, event::*, status::ChatState};
use procs::Proc;
use rand::{RngExt, SeedableRng, rngs::StdRng};
use std::{collections::{BTreeMap, VecDeque}, fmt, path::Path, sync::Mutex, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};
use world::World;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent { Claude, Acp, Grok }

#[derive(Default)]
pub struct Report { pub runs: usize, pub sent: usize, /** How often which program was really ended at which spot. */ pub ended: BTreeMap<(Spot, Victim), usize>, /** How far the message was when that happened at random. */ pub reached: BTreeMap<Reached, usize>, pub failed: Vec<(u64, String)> }
impl Report {
    /// What never came up. In a big run nothing may be missing.
    pub fn missing(&self) -> Vec<String> {
        let spots = SPOTS.into_iter().flat_map(|s| s.victims().iter().map(move |v| (s, *v))).filter(|k| !self.ended.contains_key(k)).map(|k| format!("{k:?}"));
        spots.chain(STEPS.into_iter().filter(|r| !self.reached.contains_key(r)).map(|r| format!("{r:?}"))).collect()
    }
}
impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} runs, {} messages, {} failed", self.runs, self.sent, self.failed.len())?;
        self.ended.iter().try_for_each(|((spot, victim), n)| write!(f, "\n{n:5} x {spot:?}: {victim:?}"))?;
        self.reached.iter().try_for_each(|(r, n)| write!(f, "\n{n:5} x a message was {r:?}"))?;
        self.failed.iter().try_for_each(|(seed, why)| write!(f, "\nrun {seed}: {why}"))
    }
}

pub fn run(programs: &Path, seeds: Vec<u64>, jobs: usize) -> Report {
    // Ended from outside it leaves no engine, keeper or agent behind.
    loaf_keeper::hold_all_for_a_test();
    let (left, report) = (Mutex::new(VecDeque::from(seeds)), Mutex::new(Report::default()));
    std::thread::scope(|s| for _ in 0..jobs.max(1) {
        s.spawn(|| loop {
            let Some(seed) = left.lock().unwrap().pop_front() else { return };
            let r = one(programs, seed);
            let mut all = report.lock().unwrap();
            all.runs += 1;
            match r {
                Ok(d) => {
                    all.sent += d.accepted.len() + d.unsure.len();
                    for k in d.ended { *all.ended.entry(k).or_default() += 1; }
                    for k in d.reached { *all.reached.entry(k).or_default() += 1; }
                }
                Err(e) => all.failed.push((seed, format!("{e:#}"))),
            }
        });
    });
    report.into_inner().unwrap()
}

/// Who is ended by force.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Victim { Engine, Keeper, Agent, EngineAndKeeper, EngineAndAgent, /** The `loaf` that asks for it. */ Loaf }

/// When. The first four are at some time around a command, the others exact: held there by freezing the next program in the line, or by what the agent plays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Spot {
    Sending, Stopping, TakingBack, /** A yes or a no. */ Answering,
    /** Saved as sent, not in the keeper's log. */ Saved, /** In the log, and the agent didn't get it. */ Logged, /** Claude got it during a tool, and hasn't taken it up. */ InTool,
    /** In the middle of a block of text. */ InText, /** With an approval open. */ Asking,
}
const SPOTS: [Spot; 9] = [Spot::Sending, Spot::Stopping, Spot::TakingBack, Spot::Answering, Spot::Saved, Spot::Logged, Spot::InTool, Spot::InText, Spot::Asking];
impl Spot {
    fn at_random(self) -> bool { matches!(self, Self::Sending | Self::Stopping | Self::TakingBack | Self::Answering) }
    fn victims(self) -> &'static [Victim] {
        use Victim::*;
        const ALL: [Victim; 6] = [Engine, Keeper, Agent, EngineAndKeeper, EngineAndAgent, Loaf];
        // Only at random is `loaf` still there.
        if self.at_random() { &ALL } else { &ALL[..5] }
    }
}

/// How far a message had come when something was ended while it was being sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Reached { NotSaved, Waiting, Sent, Logged, TakenUp, Answered }
const STEPS: [Reached; 6] = [Reached::NotSaved, Reached::Waiting, Reached::Sent, Reached::Logged, Reached::TakenUp, Reached::Answered];

/// `early`: a stop that doesn't wait until there is something to stop, or a message asked back that has gone to the agent. `aimed`: the time counts from when the message is saved, not from when `loaf` is
/// started: that alone takes longer than most waits.
struct Step { spot: Spot, victim: Victim, text: String, when: When, early: bool, aimed: bool, wait: Duration }

/// Drawn before the run starts: what happens then depends on the timing.
fn plan(agent: Agent, seed: u64) -> Vec<Step> {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut spots = vec![Spot::InText, Spot::Asking, [Spot::Saved, Spot::Logged][rng.random_range(0..2)], [Spot::Stopping, Spot::TakingBack, Spot::Answering][rng.random_range(0..3)], Spot::Sending, Spot::Sending, Spot::Sending, Spot::Sending];
    // The others are sent nothing during a turn.
    if agent == Agent::Claude { spots.push(Spot::InTool); }
    for i in (1..spots.len()).rev() { spots.swap(i, rng.random_range(0..=i)); }
    // An agent that dies before it told its session is a new chat to the fake agent, and would crash there each time. An exact spot begins with a whole turn.
    let known = spots.iter().position(|s| !s.at_random()).unwrap_or(spots.len());
    // In each run one that ends its agent by itself, at one of four steps of the way.
    let dies = spots.iter().enumerate().position(|(n, s)| n > known && *s == Spot::Sending);
    spots.into_iter().enumerate().map(|(n, spot)| {
        let turn = match spot {
            Spot::InText => "half",
            Spot::Asking => "ask",
            Spot::Saved | Spot::Logged | Spot::InTool | Spot::TakingBack => "plain",
            Spot::Sending if dies == Some(n) => ["got", "cut", "kept", "die"][rng.random_range(0..4)],
            Spot::Answering => ["ask", "no"][rng.random_range(0..2)],
            Spot::Stopping => ["hang", "half", "tool", "long", "ask"][rng.random_range(0..5)],
            Spot::Sending => ["plain", "half", "tool", "long", "ask", "no", "hang", "got", "cut", "kept", "die"][rng.random_range(0..if n > known { 11 } else { 7 })],
        };
        let most = [1_000, 10_000, 100_000, 400_000][rng.random_range(0..4)];
        let victim = spot.victims()[rng.random_range(0..spot.victims().len())];
        let when = if spot == Spot::Sending { [When::Soon, When::Soon, When::After, When::Now][rng.random_range(0..4)] } else { When::Soon };
        let early = rng.random_range(0..4) < if spot == Spot::TakingBack { 2 } else { 1 };
        let turn = if early && spot == Spot::TakingBack { "tool" } else { turn };
        // Longer than what fits in the pipe of a frozen keeper: an engine that is ended then leaves half a line, and the next one must hand it over again.
        let more = if spot == Spot::Saved && rng.random_range(0..4) > 0 { "x".repeat(300_000) } else { String::new() };
        Step { spot, victim, text: format!("m{n}-{turn}{more}"), when, early, aimed: rng.random_range(0..2) == 0, wait: Duration::from_micros(rng.random_range(0..most)) }
    }).collect()
}

/// What was done in a run.
#[derive(Default)]
pub(crate) struct Done {
    /// Text and id of the messages the engine said it has.
    accepted: Vec<(String, String)>,
    /// `loaf` was ended before it said anything.
    unsure: Vec<String>,
    /// The messages asked back, and what the engine said, if it could.
    back: Vec<(String, Option<bool>)>,
    stops: usize,
    /// Messages that break into a turn.
    nows: usize,
    /// Agents that were ended by force, and how many of them by ending their keeper.
    kills: usize,
    keepers: usize,
    /// What was being sent when something was ended.
    sending: Vec<(String, Millis)>,
    reached: Vec<Reached>,
    ended: Vec<(Spot, Victim)>,
}

fn one(programs: &Path, seed: u64) -> Result<Done> {
    let agent = [Agent::Claude, Agent::Acp, Agent::Grok][(seed % 3) as usize];
    let mut w = World::new(agent, programs).context("the start")?;
    let mut d = Done::default();
    let r = play(&mut w, plan(agent, seed), &mut d);
    // What happened is in its folder.
    w.keep = r.is_err();
    r.with_context(|| format!("{agent:?}, see {}", w.dir.path().display()))?;
    Ok(d)
}

fn now() -> Millis { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis) }

/// The keeper or the agent that is to be ended. To find it takes long beside a message on its way.
fn find(w: &World, victim: Victim) -> Option<Proc> {
    use Victim::*;
    match victim { Keeper | EngineAndKeeper => w.keeper(), Agent | EngineAndAgent => w.agent_program(), Engine | Loaf => None }
}

/// Ends them. `held`: the one it is about, if it was found before; a frozen one can't be asked who it is. Gives when that was. `None`: there was nothing
/// to end any more.
fn end(w: &mut World, victim: Victim, held: Option<&Proc>, d: &mut Done) -> Result<Option<Millis>> {
    use Victim::*;
    let keeper = matches!(victim, Keeper | EngineAndKeeper);
    let found = if held.is_none() { find(w, victim) } else { None };
    let other = held.or(found.as_ref());
    // A keeper stays a while when its agent has ended. Ending it then costs no agent.
    let over = w.over();
    let when = now();
    if matches!(victim, Engine | EngineAndKeeper | EngineAndAgent) { w.kill_engine()?; }
    if matches!(victim, Engine) { return Ok(Some(when)); }
    let killed = other.is_some_and(Proc::kill);
    if killed && !over { d.kills += 1; d.keepers += usize::from(keeper); }
    if let Some(k) = other.filter(|_| keeper) {
        // Nobody would ever end an agent without a keeper.
        k.wait();
        let there = now();
        let until = Instant::now() + Duration::from_secs(5);
        while let Some(left) = k.left(there) {
            if Instant::now() > until { left.kill(); anyhow::bail!("an agent outlived its keeper"); }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok((killed && !(keeper && over)).then_some(when))
}

fn play(w: &mut World, plan: Vec<Step>, d: &mut Done) -> Result<()> {
    for (n, s) in plan.into_iter().enumerate() {
        let at = |what: &str| format!("{what} of {:.40} ({:?}, {:?})", s.text, s.spot, s.victim);
        // One that has nothing to do. A message that is only sent comes into whatever is left of the steps before it.
        if s.spot != Spot::Sending { finish(w, d).with_context(|| at("before the sending"))?; }
        let killed = if s.spot.at_random() { around(w, &s, n, d) } else { exactly(w, &s, n, d) }.with_context(|| at("the end"))?;
        if killed { d.ended.push((s.spot, s.victim)); }
    }
    finish(w, d)?;
    ensure!(w.loaf(&["close", &w.chat])?["kind"] == "ok", "it can't be closed");
    check::check(w, d)
}

fn send(w: &World, text: &str, how: &[&str], d: &mut Done) -> Result<String> {
    let r = w.send(text, how)?;
    let id = r["message"].as_str().with_context(|| format!("not accepted: {r}"))?.to_string();
    d.accepted.push((text.into(), id.clone()));
    Ok(id)
}
fn begun(w: &World, id: &str) -> Result<()> { w.wait("its turn begins", |w| Ok(!matches!(state(&w.history()?, id), None | Some(MessageState::Waiting | MessageState::Sent)))) }
fn yes_or_no(ask: &Ask) -> &'static str { if check::is_no(ask) { "--deny" } else { "--allow" } }

/// Some time around a command. Gives whether the one to be ended was still there.
fn around(w: &mut World, s: &Step, n: usize, d: &mut Done) -> Result<bool> {
    let chat = w.chat.clone();
    let how = match s.when { When::Soon => &[][..], When::After => &["--after-turn"], When::Now => &["--now"] };
    let ask;
    let command = match s.spot {
        Spot::Stopping => {
            let id = send(w, &s.text, &[], d)?;
            if !s.early { begun(w, &id)?; }
            d.stops += 1;
            vec!["stop", &chat]
        }
        Spot::TakingBack => {
            let id = if s.early { let id = send(w, &s.text, &[], d)?; begun(w, &id)?; id } else {
                let hold = send(w, &format!("h{n}-wait"), &[], d)?;
                begun(w, &hold)?;
                send(w, &s.text, &["--after-turn"], d)?
            };
            d.back.push((id, None));
            vec!["take-back", &chat, &d.back.last().context("no message")?.0]
        }
        Spot::Answering => {
            send(w, &s.text, &[], d)?;
            w.wait("it asks", |w| Ok(!w.line()?.asks.is_empty()))?;
            ask = w.line()?.asks.into_iter().next().context("no approval")?;
            vec!["answer", &chat, &ask.id.0, yes_or_no(&ask)]
        }
        _ => [&["send", &chat, &s.text][..], how].concat(),
    };
    let before = (w.newest(), find(w, s.victim));
    let mut child = w.spawn(&command)?;
    if s.aimed && s.spot == Spot::Sending {
        while child.try_wait()?.is_none() && !w.watcher_saw(&s.text) { std::thread::sleep(Duration::from_micros(200)); }
    }
    std::thread::sleep(s.wait);
    let killed = if s.victim == Victim::Loaf { let there = child.try_wait()?.is_none().then(now); child.kill()?; there } else {
        // Another agent may have begun since.
        let same = before.1.as_ref().filter(|p| p.is_there() && w.newest() == before.0);
        end(w, s.victim, same, d)?
    };
    if let Some(when) = killed.filter(|_| s.spot == Spot::Sending) { d.sending.push((s.text.clone(), when)); }
    let killed = killed.is_some();
    w.start_engine()?;
    let Some(said) = World::said(child)? else {
        ensure!(killed && s.victim == Victim::Loaf, "loaf said nothing");
        if s.spot == Spot::Sending { d.unsure.push(s.text.clone()); d.nows += usize::from(s.when == When::Now); }
        return Ok(true);
    };
    match s.spot {
        // Plain ACP can't.
        Spot::Sending => if World::done(&said, if w.agent == Agent::Acp && s.when == When::Now { &["cannot_do"] } else { &[] })? {
            d.accepted.push((s.text.clone(), said["message"].as_str().with_context(|| format!("not accepted: {said}"))?.into()));
            d.nows += usize::from(s.when == When::Now);
        },
        Spot::Stopping => { World::done(&said, &["nothing is running yet"])?; }
        Spot::TakingBack => { let ok = World::done(&said, &["has gone to the agent already", "settle it instead"])?; if let Some(b) = d.back.last_mut() { b.1 = Some(ok); } }
        _ => { World::done(&said, GONE)?; }
    }
    Ok(killed)
}
/// A question that isn't open any more.
const GONE: &[&str] = &["ask_gone", "already_answered", "no open question"];

/// When the message is at one step of its way. Gives whether it was still there at the end.
fn exactly(w: &mut World, s: &Step, n: usize, d: &mut Done) -> Result<bool> {
    // An agent that is there and has nothing to do, or only this tool.
    if s.spot == Spot::InTool { let id = send(w, &format!("r{n}-wait"), &[], d)?; begun(w, &id)?; } else { send(w, &format!("r{n}-plain"), &[], d)?; finish(w, d)?; }
    let frozen = match s.spot { Spot::Saved => Some(w.keeper().context("no keeper")?.freeze()), Spot::Logged => Some(w.agent_program().context("no agent")?.freeze()), _ => None };
    let id = send(w, &s.text, &[], d)?;
    w.wait("the spot", |w| Ok(match s.spot {
        Spot::Saved => state(&w.history()?, &id) == Some(MessageState::Sent),
        Spot::Logged => w.logged(&s.text),
        Spot::InTool => w.got(&s.text)?.0 > 0,
        Spot::InText => w.in_log(|l| l.contains(&format!("begun:{}", s.text))),
        _ => !w.line()?.asks.is_empty(),
    }))?;
    let mut there = true;
    match s.spot {
        Spot::Saved => ensure!(!w.logged(&s.text), "a frozen keeper wrote"),
        Spot::Logged => ensure!(w.got(&s.text)? == (0, 0), "a frozen agent got something"),
        // On a busy PC the tool may be over by now.
        Spot::InTool => there = w.got(&s.text)?.1 == 0,
        Spot::Asking => ensure!(w.line()?.state == ChatState::YourTurn, "not shown as your turn: the approval"),
        _ => {}
    }
    let held = frozen.as_ref().filter(|_| matches!((s.spot, s.victim), (Spot::Saved, Victim::Keeper | Victim::EngineAndKeeper) | (Spot::Logged, Victim::Agent | Victim::EngineAndAgent)));
    ensure!(end(w, s.victim, held, d)?.is_some(), "there was nobody to end");
    drop(frozen);
    w.start_engine()?;
    Ok(there)
}

/// The user does what is left to do, until every message is answered, cut off or left.
fn finish(w: &World, d: &mut Done) -> Result<()> {
    let mut stopped: Option<Instant> = None;
    w.wait("every message is done", |w| {
        let (line, all) = (w.line()?, w.history()?);
        // Newer than the line: what is unclear in both was so all the time.
        let sent = added(&all);
        let (mut open, mut stuck, mut hangs) = (false, false, false);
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
                Some(MessageState::TakenUp) => { open = true; hangs |= text.ends_with("-hang") && w.in_log(|l| l.contains(&format!("<{text}>"))); }
                _ => (open, stuck) = (true, true),
            }
        }
        for a in &line.asks { w.try_loaf(&["answer", &w.chat, &a.id.0, yes_or_no(a)], GONE)?; }
        // Not again at once: it would stop the next turn.
        if hangs && stopped.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            d.stops += 1;
            stopped = w.try_loaf(&["stop", &w.chat], &["nothing is running yet"])?.then(Instant::now);
        }
        if stuck && !line.running { w.loaf(&["resume", &w.chat])?; }
        if open { std::thread::sleep(Duration::from_millis(20)); }
        Ok(!open)
    })
}
