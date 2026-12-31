//! A folder with an engine, its keepers and fake agents, and `loaf` to talk with it. Costs nothing and shows no window.
#![allow(dead_code, reason = "no test file uses all of it")]

use loaf_core::{command::*, event::*, ids::*, plugin::{Env, RunSpec}};
use serde_json::Value;
use std::{io::{BufRead, BufReader, Read}, path::{Path, PathBuf}, process::{Child, Command as Program, ExitStatus, Stdio}, sync::mpsc::{Receiver, RecvTimeoutError, channel}, time::{Duration, Instant}};

// What each system does its own way, under the same names.
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
pub mod system;

/// The number of no program. A keeper that a test plays says that its agent has it.
pub const NOBODY: u32 = i32::MAX as u32;
/// For what comes at once on a quiet PC. Only a failure waits this long, and on a PC at 100% one start of a program can take half a minute.
pub const SOON: Duration = Duration::from_secs(120);
/// For what takes its time: a program that ends by itself, a chat that comes to rest. `loaf` itself waits up to `SOON` for an engine, and then for its answer.
pub const AT_LAST: Duration = Duration::from_secs(400);

/// Built by `cargo test -p loaf-engine`; with `--test` cargo leaves them out, or as they were.
pub fn program(name: &str) -> PathBuf {
    let p = place_of(name);
    assert!(p.is_file(), "{} isn't there: run `cargo build -p loaf-engine --examples`", p.display());
    p
}

fn place_of(name: &str) -> PathBuf { Path::new(env!("CARGO_BIN_EXE_loaf-engine")).with_file_name("examples").join(format!("{name}{}", std::env::consts::EXE_SUFFIX)) }

pub fn is_outside() -> bool { std::env::args().any(|a| a == "outside") }

pub struct World { pub dir: tempfile::TempDir, /** Added to the environment of an engine that is started. */ pub env: Vec<(String, String)>, pipe: String, engine: Option<Child> }

impl World {
    /// With one agent, `fake`, that plays this script, and one folder that is trusted, `shop`.
    pub fn new(talk: Talk, script: Value) -> Self { let mut w = Self::asleep(talk, script); w.start_engine(); w }
    /// The engine isn't started yet, so the history can be prepared.
    pub fn asleep(talk: Talk, script: Value) -> Self {
        if !is_outside() { loaf_keeper::hold_all_for_a_test(); }
        let dir = tempfile::tempdir().unwrap();
        for d in ["data", "agent", "shop"] { std::fs::create_dir(dir.path().join(d)).unwrap(); }
        let script_file = dir.path().join("script.json");
        let dialect = match talk { Talk::Claude => "claude", Talk::Acp => "acp" };
        let args = ["--dialect", dialect, "--dir", dir.path().join("agent").to_str().unwrap(), "--script", script_file.to_str().unwrap()].map(String::from).to_vec();
        let setup = AgentSetup { id: "fake".into(), name: "Fake".into(), talk, program: program("loaf-fake-agent"), args, env: Env::default() };
        let w = Self { dir, pipe: format!("loaf-test-{}", CommandId::new()), env: vec![], engine: None };
        w.script(script);
        let shop = w.dir.path().join("shop");
        w.store().write(|w| { w.save_agent(&setup)?; let p = w.project_for(&shop)?; w.trust(p.id, true) }).unwrap();
        w
    }
    /// For the agents that start from now on.
    pub fn script(&self, script: Value) { std::fs::write(self.dir.path().join("script.json"), script.to_string()).unwrap(); }
    /// For a script with `wait_for`.
    pub fn go(&self, file: &str) { std::fs::write(self.dir.path().join("agent").join(file), "").unwrap(); }
    pub fn setup(&self) -> AgentSetup { self.store().agents().unwrap().into_iter().map(|a| a.setup).find(|s| s.id.0 == "fake").unwrap() }

    /// The history itself. Only while no engine runs.
    pub fn store(&self) -> loaf_store::Store { loaf_store::Store::open(self.db()).unwrap() }
    /// The user trusts this folder, whether it is there or not. Only while no engine runs.
    pub fn trust(&self, folder: &str) { self.store().write(|w| { let p = w.project_for(Path::new(folder))?; w.trust(p.id, true) }).unwrap(); }
    pub fn db(&self) -> PathBuf { self.dir.path().join("data/history.db") }
    /// A chat as an engine leaves it that died before it started the keeper, or (`sent`) before the keeper got the message.
    pub fn half_started(&self, setup: &AgentSetup, text: &str, sent: bool) -> (ChatId, RunId, MessageId) {
        let (chat, run, message, at, shop) = (ChatId::new(), RunId::new(), MessageId::new(), 1, self.dir.path().join("shop"));
        let spec = RunSpec { run, agent: setup.launch(shop.clone()), resume: None, new_session: SessionId(CommandId::new().to_string()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None, home: self.dir.path().into() };
        let mut events = vec![EventBody::MessageAdded { message, text: text.into(), attachments: vec![] }, EventBody::RunStarted { run, resumed: false }];
        if sent { events.push(EventBody::MessageMoved { message, state: MessageState::Sent }); }
        self.store().write(|w| {
            let project = w.project_for(&shop)?.id;
            w.add_chat(&loaf_store::NewChat { id: chat, project, agent: setup.id.clone(), at })?;
            w.add_run(chat, &spec, &self.runs().join(format!("{run}.log")), &format!("loaf-keeper-{run}"), at)?;
            w.add_events(chat, at, events)
        }).unwrap();
        (chat, run, message)
    }
    pub fn runs(&self) -> PathBuf { self.dir.path().join("data/runs") }

    pub fn start_engine(&mut self) { self.start_engine_with(&program("loaf-keeper")); }
    pub fn start_engine_with(&mut self, keeper: &Path) {
        let e = system::hide(Program::new(env!("CARGO_BIN_EXE_loaf-engine")).env("LOAF_DATA", self.dir.path().join("data")).env("LOAF_PIPE", &self.pipe).env("LOAF_KEEPER", keeper)
            // Or it asks the shell of whoever runs the tests for its PATH.
            .env("SHELL", "/usr/bin/false").envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).spawn().unwrap();
        self.engine = Some(e);
    }
    /// Starts another beside the one that runs, and gives that one back.
    pub fn replace_engine(&mut self, keeper: &Path) -> Child { let old = self.engine.take().unwrap(); self.start_engine_with(keeper); old }
    /// The other way round.
    pub fn put_engine(&mut self, engine: Child) -> Child { self.engine.replace(engine).unwrap() }
    /// Until it has ended by itself. `true`: without an error.
    pub fn wait_engine(&mut self) -> bool { ended(&mut self.engine.take().unwrap()).success() }
    /// What `loaf` tells people while it does this, when it gives up early.
    pub fn loaf_says(&self, args: &[&str]) -> String {
        let mut p = Program::new(program("loaf"));
        let mut child = system::hide(p.args(["--wait", "2", "--pipe", &self.pipe]).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())).spawn().unwrap();
        let from = child.stderr.take().unwrap();
        all_of(child, from, AT_LAST).unwrap_or_else(|| panic!("{args:?}: it never ends"))
    }
    pub fn kill_engine(&mut self) { let mut e = self.engine.take().unwrap(); e.kill().unwrap(); e.wait().unwrap(); }

    fn program(&self, args: &[&str]) -> Program { self.program_that_waits("120", args) }
    fn program_that_waits(&self, seconds: &str, args: &[&str]) -> Program {
        let mut p = Program::new(program("loaf"));
        system::hide(p.args(["--json", "--wait", seconds, "--pipe", &self.pipe]).args(args).stdin(Stdio::null()).stderr(Stdio::null()));
        p
    }
    /// What `loaf` prints: one answer.
    pub fn loaf(&self, args: &[&str]) -> Value {
        let text = said(self.program(args), AT_LAST).unwrap_or_else(|| panic!("{args:?}: it never ends, or can't be started"));
        serde_json::from_str(text.lines().last().unwrap_or("null")).unwrap_or_else(|e| panic!("{args:?}: {e}: {text}\n{}", self.log()))
    }
    pub fn start(&self, text: &str) -> String {
        let shop = self.dir.path().join("shop");
        let r = self.loaf(&["start", "fake", text, "--folder", shop.to_str().unwrap()]);
        r["chat"].as_str().unwrap_or_else(|| panic!("{r}\n{}", self.log())).to_string()
    }
    pub fn watch(&self, chat: &str, more: &[&str]) -> Watch {
        let mut child = self.program(&[&["watch", chat], more].concat()).stdout(Stdio::piped()).spawn().unwrap();
        // Read beside the test: a chat of which nothing comes any more must not hold it for good.
        let (out, (tx, lines)) = (BufReader::new(child.stdout.take().unwrap()), channel());
        std::thread::spawn(move || for line in out.lines() { if tx.send(line).is_err() { return; } });
        Watch { child, lines }
    }
    /// All events, once the chat is at rest.
    pub fn at_rest(&self, chat: &str) -> Vec<Event> { events(&self.watch(chat, &["--until-rest"]).all()) }
    pub fn history(&self, chat: &str) -> Vec<Event> { serde_json::from_value(self.loaf(&["history", chat, "--limit", "100000"])["events"].clone()).unwrap() }
    pub fn last_seq(&self, chat: &str) -> u64 { self.loaf(&["history", chat, "--limit", "1"])["events"][0]["seq"].as_u64().unwrap_or(0) }
    pub fn line(&self, chat: &str) -> ChatLine {
        let all: Vec<ChatLine> = serde_json::from_value(self.loaf(&["list"])["chats"].clone()).unwrap();
        all.into_iter().find(|c| c.id.to_string() == chat).unwrap()
    }
    pub fn agent_got(&self) -> Vec<loaf_fake_agent::tally::Got> { loaf_fake_agent::tally::read(&self.dir.path().join("agent")).unwrap() }
    pub fn log(&self) -> String { std::fs::read_to_string(self.dir.path().join("data/engine.log")).unwrap_or_default() }
    pub fn pipe(&self) -> &str { &self.pipe }
}
impl Drop for World {
    fn drop(&mut self) {
        // Whatever failed, here is what the engine knows of it. Nothing in here may fail too: that would end the whole test program.
        if std::thread::panicking() {
            eprintln!("---- the engine's log\n{}", self.log());
            if self.engine.is_some() && place_of("loaf").is_file() {
                let short = Duration::from_secs(60);
                let list = said(self.program_that_waits("20", &["list"]), short).unwrap_or_else(|| "`loaf list` never ends, or can't be started".into());
                eprintln!("---- the chats\n{list}");
                // A failed test leaves no agent behind.
                let list: Value = serde_json::from_str(list.lines().last().unwrap_or_default()).unwrap_or_default();
                for id in list["chats"].as_array().into_iter().flatten().filter_map(|c| c["id"].as_str()) { said(self.program_that_waits("20", &["close", id]), short); }
            }
        }
        if let Some(mut e) = self.engine.take() { e.kill().ok(); e.wait().ok(); }
        // A keeper stays a few seconds after its agent, and its program lies in the folder. One that lets nobody in any more isn't found here, but ends soon.
        for log in std::fs::read_dir(self.runs()).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "log")) {
            if let Some(run) = log.file_stem().and_then(|s| s.to_str()) { system::end_keeper(run); }
        }
        let by = Instant::now() + Duration::from_secs(20);
        while std::fs::remove_dir_all(self.dir.path()).is_err() && Instant::now() < by { std::thread::sleep(Duration::from_millis(20)); }
    }
}

pub struct Watch { child: Child, lines: Receiver<std::io::Result<String>> }
impl Watch {
    /// `None`: it has ended.
    fn next(&mut self, by: Instant) -> Result<Option<FromEngine>, RecvTimeoutError> {
        match self.lines.recv_timeout(by.saturating_duration_since(Instant::now())) {
            Ok(line) => { let line = line.unwrap(); Ok(Some(serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}")))) }
            Err(RecvTimeoutError::Disconnected) => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub fn until(&mut self, mut f: impl FnMut(&FromEngine) -> bool) -> Vec<FromEngine> {
        let (mut all, by) = (vec![], Instant::now() + AT_LAST);
        loop {
            let m = match self.next(by) { Ok(Some(m)) => m, Ok(None) => panic!("it ended after {all:?}"), Err(_) => panic!("it never comes, after {all:?}") };
            let found = f(&m);
            all.push(m);
            if found { return all; }
        }
    }
    /// Until it ends by itself.
    pub fn all(&mut self) -> Vec<FromEngine> {
        let (mut all, by) = (vec![], Instant::now() + AT_LAST);
        loop { match self.next(by) { Ok(Some(m)) => all.push(m), Ok(None) => return all, Err(_) => panic!("the chat never comes to rest, after {all:?}") } }
    }
}
impl Drop for Watch { fn drop(&mut self) { self.child.kill().ok(); self.child.wait().ok(); } }

pub fn events(all: &[FromEngine]) -> Vec<Event> { all.iter().filter_map(|m| match m { FromEngine::Event { event } => Some(event.clone()), _ => None }).collect() }
/// The finished text of the agent.
pub fn text(all: &[Event]) -> String { all.iter().filter_map(|e| match &e.body { EventBody::Text { text, .. } => Some(text.as_str()), _ => None }).collect::<Vec<_>>().join("\n") }
pub fn count(all: &[Event], f: impl Fn(&EventBody) -> bool) -> usize { all.iter().filter(|e| f(&e.body)).count() }
pub fn wait_for(what: &str, mut f: impl FnMut() -> bool) {
    // On a PC that is busy with other things one look can take many seconds. So it gives up only when it has looked often enough too.
    let (began, mut looks) = (Instant::now(), 0);
    while !f() {
        looks += 1;
        let waited = began.elapsed().as_secs();
        assert!(waited < 30 || looks < 200 && waited < 300, "never: {what} ({looks} looks in {waited} s)");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How a program ended by itself. One that doesn't is ended here, and the test has failed.
pub fn ended(child: &mut Child) -> ExitStatus { ended_within(child, AT_LAST).expect("a program never ends") }
/// `None`: it doesn't end, or nobody can tell. Like the two below it never panics: a test that has failed already uses them to clean up.
fn ended_within(child: &mut Child, within: Duration) -> Option<ExitStatus> {
    let by = Instant::now() + within;
    loop {
        let how = child.try_wait();
        if let Ok(Some(how)) = how { return Some(how); }
        if how.is_err() || Instant::now() > by { child.kill().ok(); child.wait().ok(); return None; }
        std::thread::sleep(Duration::from_millis(5));
    }
}
/// All that a program prints until it ends.
pub fn said(mut p: Program, within: Duration) -> Option<String> {
    let mut child = p.stdout(Stdio::piped()).spawn().ok()?;
    let from = child.stdout.take()?;
    all_of(child, from, within)
}
fn all_of(mut child: Child, mut from: impl Read + Send + 'static, within: Duration) -> Option<String> {
    let (tx, text) = channel();
    std::thread::spawn(move || { let mut text = String::new(); tx.send(from.read_to_string(&mut text).map(|_| text)).ok(); });
    ended_within(&mut child, within)?;
    // Longer than a moment only when something it started holds on to its output.
    text.recv_timeout(SOON).ok()?.ok()
}

/// By force, and its agent with it.
pub fn kill_keeper(run: &str) { assert!(system::end_keeper(run), "there is no keeper"); }

/// Connects and says hello. The engine hangs up on whoever says nothing for ten seconds, and on a busy PC a test can stand still that long
/// between the two. Then it tries again, as every real screen does.
pub async fn hello(pipe: &str, watch: Vec<ChatId>) -> (loaf_pipe::Reader, loaf_pipe::Writer) {
    let (hello, by) = (ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch }, Instant::now() + SOON);
    loop {
        let (r, mut w) = loaf_pipe::connect(pipe, SOON).await.unwrap();
        match w.send(&hello).await { Ok(()) => return (r, w), Err(e) => assert!(Instant::now() < by, "the engine always hangs up: {e}") }
    }
}

/// A screen that stays connected, and keeps what it was told.
pub struct Screen { pub r: loaf_pipe::Reader, w: loaf_pipe::Writer, pub told: Vec<FromEngine> }
impl Screen {
    pub async fn new(w: &World, watch: Vec<ChatId>) -> Self {
        let (r, to) = hello(w.pipe(), watch).await;
        Self { r, w: to, told: vec![] }
    }
    pub async fn ask(&mut self, command: Command) -> Result<Reply, Problem> { self.ask_as(CommandId::new(), command).await }
    pub async fn ask_as(&mut self, id: CommandId, command: Command) -> Result<Reply, Problem> {
        self.w.send(&ToEngine::Do { id, command }).await.unwrap();
        loop {
            match tokio::time::timeout(SOON, self.r.next()).await.expect("no answer").unwrap().expect("hung up") {
                FromEngine::Answer { id: of, result } if of == id => return result,
                m => self.told.push(m),
            }
        }
    }
}
