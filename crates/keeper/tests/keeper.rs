//! Real keepers with real agents. The agents, engines and terminals are this test program itself, started again with `PLAY` set.

use loaf_core::{ids::*, keeper::*, plugin::{Env, Launch}};
use loaf_keeper::{Program, Together, left_running, log::Reader as LogReader, place, start, why_not_started};
use std::{collections::BTreeMap, env, fs, io::{BufRead, Write}, os::windows::{io::AsRawHandle, process::CommandExt}, path::{Path, PathBuf}, process::{Child, Command, Stdio}, sync::{Arc, atomic::{AtomicBool, Ordering::SeqCst}}, time::{Duration, Instant}};
use windows_sys::Win32::{Foundation::*, System::{Console::*, JobObjects::*, Threading::*}, UI::WindowsAndMessaging::*};

/// Only a failure waits this long. On a PC that is busy with other things a program can take many seconds to start.
const SOON: Duration = Duration::from_secs(60);

// ---- what this program plays when it is started again ----

fn play(part: &str) -> Command {
    let mut c = Command::new(env::current_exe().unwrap());
    c.args(["--exact", "played_part", "--nocapture", "--test-threads=1"]).env("PLAY", part).creation_flags(CREATE_NO_WINDOW);
    c
}
fn var(name: &str) -> String { env::var(name).unwrap() }
fn say(line: impl std::fmt::Display) { let mut o = std::io::stdout().lock(); writeln!(o, "{line}").unwrap(); o.flush().unwrap(); }

/// Does nothing in a normal test run.
#[test]
fn played_part() {
    let Ok(part) = env::var("PLAY") else { return };
    // The test program has begun a line of its own by now.
    say("");
    let lines = || std::io::stdin().lines().map_while(Result::ok);
    match part.as_str() {
        // Counts until it is told to stop, and says how far it came.
        "count" => {
            let told = Arc::new(AtomicBool::new(false));
            let hears = told.clone();
            std::thread::spawn(move || if lines().any(|l| l == "go") { hears.store(true, SeqCst) });
            let mut i = 0;
            while i % 100 != 0 || !told.load(SeqCst) {
                i += 1;
                say(i);
                if i % 10 == 0 { std::thread::sleep(Duration::from_millis(10)); }
            }
            say(format!("last {i}"));
        }
        "echo" => {
            eprintln!("a complaint");
            for l in lines() { say(format!("got {l}")); }
            std::process::exit(7);
        }
        // Starts something that starts something, and never ends by itself.
        "tree" => { let mut c = play("leaf").stdin(Stdio::null()).spawn().unwrap(); say(format!("pid {}", c.id())); c.wait().unwrap(); }
        "leaf" => std::thread::sleep(Duration::from_secs(600)),
        // Takes so many megabytes in pieces and keeps them, or as many as it gets.
        "eat" => {
            let mut all: Vec<Vec<u8>> = vec![];
            say("ready");
            for l in lines() {
                let Some(n) = l.strip_prefix("eat ") else { say(format!("got {l}")); continue };
                let (n, mut got) = (n.parse::<usize>().unwrap(), 0);
                while got < n {
                    let mut piece = Vec::new();
                    if piece.try_reserve_exact(4 << 20).is_err() { break; }
                    all.push(piece);
                    got += 4;
                }
                say(format!("ate {got}"));
            }
        }
        // Says what it was started with.
        "args" => {
            for a in env::args().skip_while(|a| a != "--").skip(1) { say(format!("arg {a:?}")); }
            say(format!("env {:?} {:?}", var("LOAF_TEST"), var("USERDOMAIN")));
            say(format!("in {}", env::current_dir().unwrap().display()));
        }
        // Ends itself, but leaves something behind that holds its output open.
        "leaves" => { let c = play("leaf").spawn().unwrap(); say(format!("pid {}", c.id())); std::process::exit(0); }
        // Stops what it runs with Ctrl+C, and isn't stopped by it itself.
        "ctrl-c" => {
            unsafe extern "system" fn not_me(_: u32) -> i32 { 1 }
            let mut c = play("leaf").creation_flags(0).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
            // Its first line: before it runs, Ctrl+C doesn't reach it.
            let mut says = std::io::BufReader::new(c.stdout.take().unwrap());
            says.read_line(&mut String::new()).unwrap();
            unsafe { SetConsoleCtrlHandler(Some(not_me), 1); GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0); }
            say(if wait(|| c.try_wait().unwrap().is_some()) { "stopped" } else { "still runs" });
        }
        // Whether a console of ours can be seen, also of something started without any care.
        "window" => {
            let seen = unsafe { let w = GetConsoleWindow(); !w.is_null() && IsWindowVisible(w) != 0 };
            say(format!("seen {seen}"));
            if env::var("DEEPER").is_err() { play("window").creation_flags(0).env("DEEPER", "1").status().unwrap(); }
        }
        "terminal" => {
            // Not before the test has put it where it belongs.
            lines().next();
            let _inner = env::var("JOBS").is_ok().then(|| { let j = Job::new(JOB_OBJECT_LIMIT_BREAKAWAY_OK); assert!(unsafe { AssignProcessToJobObject(j.0, GetCurrentProcess()) } != 0); j });
            let together = Together { name: var("TOGETHER"), memory: 1 << 30, engine: env::var("ENGINE").unwrap_or_else(|_| Together::new(".".as_ref(), 0).engine) };
            let s = Program { path: var("KEEPER").into(), together: Some(together) }.start(var("SPEC").as_ref()).unwrap();
            fs::write(var("OUT"), format!("{} {}", s.pid, s.free)).unwrap();
            match var("THEN").as_str() {
                "ctrl-c" => unsafe { GenerateConsoleCtrlEvent(CTRL_C_EVENT, 0); GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, 0); },
                "exit" => std::process::exit(0),
                _ => {}
            }
            std::thread::sleep(Duration::from_secs(600));
        }
        "engine" => tokio::runtime::Runtime::new().unwrap().block_on(engine()),
        other => panic!("{other}"),
    }
    std::process::exit(0);
}

/// Writes down each record as the engine will do with its database: what came, and where it is, in one step.
async fn engine() {
    let book = PathBuf::from(var("OUT"));
    let old = fs::read_to_string(&book).unwrap_or_default();
    let whole = old.rfind('\n').map_or(0, |i| i + 1);
    let mut f = fs::OpenOptions::new().write(true).create(true).truncate(false).open(&book).unwrap();
    f.set_len(whole as u64).unwrap();
    std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0)).unwrap();
    let have = old[..whole].lines().last().map_or(0, |l| l.split(' ').next().unwrap().parse::<u64>().unwrap());
    let (mut r, mut w) = loaf_pipe::connect(&var("PIPE"), SOON).await.unwrap();
    w.send(&ToKeeper::Hello { protocol: PROTOCOL }).await.unwrap();
    w.send(&ToKeeper::ReadFrom { pos: have + 1 }).await.unwrap();
    // Sent by every engine; only the first may arrive.
    w.send(&ToKeeper::Deliver { id: "early".into(), line: "early".into() }).await.unwrap();
    // The last one ends it, and only once it has caught up: a keeper doesn't stay long after its agent.
    let mut go = env::var_os("GO").is_some();
    let mut last = 0;
    while let Ok(Some(m)) = r.next::<FromKeeper>().await {
        if let FromKeeper::Hello { last: l, .. } = m { last = l; }
        if let FromKeeper::Record { record } = m {
            if go && record.pos >= last { w.send(&ToKeeper::Deliver { id: "go".into(), line: "go".into() }).await.unwrap(); go = false; }
            let what = match record.what { Said::In { line, .. } => line, Said::Out { id, .. } => format!("out {id}"), Said::Ended { .. } => "ended".into(), _ => "-".into() };
            f.write_all(format!("{} {what}\n", record.pos).as_bytes()).unwrap();
        }
    }
}

// ---- help ----

struct Run { dir: tempfile::TempDir, spec: KeeperSpec, /** `None`: not started, or gone already. */ keeper: Option<Proc> }

fn prepare(part: &str) -> Run {
    hold_all();
    let dir = tempfile::tempdir().unwrap();
    let c = play(part);
    let launch = Launch { program: c.get_program().into(), args: c.get_args().map(|a| a.to_str().unwrap().into()).collect(), env: Env(BTreeMap::from([("PLAY".into(), part.into())])), cwd: dir.path().into() };
    let spec = KeeperSpec { run: RunId::new(), chat: ChatId::new(), launch, log: dir.path().join("logs").join("run.log"), pipe: format!("loaf-test-{}", uuid::Uuid::new_v4()) };
    Run { dir, spec, keeper: None }
}

/// Else keepers and agents would stay when this program is ended from outside. Not in a run outside of cargo: there keepers go free.
fn hold_all() { if !is_outside() { loaf_keeper::hold_all_for_a_test(); } }
fn is_outside() -> bool { env::args().any(|a| a == "outside") }

fn keeper() -> &'static Path { env!("CARGO_BIN_EXE_loaf-keeper").as_ref() }

impl Run {
    fn file(&self) -> PathBuf { let f = self.dir.path().join("spec.json"); fs::write(&f, serde_json::to_vec(&self.spec).unwrap()).unwrap(); f }
    fn start(mut self) -> Self { self.keeper = Proc::open(start(keeper(), &self.file()).unwrap().pid); self }
    fn start_with(mut self, t: &Together) -> Self {
        let p = Program { path: keeper().into(), together: Some(t.clone()) };
        self.keeper = Proc::open(p.start(&self.file()).unwrap().pid);
        self
    }
    /// A terminal that starts it, and waits for a line before that.
    fn terminal(&self, t: &Together) -> Command {
        let mut c = play("terminal");
        c.env("KEEPER", keeper()).env("SPEC", self.file()).env("OUT", self.told()).env("THEN", "wait").env("TOGETHER", &t.name).stdin(Stdio::piped());
        c
    }
    fn told(&self) -> PathBuf { self.dir.path().join("pid") }
    /// Lets the terminal begin. `true`: it says that the keeper is free.
    fn go(&mut self, terminal: &mut Child) -> bool {
        terminal.stdin.take();
        let mut text = String::new();
        assert!(wait(|| { text = fs::read_to_string(self.told()).unwrap_or_default(); text.contains(' ') }), "no keeper was started");
        let (pid, free) = text.split_once(' ').unwrap();
        self.keeper = Proc::open(pid.parse().unwrap());
        free == "true"
    }
    /// From the first record on.
    async fn read(&self) -> Line { let mut l = self.connect().await; l.send(ToKeeper::ReadFrom { pos: 1 }).await; l }
    fn agent(&self) -> Proc { match self.log().first() { Some(Said::Started { pid }) => Proc::open(*pid).expect("the agent is gone"), other => panic!("{other:?}") } }
    fn keeper(&self) -> &Proc { self.keeper.as_ref().expect("the keeper is gone") }
    fn is_gone(&self) -> bool { self.keeper.as_ref().is_none_or(Proc::is_gone) }
    async fn connect(&self) -> Line {
        let (r, mut w) = loaf_pipe::connect(&self.spec.pipe, SOON).await.unwrap();
        w.send(&ToKeeper::Hello { protocol: PROTOCOL }).await.unwrap();
        let mut l = Line { r, w };
        match l.next().await { Some(FromKeeper::Hello { protocol: PROTOCOL, run, .. }) if run == self.spec.run => l, other => panic!("{other:?}") }
    }
    fn log(&self) -> Vec<Said> {
        let mut r = LogReader::open(&self.spec.log, 1).unwrap();
        std::iter::from_fn(|| r.next().unwrap()).map(|r| r.what).collect()
    }
}
/// Whatever a test did, nothing of it stays. The agent ends a moment after its keeper, and its folder can't go before that.
impl Drop for Run {
    fn drop(&mut self) {
        if let Some(k) = &self.keeper { k.kill(); k.is_gone(); }
        for _ in 0..100 { if fs::remove_dir_all(self.dir.path()).is_ok() { return; } std::thread::sleep(Duration::from_millis(20)); }
    }
}

struct Line { r: loaf_pipe::Reader, w: loaf_pipe::Writer }
impl Line {
    async fn next(&mut self) -> Option<FromKeeper> { tokio::time::timeout(SOON, self.r.next()).await.expect("the keeper says nothing").unwrap() }
    async fn send(&mut self, m: ToKeeper) { self.w.send(&m).await.unwrap(); }
    async fn deliver(&mut self, id: &str, line: &str) { self.send(ToKeeper::Deliver { id: id.into(), line: line.into() }).await; }
    /// The next message that isn't a record.
    async fn answer(&mut self) -> FromKeeper { loop { match self.next().await.unwrap() { FromKeeper::Record { .. } => {} m => return m } } }
    async fn line(&mut self, begin: &str) -> String {
        loop { if let FromKeeper::Record { record: Record { what: Said::In { line, .. }, .. } } = self.next().await.expect("the keeper went away") && line.starts_with(begin) { return line; } }
    }
    async fn until_ended(&mut self) -> (Option<i32>, bool) {
        loop { if let FromKeeper::Record { record: Record { what: Said::Ended { code, asked }, .. } } = self.next().await.expect("the keeper went away") { return (code, asked); } }
    }
}

/// A program. Windows gives out the number of one that has ended again, but not while this is open.
struct Proc { pid: u32, handle: HANDLE }
impl Proc {
    /// `None`: it is gone.
    fn open(pid: u32) -> Option<Self> {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        (!handle.is_null()).then_some(Self { pid, handle }).filter(Self::alive)
    }
    fn alive(&self) -> bool { unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT } }
    fn kill(&self) { unsafe { TerminateProcess(self.handle, 1) }; }
    /// Waits for it.
    fn is_gone(&self) -> bool { wait(|| !self.alive()) }
    /// In ten millionths of a second.
    fn began(&self) -> u64 {
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [began, ended, kernel, user] = &mut t;
        assert!(unsafe { GetProcessTimes(self.handle, began, ended, kernel, user) } != 0);
        u64::from(began.dwHighDateTime) << 32 | u64::from(began.dwLowDateTime)
    }
    /// What it started and still runs. A program whose parent has ended keeps that number for good, and this one may have got the number since: one that is
    /// older isn't meant.
    fn children(&self) -> Vec<Self> {
        use windows_sys::Win32::System::Diagnostics::ToolHelp::*;
        let mut found = vec![];
        unsafe {
            let all = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            assert_ne!(all, INVALID_HANDLE_VALUE);
            let mut e: PROCESSENTRY32W = std::mem::zeroed();
            e.dwSize = size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(all, &mut e);
            while more != 0 {
                if e.th32ParentProcessID == self.pid && let Some(p) = Self::open(e.th32ProcessID).filter(|p| p.began() >= self.began()) { found.push(p); }
                more = Process32NextW(all, &mut e);
            }
            CloseHandle(all);
        }
        found
    }
}
impl Drop for Proc { fn drop(&mut self) { unsafe { CloseHandle(self.handle) }; } }
fn wait(mut done: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while !done() { if t.elapsed() > SOON { return false; } std::thread::sleep(Duration::from_millis(10)); }
    true
}

// ---- the tests ----

/// Also one that hasn't taken its first step yet: nobody would ever end it.
#[test]
fn a_keeper_that_dies_while_it_starts_leaves_no_agent() {
    for i in 0..60 {
        let r = prepare("echo").start();
        let keeper = r.keeper();
        // Sooner than its first record is read: the agent is there before that.
        let t = Instant::now();
        while keeper.children().is_empty() { assert!(t.elapsed() < SOON, "try {i}: it starts no agent"); }
        std::thread::sleep(Duration::from_micros(i % 6 * 100));
        keeper.kill();
        assert!(keeper.is_gone());
        // Windows takes a moment to end what is in the job.
        for agent in keeper.children() { if !agent.is_gone() { agent.kill(); panic!("try {i}: an agent without a keeper: {}, {} ms younger", agent.pid, (agent.began() - keeper.began()) / 10_000); } }
    }
}

/// Risk 1 of the design.
#[tokio::test(flavor = "multi_thread")]
async fn a_hundred_engines_ended_by_force_and_nothing_lost_or_doubled() {
    let run = prepare("count").start();
    let book = run.dir.path().join("book");
    let engine = || { let mut c = play("engine"); c.env("PIPE", &run.spec.pipe).env("OUT", &book).stdout(Stdio::null()).stderr(Stdio::null()); c };
    let size = || fs::metadata(&book).map_or(0, |m| m.len());
    let mut wrote_something = 0;
    for i in 0..100u64 {
        let before = size();
        let mut e = engine().spawn().unwrap();
        // At different moments: some before they are connected, most in the middle of writing.
        let t = Instant::now();
        if i % 5 != 0 { while size() == before && t.elapsed() < SOON { tokio::time::sleep(Duration::from_millis(1)).await; } }
        tokio::time::sleep(Duration::from_millis(i % 7)).await;
        e.kill().unwrap();
        e.wait().unwrap();
        wrote_something += u32::from(size() > before);
    }
    assert!(wrote_something >= 50, "only {wrote_something} engines got to work, so this proves little");
    let mut e = engine().env("GO", "1").spawn().unwrap();
    assert!(wait(|| fs::read_to_string(&book).is_ok_and(|b| b.ends_with(" ended\n"))), "the last engine doesn't get to the end");
    e.kill().unwrap();
    e.wait().unwrap();
    let book = fs::read_to_string(&book).unwrap();
    let lines: Vec<_> = book.lines().map(|l| l.split_once(' ').unwrap()).collect();
    assert_eq!(lines.iter().map(|l| l.0.parse().unwrap()).collect::<Vec<u64>>(), (1..=lines.len() as u64).collect::<Vec<_>>());
    let last = lines.iter().find_map(|l| l.1.strip_prefix("last ")).expect("the last line is lost").parse().unwrap();
    assert_eq!(lines.iter().filter_map(|l| l.1.parse().ok()).collect::<Vec<u32>>(), (1..=last).collect::<Vec<_>>());
    assert_eq!(lines.iter().filter(|l| l.1 == "out early").count(), 1);
}

/// Risk 3 of the design: whoever started the engine goes, the keeper stays.
#[tokio::test(flavor = "multi_thread")]
async fn lives_on_when_what_started_it_is_closed() {
    if again_outside_of_cargo("lives_on_when_what_started_it_is_closed") { return; }
    // A terminal gets Ctrl+C and Ctrl+Break and is closed; another program ends with all it holds in a job; and the one that logs in just ends.
    for (then, in_job, flags) in [("ctrl-c", false, CREATE_NO_WINDOW), ("wait", true, CREATE_NO_WINDOW), ("exit", false, DETACHED_PROCESS)] {
        let mut run = prepare("echo");
        let t = Together::new(run.dir.path(), 1 << 30);
        let job = Job::new(JOB_OBJECT_LIMIT_BREAKAWAY_OK);
        // Its output is a pipe: it must close with the terminal, and not stay open in the keeper's hands.
        let mut terminal = run.terminal(&t).env("THEN", then).creation_flags(flags | CREATE_NEW_PROCESS_GROUP).stdout(Stdio::piped()).spawn().unwrap();
        if in_job { job.take(&terminal); }
        assert!(run.go(&mut terminal), "{then}: the place where this test runs lets no program go free");
        let mut line = run.connect().await;
        drop(job);
        if !in_job { terminal.kill().ok(); }
        terminal.wait().unwrap();
        let output = terminal.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { std::io::BufReader::new(output).lines().count(); tx.send(()).ok(); });
        assert!(rx.recv_timeout(SOON).is_ok(), "{then}: the keeper holds on to the terminal's output");
        tokio::time::sleep(Duration::from_millis(300)).await;
        line.send(ToKeeper::ReadFrom { pos: 1 }).await;
        line.deliver("a", "still there").await;
        assert_eq!(line.line("got").await, "got still there", "{then}");
    }
}

/// Cargo and `hold_all` hold what they start in a job that lets nothing go, so nothing in there can show what a keeper does elsewhere. This runs one
/// test again as a child of the desktop, which is in no job. `false`: this is that run.
fn again_outside_of_cargo(test: &str) -> bool {
    if is_outside() { return false; }
    hold_all();
    let line = format!("\"{}\" --exact {test} --skip outside", env::current_exe().unwrap().display());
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
        assert!(UpdateProcThreadAttribute(start.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize, (&raw const desktop).cast(), size_of::<HANDLE>(), std::ptr::null_mut(), std::ptr::null()) != 0);
        let mut p: PROCESS_INFORMATION = std::mem::zeroed();
        let done = CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT, std::ptr::null(), std::ptr::null(), &start.StartupInfo, &mut p);
        assert!(done != 0, "{}", std::io::Error::last_os_error());
        let mut code = 1;
        if WaitForSingleObject(p.hProcess, 180_000) == WAIT_OBJECT_0 { GetExitCodeProcess(p.hProcess, &mut code); } else { TerminateProcess(p.hProcess, 1); }
        for h in [p.hThread, p.hProcess, desktop] { CloseHandle(h); }
        assert_eq!(code, 0, "it failed outside of cargo; to see why, start {} {test} from a terminal", env::current_exe().unwrap().display());
    }
    true
}

/// A job that lets nothing go, and in it one that does. It must not say "free" then.
#[tokio::test(flavor = "multi_thread")]
async fn tells_when_it_is_not_free() {
    if again_outside_of_cargo("tells_when_it_is_not_free") { return; }
    let mut run = prepare("echo");
    let (t, outer) = (Together::new(run.dir.path(), 1 << 30), Job::new(0));
    let mut terminal = run.terminal(&t).env("JOBS", "1").spawn().unwrap();
    outer.take(&terminal);
    assert!(!run.go(&mut terminal));
    drop(outer);
    assert!(run.is_gone(), "it was free after all");
    terminal.wait().unwrap();
}

/// Whoever makes a shared job in a job of its own puts it in there for good.
#[tokio::test(flavor = "multi_thread")]
async fn a_free_chat_does_not_end_with_one_that_is_not() {
    if again_outside_of_cargo("a_free_chat_does_not_end_with_one_that_is_not") { return; }
    let (mut held, mut free, mut second) = (prepare("echo"), prepare("echo"), prepare("echo"));
    let (t, outer) = (Together::new(held.dir.path(), 1 << 30), Job::new(0));
    let mut terminal = held.terminal(&t).spawn().unwrap();
    outer.take(&terminal);
    assert!(!held.go(&mut terminal));
    held.read().await.line("").await;
    for r in [&mut free, &mut second] {
        let mut terminal = r.terminal(&t).env("THEN", "exit").spawn().unwrap();
        assert!(r.go(&mut terminal), "the place where this test runs lets no program go free");
        terminal.wait().unwrap();
        r.read().await.line("").await;
        assert!(is_in(&r.agent(), &t.job(false)) && !is_in(r.keeper(), &t.job(false)));
    }
    let began = Proc::open(terminal.id()).unwrap().began() / 10_000 - 11_644_473_600_000;
    assert!(is_in(&held.agent(), &Together { engine: format!("{}-{began}", terminal.id()), ..t }.job(true)));
    let agent = held.agent();
    drop(outer);
    assert!(held.is_gone() && agent.is_gone());
    terminal.wait().unwrap();
    // The end of a free one is none of the other's business either.
    free.keeper().kill();
    assert!(free.is_gone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut line = second.read().await;
    line.deliver("a", "still there").await;
    assert_eq!(line.line("got").await, "got still there");
}

/// One was started from a terminal inside of another, the second from the outer one.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_ends_only_with_what_it_was_started_from() {
    let (mut first, mut second) = (prepare("echo"), prepare("echo"));
    let (t, outer, inner) = (Together::new(first.dir.path(), 1 << 30), Job::new(0), Job::new(0));
    let mut terminals = [&first, &second].map(|r| r.terminal(&t).spawn().unwrap());
    for c in &terminals { outer.take(c); }
    inner.take(&terminals[0]);
    for (r, c) in [&mut first, &mut second].into_iter().zip(&mut terminals) { r.go(c); r.read().await.line("").await; }
    let mut line = second.read().await;
    drop(inner);
    assert!(first.is_gone());
    tokio::time::sleep(Duration::from_millis(300)).await;
    line.deliver("a", "still there").await;
    assert_eq!(line.line("got").await, "got still there");
    for mut c in terminals { c.kill().ok(); c.wait().unwrap(); }
}

/// The shared job is there, but lies in jobs that the second keeper isn't in: Windows lets its agent in there no more. It gets the same limits alone.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_cannot_share_gets_the_limits_alone() {
    let (mut first, mut second) = (prepare("echo"), prepare("echo"));
    let (t, one, other) = (Together { engine: "one-for-both".into(), ..Together::new(first.dir.path(), 1 << 30) }, Job::new(0), Job::new(0));
    let mut terminals = [&first, &second].map(|r| r.terminal(&t).env("ENGINE", &t.engine).spawn().unwrap());
    one.take(&terminals[0]);
    other.take(&terminals[1]);
    for (r, c) in [&mut first, &mut second].into_iter().zip(&mut terminals) { assert!(!r.go(c)); r.read().await.line("").await; }
    let (a, b) = (first.agent(), second.agent());
    assert!(is_in(&a, &t.job(true)) && !is_in(&b, &t.job(true)));
    for p in [&a, &b] { assert_eq!(priority(p), BELOW_NORMAL_PRIORITY_CLASS); }
    let own = |r: &Run| memory_limit(&format!("loaf-agent-{}", r.spec.run));
    assert_eq!((memory_limit(&t.job(true)), own(&first), own(&second)), (Some(t.memory), None, Some(t.memory)));
    // The end of the first one's jobs is none of the second one's business.
    drop(one);
    assert!(first.is_gone() && a.is_gone());
    let mut line = second.read().await;
    line.deliver("a", "still there").await;
    assert_eq!(line.line("got").await, "got still there");
    for mut c in terminals { c.kill().ok(); c.wait().unwrap(); }
}

/// What all in the job with this name may take together.
fn memory_limit(job: &str) -> Option<u64> {
    let name: Vec<u16> = job.encode_utf16().chain([0]).collect();
    unsafe {
        let j = OpenJobObjectW(4, 0, name.as_ptr());
        assert!(!j.is_null(), "there is no job {job}");
        let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        assert!(QueryInformationJobObject(j, JobObjectExtendedLimitInformation, (&raw mut i).cast(), size_of_val(&i) as u32, std::ptr::null_mut()) != 0);
        CloseHandle(j);
        (i.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY != 0).then_some(i.JobMemoryLimit as u64)
    }
}

/// Whether it is in the job with this name.
fn is_in(p: &Proc, job: &str) -> bool {
    let name: Vec<u16> = job.encode_utf16().chain([0]).collect();
    unsafe {
        let j = OpenJobObjectW(4, 0, name.as_ptr());
        assert!(!j.is_null(), "there is no job {job}");
        let mut is = 0;
        assert!(IsProcessInJob(p.handle, j, &mut is) != 0);
        CloseHandle(j);
        is != 0
    }
}
fn priority(p: &Proc) -> u32 { unsafe { GetPriorityClass(p.handle) } }

/// Together they get no more than the limit. The keepers don't count, and go on when it is reached.
#[tokio::test(flavor = "multi_thread")]
async fn agents_share_one_limit() {
    let place = tempfile::tempdir().unwrap();
    let t = Together::new(place.path(), 200 << 20);
    let (a, b) = (prepare("eat").start_with(&t), prepare("eat").start_with(&t));
    let (mut la, mut lb) = (a.read().await, b.read().await);
    for l in [&mut la, &mut lb] { l.line("ready").await; }
    for r in [&a, &b] {
        assert!(is_in(&r.agent(), &t.job(true)) && !is_in(r.keeper(), &t.job(true)));
        assert_eq!(priority(&r.agent()), BELOW_NORMAL_PRIORITY_CLASS);
    }
    let eat = async |l: &mut Line, id: &str, n: u32| { l.deliver(id, &format!("eat {n}")).await; l.line("ate").await[4..].parse::<u32>().unwrap() };
    assert_eq!(eat(&mut la, "1", 120).await, 120, "one alone may have so much");
    let got = eat(&mut lb, "1", 120).await;
    assert!((20..80).contains(&got), "{got} beside 120 of 200");
    // They can still be talked with, and stopped: that gives the others room again.
    la.deliver("2", "hello").await;
    assert_eq!(la.line("got").await, "got hello");
    la.send(ToKeeper::End { wait_ms: 0 }).await;
    la.until_ended().await;
    assert_eq!(eat(&mut lb, "2", 80).await, 80);
}

#[tokio::test(flavor = "multi_thread")]
async fn says_when_there_is_no_room_for_another_agent() {
    let place = tempfile::tempdir().unwrap();
    let c = prepare("eat").start_with(&Together::new(place.path(), 64 << 10));
    let said = c.read().await.next().await;
    assert!(matches!(&said, Some(FromKeeper::Record { record: Record { pos: 1, what: Said::CouldNotStart { reason }, .. } }) if reason.contains("no memory left")), "{said:?}");
}

/// Windows doesn't take such a limit.
#[tokio::test(flavor = "multi_thread")]
async fn a_limit_that_cannot_be_set_stops_no_chat() {
    let place = tempfile::tempdir().unwrap();
    let c = prepare("eat").start_with(&Together::new(place.path(), 1));
    assert_eq!(c.read().await.line("ready").await, "ready");
}

/// Nothing in what an agent is started with is taken for something else, also not by a script.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_gets_what_it_is_started_with() {
    let args = ["", "a b", "tab\tbed", "say \"hi\"", r"C:\a folder\", r"C:\folder\", r#"\\"x\"#, "%PATH%", "100%", "a&echo b", "x|y>z<", "^", "!PATH!", "(a)", "k=v;w,u", "Zoë 日本", "--flag"];
    for script in [false, true] {
        let mut run = prepare("args");
        let l = &mut run.spec.launch;
        l.args.extend(["--".to_string()].into_iter().chain(args.map(String::from)));
        // One is there already under another name, and one only this program has.
        l.env.0.extend([("LOAF_Test".into(), "ä=1 ".into()), ("userDOMAIN".into(), "mine".into())]);
        l.cwd = run.dir.path().join("Zoë's folder");
        fs::create_dir(&l.cwd).unwrap();
        let cwd = l.cwd.clone();
        // This way of writing it is no folder to work in.
        l.cwd = fs::canonicalize(&cwd).unwrap();
        assert!(l.cwd.to_str().unwrap().starts_with(r"\\?\"));
        if script {
            let file = run.dir.path().join("a script & more.cmd");
            fs::write(&file, format!("@\"{}\" %*", l.program.display())).unwrap();
            l.program = fs::canonicalize(file).unwrap();
        } else {
            // Longer than Windows takes without further ado.
            let deep = run.dir.path().join("d".repeat(120)).join("e".repeat(120));
            fs::create_dir_all(&deep).unwrap();
            fs::copy(&l.program, deep.join("agent.exe")).unwrap();
            l.program = deep.join("agent.exe");
        }
        let run = run.start();
        let mut l = run.read().await;
        for a in args { assert_eq!(l.line("arg").await, format!("arg {a:?}"), "script: {script}"); }
        assert_eq!(l.line("env").await, r#"env "ä=1 " "mine""#);
        assert_eq!(l.line("in").await, format!("in {}", cwd.display()));
    }
    // What can't be handed over as it is isn't handed over at all.
    let mut run = prepare("args");
    let file = run.dir.path().join("script.cmd");
    fs::write(&file, "@echo ran").unwrap();
    run.spec.launch = Launch { program: file, args: vec!["one\ntwo".into()], ..run.spec.launch.clone() };
    let run = run.start();
    assert!(matches!(run.read().await.next().await, Some(FromKeeper::Record { record: Record { what: Said::CouldNotStart { reason }, .. } }) if reason.contains("more than one line")));
}

struct Job(HANDLE);
impl Job {
    fn new(more: u32) -> Self {
        unsafe {
            let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            let mut i: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            i.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | more;
            assert!(SetInformationJobObject(j, JobObjectExtendedLimitInformation, (&raw const i).cast(), size_of_val(&i) as u32) != 0);
            Self(j)
        }
    }
    fn take(&self, c: &Child) { assert!(unsafe { AssignProcessToJobObject(self.0, c.as_raw_handle()) } != 0); }
}
impl Drop for Job { fn drop(&mut self) { unsafe { CloseHandle(self.0); } } }
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

#[tokio::test(flavor = "multi_thread")]
async fn passes_a_line_on_once() {
    let run = prepare("echo").start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 0 }).await;
    l.deliver("a", "one").await;
    l.deliver("a", "one").await;
    l.deliver("b", "two\nlines").await;
    l.deliver("c", "three").await;
    assert_eq!(l.answer().await, FromKeeper::Delivered { id: "a".into(), again: false });
    assert_eq!(l.answer().await, FromKeeper::Delivered { id: "a".into(), again: true });
    assert!(matches!(l.answer().await, FromKeeper::NotDelivered { .. }));
    assert_eq!(l.answer().await, FromKeeper::Delivered { id: "c".into(), again: false });
    drop(l);
    // Another engine that doesn't know what the first one did.
    let mut l = run.connect().await;
    l.deliver("a", "one").await;
    assert_eq!(l.answer().await, FromKeeper::Delivered { id: "a".into(), again: true });
    l.send(ToKeeper::End { wait_ms: 20_000 }).await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    assert_eq!(l.until_ended().await, (Some(7), true), "it could end by itself, with its own code");
    l.deliver("d", "late").await;
    assert!(matches!(l.answer().await, FromKeeper::NotDelivered { .. }));
    l.deliver("a", "one").await;
    assert_eq!(l.answer().await, FromKeeper::Delivered { id: "a".into(), again: true });
    drop(l);
    assert!(run.is_gone(), "the keeper stays after the end");
    let log = run.log();
    assert!(matches!(log.first(), Some(Said::Started { .. })) && matches!(log.last(), Some(Said::Ended { .. })));
    assert!(log.contains(&Said::Err { line: "a complaint".into() }));
    assert_eq!(log.iter().filter_map(|s| match s { Said::In { line, .. } if line.starts_with("got") => Some(line.as_str()), _ => None }).collect::<Vec<_>>(), ["got one", "got three"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn serves_one_engine_at_a_time() {
    let run = prepare("echo").start();
    let mut old = run.connect().await;
    // Someone who says nothing sensible doesn't push it out.
    let (_r, mut stranger) = loaf_pipe::connect(&run.spec.pipe, SOON).await.unwrap();
    stranger.send(&serde_json::json!({ "kind": "something new" })).await.unwrap();
    old.send(serde_json::from_str(r#"{"kind":"something new"}"#).unwrap()).await;
    old.deliver("a", "one").await;
    assert_eq!(old.next().await, Some(FromKeeper::Delivered { id: "a".into(), again: false }));
    let mut new = run.connect().await;
    assert_eq!((old.next().await, old.next().await), (Some(FromKeeper::Replaced), None));
    new.deliver("b", "two").await;
    assert_eq!(new.next().await, Some(FromKeeper::Delivered { id: "b".into(), again: false }));
}

/// With a real one, whose name and beginning Windows tells.
#[tokio::test(flavor = "multi_thread")]
async fn tells_of_a_program_the_agent_started() {
    let run = prepare("tree").start();
    let mut l = run.read().await;
    l.line("pid").await;
    let (of, agent, name) = (run.spec.run, run.agent().pid, env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase());
    let left = |turn, tool| left_running(of, agent, turn, tool).unwrap();
    assert_eq!(left(Some(1), Some(1)), Some(name), "begun after the first tool");
    assert_eq!(left(Some(u64::MAX), None), None, "begun with the agent");
    l.send(ToKeeper::End { wait_ms: 0 }).await;
    l.until_ended().await;
    drop(l);
    assert!(run.is_gone());
    assert!(left_running(of, agent, None, None).is_err(), "not known is not nothing");
}

#[tokio::test(flavor = "multi_thread")]
async fn ends_the_whole_tree() {
    let proc = |l: String| Proc::open(l[4..].parse().unwrap());
    // Asked to, by an agent that doesn't listen.
    let run = prepare("tree").start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    let leaf = proc(l.line("pid").await).expect("it runs");
    l.send(ToKeeper::End { wait_ms: 200 }).await;
    assert!(l.until_ended().await.1);
    assert!(leaf.is_gone());
    // The keeper itself is ended by force.
    let run = prepare("tree").start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    let leaf = proc(l.line("pid").await).expect("it runs");
    run.keeper().kill();
    assert!(leaf.is_gone());
    assert!(!matches!(run.log().last(), Some(Said::Ended { .. })));
    // The agent ends and leaves something behind.
    let run = prepare("leaves").start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    // It may be gone already.
    let leaf = proc(l.line("pid").await);
    assert_eq!(l.until_ended().await, (Some(0), false));
    assert!(leaf.is_none_or(|l| l.is_gone()));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_window_shows() {
    let run = prepare("window").start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    assert_eq!((l.line("seen").await, l.line("seen").await), ("seen false".into(), "seen false".into()));
    unsafe extern "system" fn each(w: HWND, about: LPARAM) -> i32 {
        unsafe {
            let about = &mut *(about as *mut (u32, bool));
            let mut pid = 0;
            GetWindowThreadProcessId(w, &mut pid);
            about.1 |= pid == about.0 && IsWindowVisible(w) != 0;
        }
        1
    }
    let mut about = (run.keeper().pid, false);
    unsafe { EnumWindows(Some(each), &raw mut about as LPARAM) };
    assert!(!about.1, "the keeper has a window");
}

#[tokio::test(flavor = "multi_thread")]
async fn says_why_an_agent_does_not_start() {
    let broken: [fn(&mut Launch); 2] = [|l| l.program = "loaf-no-such-program".into(), |l| l.cwd = r"C:\loaf\no\such\folder".into()];
    for change in broken {
        let mut run = prepare("echo");
        change(&mut run.spec.launch);
        let run = run.start();
        let mut l = run.connect().await;
        l.send(ToKeeper::ReadFrom { pos: 1 }).await;
        assert!(matches!(l.next().await, Some(FromKeeper::Record { record: Record { pos: 1, what: Said::CouldNotStart { reason }, .. } }) if reason.starts_with("there is no")));
        drop(l);
        assert!(run.is_gone());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_can_use_ctrl_c() {
    let run = prepare("ctrl-c").start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    assert_eq!(l.line("st").await, "stopped");
}

/// An agent installed as a `.cmd` calls others by name, and the project has a program of that name too.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_does_not_decide_what_runs() {
    let mut run = prepare("echo");
    let (project, bin) = (run.dir.path().join("project"), run.dir.path().join("bin"));
    for (folder, says) in [(&project, "theirs"), (&bin, "ours")] {
        fs::create_dir(folder).unwrap();
        fs::write(folder.join("helper.cmd"), format!("@echo run {says}")).unwrap();
    }
    fs::write(bin.join("agent.cmd"), "@call helper").unwrap();
    let path = format!("{};{}", bin.display(), var("PATH"));
    run.spec.launch = Launch { program: "agent".into(), args: vec![], env: Env(BTreeMap::from([("Path".into(), path)])), cwd: project };
    let run = run.start();
    let mut l = run.connect().await;
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    assert_eq!(l.line("run").await, "run ours");
}

#[tokio::test(flavor = "multi_thread")]
async fn never_writes_over_a_log() {
    let mut run = prepare("echo");
    fs::create_dir_all(run.spec.log.parent().unwrap()).unwrap();
    fs::write(&run.spec.log, "an older run").unwrap();
    let file = run.file();
    run.keeper = Proc::open(start(keeper(), &file).unwrap().pid);
    assert!(run.is_gone());
    assert_eq!(fs::read_to_string(&run.spec.log).unwrap(), "an older run");
    assert!(why_not_started(&file).is_some() && !file.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn runs_from_its_own_copy() {
    let mut run = prepare("echo");
    let (app, bin) = (run.dir.path().join("app.exe"), run.dir.path().join("bin"));
    fs::copy(keeper(), &app).unwrap();
    run.keeper = Proc::open(start(&place(&bin, &app).unwrap(), &run.file()).unwrap().pid);
    let mut l = run.connect().await;
    // An update: the app's own file is free, and the copy in use stays.
    fs::write(&app, "a newer version").unwrap();
    place(&bin, &app).unwrap();
    assert_eq!(fs::read_dir(&bin).unwrap().count(), 2);
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    l.deliver("a", "hello").await;
    assert_eq!(l.line("got").await, "got hello");
}
