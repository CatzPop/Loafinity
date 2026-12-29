//! A folder with an engine, its keepers and fake agents, and `loaf` to talk with it. Costs nothing and shows no window.
#![allow(dead_code, reason = "no test file uses all of it")]

use loaf_core::{command::*, event::*, ids::*, plugin::{Env, RunSpec}};
use serde_json::Value;
use std::{io::{BufRead, BufReader}, os::windows::{io::AsRawHandle, process::CommandExt}, path::{Path, PathBuf}, process::{Child, ChildStdout, Command as Program, Stdio}, time::{Duration, Instant}};
use windows_sys::Win32::{Foundation::{CloseHandle, ERROR_PIPE_BUSY}, System::{Pipes::GetNamedPipeServerProcessId, Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject}}};

const NO_WINDOW: u32 = 0x0800_0000;
/// For what comes at once on a quiet PC. Only a failure waits this long, and on a PC at 100% one start of a program can take half a minute.
pub const SOON: Duration = Duration::from_secs(120);

/// Built by `cargo test -p loaf-engine`; with `--test` cargo leaves them out, or as they were.
pub fn program(name: &str) -> PathBuf {
    let p = Path::new(env!("CARGO_BIN_EXE_loaf-engine")).with_file_name("examples").join(format!("{name}.exe"));
    assert!(p.is_file(), "{} isn't there: run `cargo build -p loaf-engine --examples`", p.display());
    p
}

pub fn is_outside() -> bool { std::env::args().any(|a| a == "outside") }
/// Runs one test again as a child of the desktop, where an engine and its keepers are in no job, as for a user. `false`: this is that run. The same as in
/// `crates/keeper/tests/keeper.rs`.
pub fn again_outside_of_cargo(test: &str) -> bool {
    use windows_sys::Win32::{Foundation::WAIT_OBJECT_0, System::Threading::*, UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId}};
    if is_outside() { return false; }
    let line = format!("\"{}\" --exact {test} --skip outside", std::env::current_exe().unwrap().display());
    let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        let desktop = OpenProcess(PROCESS_CREATE_PROCESS, 0, pid);
        assert!(!desktop.is_null(), "this test needs a desktop");
        let mut size = 0;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        let mut list = vec![0usize; size.div_ceil(size_of::<usize>())];
        let mut start: STARTUPINFOEXW = std::mem::zeroed();
        start.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        start.lpAttributeList = list.as_mut_ptr().cast();
        assert!(InitializeProcThreadAttributeList(start.lpAttributeList, 1, 0, &mut size) != 0);
        assert!(UpdateProcThreadAttribute(start.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, (&raw const desktop).cast(), size_of_val(&desktop), std::ptr::null_mut(), std::ptr::null()) != 0);
        let mut p: PROCESS_INFORMATION = std::mem::zeroed();
        let done = CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT, std::ptr::null(), std::ptr::null(), &start.StartupInfo, &mut p);
        assert!(done != 0, "{}", std::io::Error::last_os_error());
        let mut code = 1;
        if WaitForSingleObject(p.hProcess, 300_000) == WAIT_OBJECT_0 { GetExitCodeProcess(p.hProcess, &mut code); } else { TerminateProcess(p.hProcess, 1); }
        for h in [p.hThread, p.hProcess, desktop] { CloseHandle(h); }
        assert_eq!(code, 0, "it failed outside of cargo; to see why, start {} {test} from a terminal", std::env::current_exe().unwrap().display());
    }
    true
}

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
        let e = Program::new(env!("CARGO_BIN_EXE_loaf-engine")).env("LOAF_DATA", self.dir.path().join("data")).env("LOAF_PIPE", &self.pipe).env("LOAF_KEEPER", keeper).envs(self.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW).spawn().unwrap();
        self.engine = Some(e);
    }
    /// Starts another beside the one that runs, and gives that one back.
    pub fn replace_engine(&mut self, keeper: &Path) -> Child { let old = self.engine.take().unwrap(); self.start_engine_with(keeper); old }
    /// The other way round.
    pub fn put_engine(&mut self, engine: Child) -> Child { self.engine.replace(engine).unwrap() }
    /// Until it has ended by itself. `true`: without an error.
    pub fn wait_engine(&mut self) -> bool { self.engine.take().unwrap().wait().unwrap().success() }
    /// What `loaf` tells people while it does this, when it gives up early.
    pub fn loaf_says(&self, args: &[&str]) -> String {
        let out = Program::new(program("loaf")).args(["--wait", "2", "--pipe", &self.pipe]).args(args).stdin(Stdio::null()).creation_flags(NO_WINDOW).output().unwrap();
        String::from_utf8(out.stderr).unwrap()
    }
    pub fn kill_engine(&mut self) { let mut e = self.engine.take().unwrap(); e.kill().unwrap(); e.wait().unwrap(); }

    fn program(&self, args: &[&str]) -> Program {
        let mut p = Program::new(program("loaf"));
        p.args(["--json", "--wait", "120", "--pipe", &self.pipe]).args(args).stdin(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW);
        p
    }
    /// What `loaf` prints: one answer.
    pub fn loaf(&self, args: &[&str]) -> Value {
        let out = self.program(args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        serde_json::from_str(text.lines().last().unwrap_or("null")).unwrap_or_else(|e| panic!("{args:?}: {e}: {text}\n{}", self.log()))
    }
    pub fn start(&self, text: &str) -> String {
        let shop = self.dir.path().join("shop");
        let r = self.loaf(&["start", "fake", text, "--folder", shop.to_str().unwrap()]);
        r["chat"].as_str().unwrap_or_else(|| panic!("{r}\n{}", self.log())).to_string()
    }
    pub fn watch(&self, chat: &str, more: &[&str]) -> Watch {
        let mut child = self.program(&[&["watch", chat], more].concat()).stdout(Stdio::piped()).spawn().unwrap();
        Watch { out: BufReader::new(child.stdout.take().unwrap()), child }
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
        // A failed test leaves no agent behind.
        if std::thread::panicking() && self.engine.is_some() {
            for c in self.loaf(&["list"])["chats"].as_array().into_iter().flatten() { self.program(&["close", c["id"].as_str().unwrap()]).output().ok(); }
        }
        if let Some(mut e) = self.engine.take() { e.kill().ok(); e.wait().ok(); }
        // A keeper stays a few seconds after its agent, and its program lies in the folder.
        for log in std::fs::read_dir(self.runs()).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "log")) {
            if let Some(run) = log.file_stem().and_then(|s| s.to_str()) { end_keeper(run); }
        }
        for _ in 0..100 { if std::fs::remove_dir_all(self.dir.path()).is_ok() { return; } std::thread::sleep(Duration::from_millis(20)); }
    }
}

pub struct Watch { child: Child, out: BufReader<ChildStdout> }
impl Watch {
    pub fn next(&mut self) -> Option<FromEngine> {
        let mut line = String::new();
        (self.out.read_line(&mut line).unwrap() > 0).then(|| serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}")))
    }
    pub fn until(&mut self, mut f: impl FnMut(&FromEngine) -> bool) -> Vec<FromEngine> {
        let mut all = vec![];
        loop {
            let m = self.next().unwrap_or_else(|| panic!("it ended after {all:?}"));
            let found = f(&m);
            all.push(m);
            if found { return all; }
        }
    }
    pub fn all(&mut self) -> Vec<FromEngine> { std::iter::from_fn(|| self.next()).collect() }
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

/// By force, and its agent with it.
pub fn kill_keeper(run: &str) { assert!(end_keeper(run), "there is no keeper"); }
/// Until it is gone. `false`: it wasn't there, or this test plays it itself.
fn end_keeper(run: &str) -> bool {
    let mut tries = 0;
    let pipe = loop {
        match std::fs::File::options().read(true).write(true).open(format!(r"\\.\pipe\loaf-keeper-{run}")) {
            Ok(p) => break p,
            // Somebody else is just being let in: it is there.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.cast_signed()) && tries < 1000 => { tries += 1; std::thread::sleep(Duration::from_millis(1)); }
            Err(_) => return false,
        }
    };
    let mut pid = 0;
    unsafe {
        if GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) == 0 || pid == std::process::id() { return false; }
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() { return false; }
        let ended = TerminateProcess(h, 1) != 0;
        WaitForSingleObject(h, 5000);
        CloseHandle(h);
        ended
    }
}

/// A screen that stays connected, and keeps what it was told.
pub struct Screen { pub r: loaf_pipe::Reader, w: loaf_pipe::Writer, pub told: Vec<FromEngine> }
impl Screen {
    pub async fn new(w: &World, watch: Vec<ChatId>) -> Self {
        let (r, mut to) = loaf_pipe::connect(w.pipe(), SOON).await.unwrap();
        to.send(&ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch }).await.unwrap();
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
