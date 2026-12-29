//! One engine with one chat, and what can be seen of them from outside.

use crate::{Agent, procs::{self, Proc}};
use anyhow::{Context, Result, bail, ensure};
use loaf_core::{command::*, event::*, ids::*, keeper::{Record, Said}, plugin::Env};
use loaf_fake_agent::tally::{self, What};
use loaf_keeper::log::Reader;
use loaf_store::Store;
use serde_json::{Value, json};
use std::{fs::File, io::{BufRead, BufReader, Write}, path::{Path, PathBuf}, process::{Child, Command as Program, Stdio}, sync::{Arc, Mutex}, time::{Duration, Instant}};

pub struct World { pub dir: tempfile::TempDir, /** Its folder stays, for whoever looks into a failure. */ pub keep: bool, pub agent: Agent, programs: PathBuf, pipe: String, engine: Option<Child>, pub chat: String, watch: Option<Child>, pub seen: Arc<Mutex<Vec<Event>>> }

/// What the agent plays. A message names its turn: `m7-half`.
fn script(agent: Agent) -> Value {
    let end = json!({ "text": "<{text}>" });
    let tool = |more: Value| { let mut t = json!({ "name": "Bash", "input": { "command": "echo hi" }, "output": "hi" }); for (k, v) in more.as_object().into_iter().flatten() { t[k] = v.clone(); } json!({ "tool": t }) };
    let mut all = json!({ "grok": agent == Agent::Grok, "turns": [
        { "when": "-half", "do": [{ "half_text": "begun:{text} " }, { "wait_ms": 150 }, end] },
        { "when": "-ask", "do": [tool(json!({ "ask": true, "if_denied": [end] })), end] },
        { "when": "-no", "do": [tool(json!({ "input": { "command": "echo no" }, "ask": true, "if_denied": [end] })), end] },
        { "when": "-wait", "do": [tool(json!({ "while_running": [{ "wait_ms": 700 }] })), end] },
        { "when": "-tool", "do": [tool(json!({ "while_running": [{ "wait_ms": 250 }] })), end] },
        { "when": "-long", "do": [{ "think": "let me see" }, { "count": { "to": 200, "per_block": 50 } }, tool(json!({})), end] },
        { "when": "-hang", "do": [end, { "hang": "quiet" }] },
        { "when": "-got", "crash_at": "got", "do": [end] }, { "when": "-cut", "crash_at": "half_history", "do": [end] }, { "when": "-kept", "crash_at": "history", "do": [end] },
        { "when": "-die", "do": [{ "half_text": "begun:{text} " }, { "crash": { "half_line": true } }, end] },
        { "when": "", "do": [end] }] });
    if agent != Agent::Grok { all.as_object_mut().map(|o| o.remove("grok")); }
    all
}

impl World {
    pub fn new(agent: Agent, programs: &Path) -> Result<Self> {
        let dir = tempfile::tempdir()?;
        for d in ["data", "agent", "shop"] { std::fs::create_dir(dir.path().join(d))?; }
        std::fs::write(dir.path().join("script.json"), script(agent).to_string())?;
        let (talk, dialect) = if agent == Agent::Claude { (Talk::Claude, "claude") } else { (Talk::Acp, "acp") };
        let at = |p: &str| dir.path().join(p).display().to_string();
        let args = ["--dialect", dialect, "--dir", &at("agent"), "--script", &at("script.json")].map(String::from).to_vec();
        // Else the engine looks for Claude's history in the real folder of the user.
        let env = Env([("CLAUDE_CONFIG_DIR".into(), at("agent/home/.claude"))].into());
        let setup = AgentSetup { id: "fake".into(), name: "Fake".into(), talk, program: program(programs, "trial-agent"), args, env };
        Store::open(dir.path().join("data/history.db"))?.write(|w| { w.save_agent(&setup)?; let p = w.project_for(&dir.path().join("shop"))?; w.trust(p.id, true) })?;
        let mut w = Self { dir, keep: false, agent, programs: programs.into(), pipe: format!("loaf-trial-{}", CommandId::new()), engine: None, chat: String::new(), watch: None, seen: Arc::default() };
        w.start_engine()?;
        let r = w.loaf(&["start", "fake", "--folder", &w.dir.path().join("shop").display().to_string()])?;
        w.chat = r["chat"].as_str().with_context(|| format!("no chat: {r}"))?.into();
        w.start_watch()?;
        Ok(w)
    }

    fn program(&self, name: &str) -> Program {
        let mut p = Program::new(program(&self.programs, name));
        procs::hide(p.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()));
        p
    }
    pub fn start_engine(&mut self) -> Result<()> {
        if self.engine.is_some() { return Ok(()); }
        let e = self.program("trial-engine").env("LOAF_DATA", self.dir.path().join("data")).env("LOAF_PIPE", &self.pipe).env("LOAF_KEEPER", program(&self.programs, "trial-keeper"))
            // Or on Mac and Linux it asks the shell of whoever runs this for its PATH.
            .env("SHELL", "/usr/bin/false").spawn()?;
        self.engine = Some(e);
        Ok(())
    }
    pub fn kill_engine(&mut self) -> Result<()> {
        let Some(mut e) = self.engine.take() else { return Ok(()) };
        if let Some(code) = e.try_wait()? { bail!("the engine ended by itself: {code}"); }
        e.kill()?;
        e.wait()?;
        Ok(())
    }
    fn loaf_program(&self, args: &[&str]) -> Program { let mut p = self.program("trial-loaf"); p.args(["--json", "--wait", "60", "--pipe", &self.pipe]).args(args).stdout(Stdio::piped()); p }
    pub fn spawn(&self, args: &[&str]) -> Result<Child> { Ok(self.loaf_program(args).spawn()?) }
    /// The text comes in as input: it may be longer than Windows takes in a command.
    pub fn send(&self, text: &str, how: &[&str]) -> Result<Value> {
        let mut child = self.loaf_program(&[&["send", &self.chat, "-"], how].concat()).stdin(Stdio::piped()).spawn()?;
        child.stdin.take().context("no input")?.write_all(text.as_bytes())?;
        let v = Self::said(child)?.context("send: loaf said nothing")?;
        Self::done(&v, &[]).context("send")?;
        Ok(v)
    }
    /// What it said, also a refusal. `None`: nothing, because it was ended before that.
    pub fn said(child: Child) -> Result<Option<Value>> {
        let out = String::from_utf8(child.wait_with_output()?.stdout)?;
        // Ended by force it may leave half a line.
        out.split_inclusive('\n').rfind(|l| l.ends_with('\n')).map(|l| serde_json::from_str(l).with_context(|| format!("loaf said {out:?}"))).transpose()
    }
    /// Whether it was done. `false`: refused for one of these reasons. Any other is a failure.
    pub fn done(v: &Value, unless: &[&str]) -> Result<bool> {
        let done = !matches!(v["kind"].as_str(), None | Some("error" | "problem"));
        ensure!(done || unless.iter().any(|u| v.to_string().contains(u)), "loaf failed: {v}");
        Ok(done)
    }
    pub fn try_loaf(&self, args: &[&str], unless: &[&str]) -> Result<bool> {
        let v = Self::said(self.spawn(args)?)?.with_context(|| format!("{args:?}: loaf said nothing"))?;
        Self::done(&v, unless).with_context(|| format!("{args:?}"))
    }
    pub fn loaf(&self, args: &[&str]) -> Result<Value> {
        let v = Self::said(self.spawn(args)?)?.with_context(|| format!("{args:?}: loaf said nothing"))?;
        Self::done(&v, &[]).with_context(|| format!("{args:?}"))?;
        Ok(v)
    }

    /// A `loaf watch` that stays. Killed and started again it goes on where it was.
    pub fn start_watch(&mut self) -> Result<()> {
        self.kill_watch();
        let after = self.seen().last().map_or(0, |e| e.seq).to_string();
        let mut child = self.spawn(&["watch", &self.chat, "--after", &after])?;
        let (out, seen) = (child.stdout.take().context("no output")?, self.seen.clone());
        std::thread::spawn(move || for l in BufReader::new(out).lines().map_while(Result::ok) {
            if let Ok(FromEngine::Event { event }) = serde_json::from_str(&l) { let mut s = seen.lock().unwrap(); if s.last().is_none_or(|e| e.seq != event.seq) { s.push(event); } }
        });
        self.watch = Some(child);
        Ok(())
    }
    pub fn kill_watch(&mut self) { if let Some(mut c) = self.watch.take() { c.kill().ok(); c.wait().ok(); std::thread::sleep(Duration::from_millis(20)); } }
    /// Whether this message is in the history. `loaf watch` tells it at once.
    pub fn watcher_saw(&self, text: &str) -> bool { self.seen.lock().unwrap().iter().rev().any(|e| matches!(&e.body, EventBody::MessageAdded { text: t, .. } if t == text)) }
    pub fn seen(&self) -> Vec<Event> { self.seen.lock().unwrap().clone() }

    /// Only when no engine runs.
    pub fn store(&self) -> Result<Store> { Ok(Store::open(self.dir.path().join("data/history.db"))?) }
    pub fn history(&self) -> Result<Vec<Event>> { Ok(serde_json::from_value(self.loaf(&["history", &self.chat, "--limit", "100000"])?["events"].take())?) }
    pub fn line(&self) -> Result<ChatLine> {
        let all: Vec<ChatLine> = serde_json::from_value(self.loaf(&["list"])?["chats"].take())?;
        all.into_iter().find(|c| c.id.to_string() == self.chat).context("the chat is not in the list")
    }

    fn logs(&self) -> Vec<PathBuf> { std::fs::read_dir(self.dir.path().join("data/runs")).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "log")).collect() }
    // The keeper and the agent of the newest run. Ids of runs count up with the time.
    pub fn newest(&self) -> Option<PathBuf> { self.logs().into_iter().max() }
    pub fn keeper(&self) -> Option<Proc> { Proc::keeper(&self.newest()?) }
    pub fn agent_program(&self) -> Option<Proc> { agent_of(&self.newest()?) }
    /// Whether the newest agent had ended, as far as its keeper wrote.
    pub fn over(&self) -> bool { self.newest().and_then(|p| records(&p).ok()).is_some_and(|r| matches!(r.last(), Some(Record { what: Said::Ended { .. } | Said::CouldNotStart { .. }, .. }))) }

    /// Whether a line for the agent with this text is in a keeper's log.
    pub fn logged(&self, text: &str) -> bool { self.in_log(|l| l.contains(r#""kind":"out""#) && l.contains(text)) }
    pub fn in_log(&self, f: impl Fn(&str) -> bool) -> bool { self.newest().and_then(|p| File::open(p).ok()).is_some_and(|f2| BufReader::new(f2).lines().map_while(Result::ok).any(|l| f(&l))) }
    /// How often the agent got it, and how often it began with it.
    pub fn got(&self, text: &str) -> Result<(usize, usize)> {
        let all = tally::read(&self.dir.path().join("agent"))?;
        let n = |f: fn(&What) -> Option<&String>| all.iter().filter(|g| f(&g.what).is_some_and(|t| t == text)).count();
        Ok((n(|w| match w { What::Message { text, .. } => Some(text), _ => None }), n(|w| match w { What::TakenUp { text, .. } => Some(text), _ => None })))
    }
    /// How often it is in the agent's own history. That is written before the tally, so an agent ended between the two has it only here.
    pub fn had(&self, text: &str) -> usize {
        fn files(d: &Path, all: &mut Vec<PathBuf>) { for e in std::fs::read_dir(d).into_iter().flatten().flatten() { let p = e.path(); if p.is_dir() { files(&p, all) } else { all.push(p) } } }
        let mut all = vec![];
        for d in ["agent/home", "agent/chats"] { files(&self.dir.path().join(d), &mut all); }
        all.iter().filter_map(|p| std::fs::read_to_string(p).ok()).flat_map(|t| t.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).collect::<Vec<_>>())
            .filter(|v| v["message"]["content"] == text && v["type"] == "user" || v["attachment"]["prompt"] == text || v["kind"] == "user" && v["text"] == text).count()
    }

    pub fn wait(&self, what: &str, mut f: impl FnMut(&Self) -> Result<bool>) -> Result<()> {
        // On a PC that is busy with other things one look can take a minute. So it gives up only when it has looked often enough too.
        let (began, mut looks) = (Instant::now(), 0);
        while !f(self)? {
            looks += 1;
            let waited = began.elapsed().as_secs();
            ensure!(waited < 60 || looks < 200 && waited < 600, "never: {what} ({looks} looks in {waited} s)");
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}
impl Drop for World {
    fn drop(&mut self) {
        self.kill_watch();
        // First, or it would start another agent.
        if let Some(mut e) = self.engine.take() { e.kill().ok(); e.wait().ok(); }
        // Also after a failure no agent stays behind. A keeper stays a while after its agent, and its program is in the folder.
        for log in self.logs() {
            let (keeper, agent) = (Proc::keeper(&log), agent_of(&log));
            for p in keeper.iter().chain(&agent) { p.kill(); }
            for p in keeper.iter().chain(&agent) { p.wait(); }
        }
        if self.keep { return self.dir.disable_cleanup(true); }
        // A virus scanner may still look at what is new.
        for _ in 0..100 { if std::fs::remove_dir_all(self.dir.path()).is_ok() { return; } std::thread::sleep(Duration::from_millis(20)); }
        eprintln!("{} can't be removed", self.dir.path().display());
    }
}

fn program(folder: &Path, name: &str) -> PathBuf { folder.join(format!("{name}{}", std::env::consts::EXE_SUFFIX)) }
fn agent_of(log: &Path) -> Option<Proc> {
    match Reader::open(log, 1).ok()?.next().ok()?? { Record { what: Said::Started { pid }, at, .. } => Proc::agent(log, pid, at), _ => None }
}
/// All of a keeper's log.
pub fn records(log: &Path) -> Result<Vec<Record>> {
    let (mut from, mut all) = (Reader::open(log, 1)?, vec![]);
    while let Some(r) = from.next()? { all.push(r); }
    Ok(all)
}
