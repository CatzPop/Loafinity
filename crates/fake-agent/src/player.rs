//! Plays the script: hears what comes in, also in the middle of a turn, and tells the dialect what happens. It knows no dialect.

use crate::{options::Options, out, script::*, tally::{Tally, What}};
use anyhow::Result;
use serde_json::Value;
use std::{collections::{BTreeMap, HashSet, VecDeque}, fs::OpenOptions, io::BufRead, path::PathBuf, process::exit, sync::mpsc::{Receiver, RecvTimeoutError, channel}, time::{Duration, Instant}};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind { Text, Thinking }

/// When a message that comes during a turn wants to be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How { InTurn, AfterTurn, Now }

#[derive(Clone, Debug)]
pub struct Msg { pub id: Option<String>, pub text: String, pub images: usize, pub how: How, /** What the answer to it must carry. */ pub request: Value }

#[derive(Clone, Debug)]
pub struct Reply { pub allow: bool, pub always: bool, pub reason: Option<String>, pub said: Value }

pub enum Input { /** The dialect dealt with it. */ Done, Bad, Message(Msg), Answer { to: String, reply: Reply }, Stop }

/// Why a turn ended.
#[derive(Clone, Debug)]
pub enum End { Finished, Stopped, /** A message broke in. */ BrokenInto, Denied, Failed(Fail) }

/// What stops the steps before the last one: only the rest of this message's own, or the whole turn.
enum Cut { Rest, End(End) }

/// One way of talking.
pub trait Talk {
    const DIALECT: Dialect;
    fn session(&self) -> Option<String>;
    fn read(&mut self, line: &Value, in_turn: bool) -> Input;
    /// A message came in and will be read. `waiting`: all that wait now, this one too.
    fn queued(&mut self, m: &Msg, waiting: &VecDeque<Msg>);
    fn refuse(&mut self, m: &Msg);
    /// `joined`: into the running turn. `half`: only a part of the line, for a crash.
    fn remember(&mut self, m: &Msg, joined: bool, half: bool);
    fn begin(&mut self, m: &Msg, waiting: &VecDeque<Msg>, tokens: Tokens);
    fn joined(&mut self, m: &Msg);
    /// More text; a new block if none of this kind is open.
    fn piece(&mut self, kind: Kind, piece: &str);
    fn end_block(&mut self);
    /// `asks`: `ask` comes next.
    fn tool(&mut self, t: &Tool, asks: bool);
    /// May it run? Gives what the answer is for.
    fn ask(&mut self, t: &Tool) -> String;
    fn question(&mut self, q: &Question) -> String;
    fn request(&mut self, method: &str, params: &Value) -> String;
    fn answered(&mut self, to: &str, reply: &Reply);
    fn tool_ended(&mut self, t: &Tool, denied: Option<&Reply>);
    fn limits(&mut self, now: &BTreeMap<String, f64>);
    fn end(&mut self, end: &End, waiting: &VecDeque<Msg>);
}

struct Player<T> {
    talk: T,
    script: Script,
    tally: Tally,
    dir: PathBuf,
    lines: Receiver<String>,
    /// Nobody can say anything any more.
    closed: bool,
    waiting: VecDeque<Msg>,
    in_turn: bool,
    /// The steps after a turn play. A stop ends them too; what waits then still gets its turn.
    after: bool,
    /// What it waits for an answer to, and the answer.
    open: Option<String>,
    reply: Option<Reply>,
    always: HashSet<String>,
    /// The message the texts are filled in with.
    now: Msg,
    /// The steps of messages that joined the turn.
    extra: VecDeque<(Msg, Vec<Step>)>,
}

pub fn play<T: Talk>(talk: T, script: Script, o: &Options) -> Result<()> {
    let (tell, lines) = channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        let mut line = vec![];
        while matches!(input.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            let text = String::from_utf8_lossy(&line).trim().to_owned();
            line.clear();
            if !text.is_empty() && tell.send(text).is_err() { break }
        }
    });
    let mut tally = Tally::open(&o.dir)?;
    tally.add(talk.session().as_deref(), What::Started { args: o.all.clone() });
    let nothing = Msg { id: None, text: String::new(), images: 0, how: How::InTurn, request: Value::Null };
    let mut p = Player { talk, script, tally, dir: o.dir.clone(), lines, closed: false, waiting: VecDeque::new(), in_turn: false, after: false, open: None, reply: None, always: HashSet::new(), now: nothing, extra: VecDeque::new() };
    loop {
        if let Some(m) = p.waiting.pop_front() { p.turn(m) } else if p.closed { return Ok(()) } else { _ = p.hear(None); }
    }
}

impl<T: Talk> Player<T> {
    fn note(&mut self, what: What) { self.tally.add(self.talk.session().as_deref(), what) }

    /// The next line, if one comes in this time (`None`: however long it takes). Whether one came.
    fn hear(&mut self, wait: Option<Duration>) -> Result<bool, Cut> {
        let got = match wait {
            _ if self.closed => Err(RecvTimeoutError::Disconnected),
            Some(d) => self.lines.recv_timeout(d),
            None => self.lines.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let line = match got {
            Ok(l) => l,
            Err(RecvTimeoutError::Timeout) => return Ok(false),
            // It works on without a listener, at the same pace.
            Err(RecvTimeoutError::Disconnected) => { self.closed = true; std::thread::sleep(wait.unwrap_or_default()); return Ok(false) }
        };
        let input = serde_json::from_str(&line).map_or(Input::Bad, |v| self.talk.read(&v, self.in_turn));
        match input {
            Input::Done => {}
            Input::Bad => self.note(What::Bad { line }),
            Input::Stop => { self.note(What::Stop); if self.in_turn || self.after { return Err(Cut::End(End::Stopped)) } }
            Input::Answer { to, reply } => {
                let open = self.reply.is_none() && self.open.as_deref() == Some(&to);
                self.note(What::Answer { to: to.clone(), open, said: reply.said.clone() });
                if open { self.talk.answered(&to, &reply); self.reply = Some(reply); }
            }
            Input::Message(m) => {
                self.note(What::Message { id: m.id.clone(), text: m.text.clone(), images: m.images });
                self.crash_on_arrival(&m, Arrival::Got);
                if self.in_turn && self.script.busy(T::DIALECT) == Busy::Refuse {
                    self.talk.refuse(&m);
                    self.note(What::Refused { id: m.id, text: m.text });
                } else if self.in_turn && m.how == How::Now {
                    self.waiting.push_front(m.clone());
                    self.talk.queued(&m, &self.waiting);
                    return Err(Cut::End(End::BrokenInto));
                } else {
                    self.waiting.push_back(m.clone());
                    self.talk.queued(&m, &self.waiting);
                }
            }
        }
        Ok(true)
    }

    /// Waits this long, and hears all that came in by then. Also with 0.
    fn wait(&mut self, ms: u64) -> Result<(), Cut> {
        let end = Instant::now() + Duration::from_millis(ms);
        while self.hear(Some(end.saturating_duration_since(Instant::now())))? {}
        Ok(())
    }

    fn turn(&mut self, m: Msg) {
        let turn = self.script.turn_for(&m.text);
        self.take_up(&m, false);
        self.in_turn = true;
        self.now = m.clone();
        self.talk.begin(&m, &self.waiting, turn.tokens);
        // An ACP agent that wants a sign-in has no chat, so it never gets here.
        let mut r = if self.script.signed_out { Err(Cut::End(End::Failed(Fail { reason: "Please run /login".into(), why: Why::SignIn }))) } else { self.steps(&turn.steps) };
        while !matches!(r, Err(Cut::End(_))) && let Some((m, steps)) = self.extra.pop_front() {
            self.now = m;
            r = self.steps(&steps);
        }
        self.extra.clear();
        (self.open, self.reply, self.in_turn) = (None, None, false);
        let end = match r { Ok(()) | Err(Cut::Rest) => End::Finished, Err(Cut::End(e)) => e };
        self.talk.end(&end, &self.waiting);
        (self.now, self.after) = (m, true);
        _ = self.steps(&turn.after);
        self.after = false;
    }

    /// The agent starts on a message: first in its own history, then in the tally.
    fn take_up(&mut self, m: &Msg, joined: bool) {
        if self.script.turn_for(&m.text).crash_at == Some(Arrival::HalfHistory) && self.first_time(self.script.turn_for(&m.text).nr) { self.talk.remember(m, joined, true); exit(1) }
        self.talk.remember(m, joined, false);
        self.note(What::TakenUp { id: m.id.clone(), text: m.text.clone() });
        self.crash_on_arrival(m, Arrival::History);
    }

    /// Messages that came during the turn and may join it.
    fn let_join(&mut self) {
        if self.script.busy(T::DIALECT) != Busy::Join { return }
        while let Some(i) = self.waiting.iter().position(|m| m.how == How::InTurn) {
            let Some(m) = self.waiting.remove(i) else { return };
            self.take_up(&m, true);
            self.talk.joined(&m);
            let steps = self.script.turn_for(&m.text).steps;
            self.extra.push_back((m, steps));
        }
    }

    fn fill(&self, text: &str) -> String { text.replace("{id}", self.now.id.as_deref().unwrap_or("")).replace("{text}", &self.now.text) }

    /// It listens before each piece and not after the last one: the next step does that, if it isn't a deaf one.
    fn say(&mut self, kind: Kind, text: &str) -> Result<(), Cut> {
        for piece in text.split_inclusive(char::is_whitespace) { self.wait(self.script.every_ms)?; self.talk.piece(kind, piece); }
        Ok(())
    }

    fn steps(&mut self, steps: &[Step]) -> Result<(), Cut> { for s in steps { self.step(s)? } Ok(()) }

    fn step(&mut self, step: &Step) -> Result<(), Cut> {
        // What came in before this step counts before it. Not for a deaf one: a stop sent on seeing its last word would sometimes still be heard.
        if !matches!(step, Step::Hang(Hang::Deaf)) { self.wait(0)?; }
        match step {
            Step::Text(t) => { self.say(Kind::Text, &self.fill(t))?; self.talk.end_block(); }
            Step::HalfText(t) => self.say(Kind::Text, &self.fill(t))?,
            Step::Think(t) => { self.say(Kind::Thinking, &self.fill(t))?; self.talk.end_block(); }
            Step::Count(c) => for n in c.from..=c.to {
                self.wait(self.script.every_ms)?;
                let last = n == c.to || c.per_block.is_some_and(|b| (n - c.from + 1).is_multiple_of(b));
                self.talk.piece(Kind::Text, &if last { n.to_string() } else { format!("{n}\n") });
                if last { self.talk.end_block(); }
            },
            Step::Tool(t) => return self.tool(t),
            Step::Question(q) => { let to = self.talk.question(q); let reply = self.answer_to(to, &[])?; self.talk.tool_ended(&Tool::default(), (!reply.allow).then_some(&reply)); self.let_join(); }
            Step::Request { method, params } => { let to = self.talk.request(method, params); self.answer_to(to, &[])?; }
            Step::Limits(l) => self.talk.limits(l),
            Step::Raw(Value::String(line)) => out::say_raw(&format!("{line}\n")),
            Step::Raw(v) => out::say(v),
            Step::Stderr(t) => eprintln!("{t}"),
            Step::WaitMs(ms) => self.wait(*ms)?,
            Step::WaitFor(file) => {
                let (file, began) = (self.dir.join(file), Instant::now());
                while !file.exists() { if began.elapsed() > Duration::from_secs(600) { exit(5) } self.wait(20)?; }
            }
            Step::Hang(Hang::Quiet) => loop { if self.closed { exit(0) } self.hear(None)?; },
            Step::Hang(Hang::Deaf) => { std::thread::sleep(Duration::from_secs(600)); exit(5) }
            Step::Crash(c) => if c.every_time || self.first_time(c.nr) {
                if c.half_line { out::say_raw(r#"{"type":"half a li"#); }
                exit(c.code)
            },
            Step::Fail(f) => return Err(Cut::End(End::Failed(f.clone()))),
        }
        Ok(())
    }

    fn tool(&mut self, t: &Tool) -> Result<(), Cut> {
        let asks = t.ask && !self.always.contains(&t.name);
        self.talk.tool(t, asks);
        if asks {
            let to = self.talk.ask(t);
            let reply = self.answer_to(to, &t.while_asked)?;
            if reply.always { self.always.insert(t.name.clone()); }
            if !reply.allow {
                self.talk.tool_ended(t, Some(&reply));
                // Seen with Grok: a no ends its turn. Claude goes on.
                if self.script.grok { return Err(Cut::End(End::Denied)) }
                self.let_join();
                if t.if_denied.is_empty() { return Ok(()) }
                self.steps(&t.if_denied)?;
                return Err(Cut::Rest);
            }
        }
        self.steps(&t.while_running)?;
        self.talk.tool_ended(t, None);
        self.let_join();
        Ok(())
    }

    fn answer_to(&mut self, to: String, meanwhile: &[Step]) -> Result<Reply, Cut> {
        self.open = Some(to);
        self.reply = None;
        self.steps(meanwhile)?;
        loop {
            if let Some(r) = self.reply.take() { self.open = None; return Ok(r) }
            // Nobody will ever answer.
            if self.closed { exit(0) }
            self.hear(None)?;
        }
    }

    fn crash_on_arrival(&mut self, m: &Msg, at: Arrival) {
        let turn = self.script.turn_for(&m.text);
        if turn.crash_at == Some(at) && self.first_time(turn.nr) { exit(1) }
    }

    /// Whether this spot of the script comes up for the first time in this chat. Kept in a file: the next process must know.
    fn first_time(&self, nr: usize) -> bool {
        let dir = self.dir.join("crashed");
        let made = std::fs::create_dir_all(&dir).and_then(|()| OpenOptions::new().write(true).create_new(true).open(dir.join(format!("{}-{nr}", self.talk.session().unwrap_or_default()))));
        match made {
            Ok(_) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => { eprintln!("loaf-fake-agent: can't note the crash: {e}"); exit(4) }
        }
    }
}
