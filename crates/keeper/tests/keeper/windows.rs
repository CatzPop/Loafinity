//! Windows: jobs, consoles and windows, and starting a script.

use super::*;
use loaf_keeper::Program;
use std::{io::BufRead, os::windows::{io::AsRawHandle, process::CommandExt}};
use windows_sys::Win32::{Foundation::*, System::{Console::*, JobObjects::*, StationsAndDesktops::*, SystemInformation::GetSystemTimeAsFileTime, Threading::*, Time::FileTimeToSystemTime}, UI::{Accessibility::*, WindowsAndMessaging::*}};

pub fn hide(c: &mut Command) { c.creation_flags(CREATE_NO_WINDOW); }
pub fn when_played() {}

/// Else keepers and agents would stay when this program is ended from outside. Not in a run outside of cargo: there keepers go free.
pub fn hold_all() { if !is_outside() { loaf_keeper::hold_all_for_a_test(); } }
fn is_outside() -> bool { outside().is_some() }
/// In a run outside of cargo: the file that shows that the test was found there.
fn outside() -> Option<PathBuf> { env::args().find_map(|a| a.strip_prefix("outside:").map(PathBuf::from)) }

pub fn play_part(part: &str) {
    let lines = || std::io::stdin().lines().map_while(Result::ok);
    match part {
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
        // Whether its console has a window, shown or not, also that of something started without any care.
        "window" => {
            say(format!("window {}", !unsafe { GetConsoleWindow() }.is_null()));
            if env::var("DEEPER").is_err() { play("window").creation_flags(0).env("DEEPER", "1").status().unwrap(); }
        }
        // For a keeper that `hold_all` doesn't reach: when the test is ended from outside, both stay no longer than this.
        "echo for ten minutes" => {
            std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(600)); std::process::exit(1); });
            for l in lines() { say(format!("got {l}")); }
        }
        // What must never happen: a console with a window, for as long as a program needs that does nothing.
        "flash" => { let p = create("conhost.exe cmd.exe /d /c exit", None); assert!(wait(|| !p.alive())); say("flashed"); }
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
        other => panic!("{other}"),
    }
}

/// Does nothing in a normal test run. A copy of this program that stands for the engine, see [`Run::engine`], plays the terminal here.
#[test]
fn played_engine() {
    let Ok(text) = fs::read_to_string(env::current_exe().unwrap().with_extension("play")) else { return };
    // Nothing else runs here yet.
    for (name, value) in text.lines().map(|l| l.split_once('=').unwrap()) { unsafe { env::set_var(name, value) }; }
    fs::write(var("ENGINE_PID"), format!("{} ", std::process::id())).unwrap();
    play_part("terminal");
    std::process::exit(0);
}

impl Run {
    fn start_with(mut self, t: &Together) -> Self {
        let p = Program { path: keeper().into(), together: Some(t.clone()) };
        self.keeper = Proc::open(p.start(&self.file()).unwrap().pid);
        self
    }
    /// The start of an engine that nobody hands anything: a program without a console, as the real one is, that starts the keeper and then does `then`.
    /// It is this program with another word for Windows in its head. What it has to know lies beside it.
    fn engine(&self, then: &str) -> PathBuf {
        let (file, t) = (self.dir.path().join("engine.exe"), Together::new(self.dir.path(), 1 << 30));
        let mut bytes = fs::read(env::current_exe().unwrap()).unwrap();
        let head = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
        let subsystem = &mut bytes[head + 92..head + 94];
        assert_eq!(subsystem, [3, 0], "a program with a console");
        subsystem[0] = 2;
        fs::write(&file, bytes).unwrap();
        let [spec, out, pid] = [self.file(), self.told(), self.engine_pid()].map(|p| p.display().to_string());
        fs::write(file.with_extension("play"), format!("KEEPER={}\nSPEC={spec}\nOUT={out}\nENGINE_PID={pid}\nTHEN={then}\nTOGETHER={}\n", keeper().display(), t.name)).unwrap();
        file
    }
    fn engine_pid(&self) -> PathBuf { self.dir.path().join("engine-pid") }
}
const AS_ENGINE: &str = "--exact system::played_engine --test-threads=1";

/// A program. Windows gives out the number of one that has ended again, but not while this is open.
pub struct Proc { pub pid: u32, handle: HANDLE }
impl Proc {
    /// `None`: it is gone.
    pub fn open(pid: u32) -> Option<Self> {
        let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        (!handle.is_null()).then_some(Self { pid, handle }).filter(Self::alive)
    }
    pub fn alive(&self) -> bool { unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT } }
    pub fn kill(&self) { unsafe { TerminateProcess(self.handle, 1) }; }
    /// Waits for it.
    pub fn is_gone(&self) -> bool { wait(|| !self.alive()) }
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
    if let Some(found) = outside() { fs::write(found, "").unwrap(); return false; }
    hold_all();
    let dir = tempfile::tempdir().unwrap();
    let found = dir.path().join("found");
    let line = format!("\"{}\" --exact system::{test} --skip \"outside:{}\"", env::current_exe().unwrap().display(), found.display());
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
        assert_eq!(code, 0, "it failed outside of cargo; to see why, start {} system::{test} from a terminal", env::current_exe().unwrap().display());
    }
    assert!(found.exists(), "there is no test system::{test}");
    true
}

/// Risk 3 of the design, for an engine that the Task Scheduler starts: that one holds it in a job. The one thing missing is a real login.
#[tokio::test(flavor = "multi_thread")]
async fn lives_on_when_the_task_scheduler_started_it() {
    for then in ["exit", "wait"] {
        let mut run = prepare("echo for ten minutes");
        let task = Task::new(&run.engine(then));
        task.ask("/run");
        // Its job lets nobody go, and the engine is told so. But the job ends nobody either, not even when the task is ended.
        assert!(!run.told_free(), "{then}: the Task Scheduler lets a program go free now: say so in docs/design.md");
        let mut line = run.connect().await;
        let engine = Proc::open(fs::read_to_string(run.engine_pid()).unwrap().trim().parse().unwrap());
        if then == "wait" {
            let engine = engine.expect("the engine is gone");
            assert!(in_any_job(&engine) && in_any_job(run.keeper()));
            // As a user does it there.
            task.ask("/end");
            assert!(engine.is_gone());
        } else { assert!(engine.is_none_or(|e| e.is_gone())); }
        drop(task);
        tokio::time::sleep(Duration::from_millis(300)).await;
        line.send(ToKeeper::ReadFrom { pos: 1 }).await;
        line.deliver("a", "still there").await;
        assert_eq!(line.line("got").await, "got still there", "{then}");
    }
}
fn in_any_job(p: &Proc) -> bool { let mut is = 0; assert!(unsafe { IsProcessInJob(p.handle, std::ptr::null_mut(), &mut is) } != 0); is != 0 }

/// A task of this Windows user, only for this test. It goes when this is dropped; when the test is ended from outside, Windows deletes it after ten minutes, and
/// the engine and the agent end by themselves by then.
struct Task(String);
impl Task {
    fn new(program: &Path) -> Self {
        let (mut now, mut end) = (FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }, unsafe { std::mem::zeroed::<SYSTEMTIME>() });
        unsafe { GetSystemTimeAsFileTime(&mut now) };
        let later = (u64::from(now.dwHighDateTime) << 32 | u64::from(now.dwLowDateTime)) + 600 * 10_000_000;
        assert!(unsafe { FileTimeToSystemTime(&FILETIME { dwLowDateTime: later as u32, dwHighDateTime: (later >> 32) as u32 }, &mut end) } != 0);
        let end = format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", end.wYear, end.wMonth, end.wDay, end.wHour, end.wMinute, end.wSecond);
        // Its time has passed, so it only runs when it is asked to. Windows deletes only a task that has an end.
        let xml = format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
<Triggers><TimeTrigger><StartBoundary>2020-01-01T00:00:00Z</StartBoundary><EndBoundary>{end}</EndBoundary></TimeTrigger></Triggers>
<Principals><Principal id="a"><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
<Settings><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><DeleteExpiredTaskAfter>PT0S</DeleteExpiredTaskAfter></Settings>
<Actions Context="a"><Exec><Command>{}</Command><Arguments>{AS_ENGINE}</Arguments></Exec></Actions>
</Task>"#, program.display().to_string().replace('&', "&amp;"));
        let file = program.with_extension("xml");
        fs::write(&file, [0xfeff].into_iter().chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect::<Vec<_>>()).unwrap();
        let task = Self(format!("loaf-test-{}", uuid::Uuid::new_v4()));
        let made = task.schtasks("/create").arg("/xml").arg(&file).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        task
    }
    fn schtasks(&self, what: &str) -> Command { let mut c = Command::new("schtasks.exe"); hide(&mut c); c.args([what, "/tn", &self.0]); c }
    fn ask(&self, what: &str) { let o = self.schtasks(what).output().unwrap(); assert!(o.status.success(), "{what}: {}", String::from_utf8_lossy(&o.stderr)); }
}
impl Drop for Task {
    fn drop(&mut self) {
        // It may have ended.
        self.schtasks("/end").output().ok();
        let gone = self.schtasks("/delete").arg("/f").output().is_ok_and(|o| o.status.success());
        if !gone && !std::thread::panicking() { panic!("the task {} is still there", self.0); }
    }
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
        // This way of writing it is no folder to work in. The rest of it is the folder's long name, also where the user's own is a short one (`RUNNER~1`).
        l.cwd = fs::canonicalize(&l.cwd).unwrap();
        let cwd = l.cwd.to_str().unwrap().strip_prefix(r"\\?\").unwrap().to_string();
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
        assert_eq!(l.line("in").await, format!("in {cwd}"));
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
async fn no_window_shows() { assert_eq!(windows_of("window", false).await, NONE); }

/// Windows runs a script with `cmd`, which has a console too.
#[tokio::test(flavor = "multi_thread")]
async fn no_window_shows_when_the_agent_is_a_script() { assert_eq!(windows_of("window", true).await, NONE); }

/// Else the two above would prove nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_that_only_flashes_up_is_seen() { assert_ne!(windows_of("flash", false).await, NONE); }
const NONE: Vec<String> = vec![];

/// Those that came up, also for a moment only, from before the engine starts until the agent, what it started and the keeper have ended.
///
/// Where Windows Terminal shows all consoles, one of an agent would come up there and not on our desktop. So the agent says itself that it has none.
async fn windows_of(part: &str, script: bool) -> Vec<String> {
    let mut run = prepare(part);
    if script {
        let l = &mut run.spec.launch;
        let file = run.dir.path().join("agent.cmd");
        fs::write(&file, format!("@\"{}\" %*", l.program.display())).unwrap();
        l.program = file;
    }
    let desktop = Desktop::new();
    let engine = create(&format!("\"{}\" {AS_ENGINE}", run.engine("exit").display()), Some(&desktop));
    run.told_free();
    let mut l = run.read().await;
    if part == "window" { for who in ["the agent", "what it started"] { assert_eq!(l.line("window").await, "window false", "{who}"); } } else { l.line("flashed").await; }
    l.until_ended().await;
    drop(l);
    assert!(engine.is_gone() && run.is_gone());
    desktop.shown()
}

/// Starts it with nothing of ours: no input or output, and a console of its own if it wants one. `None`: on the desktop where this program is.
fn create(line: &str, desktop: Option<&Desktop>) -> Proc {
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (mut line, mut name) = (wide(line), desktop.map(|d| wide(&d.name)));
    unsafe {
        let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, lpDesktop: name.as_mut().map_or(std::ptr::null_mut(), |n| n.as_mut_ptr()), ..std::mem::zeroed() };
        let mut p: PROCESS_INFORMATION = std::mem::zeroed();
        assert!(CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, 0, std::ptr::null(), std::ptr::null(), &start, &mut p) != 0, "{}", std::io::Error::last_os_error());
        CloseHandle(p.hThread);
        Proc { pid: p.dwProcessId, handle: p.hProcess }
    }
}

/// A desktop of its own that nobody sees. What is started there stays there, with all it starts itself, so every window that comes up on it is ours.
struct Desktop { name: String, handle: HDESK, end: std::sync::mpsc::Sender<()>, shown: std::sync::mpsc::Receiver<Vec<String>>, step: Step }
/// What the watching thread does just now, for whoever reads why it never ended.
type Step = Arc<std::sync::Mutex<&'static str>>;
impl Desktop {
    fn new() -> Self {
        let name = format!("loaf-test-{}", uuid::Uuid::new_v4());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let handle = unsafe { CreateDesktopW(wide.as_ptr(), std::ptr::null(), std::ptr::null(), 0, GENERIC_ALL, std::ptr::null()) };
        assert!(!handle.is_null(), "{}", std::io::Error::last_os_error());
        let ((end, ended), (ready, is_ready), (told, shown), d) = (std::sync::mpsc::channel(), std::sync::mpsc::channel(), std::sync::mpsc::channel(), handle as usize);
        let step = Step::default();
        let s = step.clone();
        std::thread::spawn(move || told.send(watch(d as HDESK, &ready, &ended, &s)));
        if let Err(e) = is_ready.recv_timeout(SOON) { panic!("nobody watches: {e}, at: {}", step.lock().unwrap()); }
        Self { name, handle, end, shown, step }
    }
    /// The windows that came up until now.
    fn shown(self) -> Vec<String> {
        self.end.send(()).unwrap();
        let shown = self.shown.recv_timeout(SOON).unwrap_or_else(|e| panic!("the watching never ends: {e}, at: {}", self.step.lock().unwrap()));
        unsafe { CloseDesktop(self.handle) };
        shown
    }
}

thread_local! { static SHOWN: std::cell::RefCell<Vec<(i32, String)>> = const { std::cell::RefCell::new(vec![]) }; }
/// Which part of a window an event is of. No window has a part with this number: with it we send an event ourselves.
const OURS: i32 = 0x10af;

/// For whoever reads why the test failed. Nothing is known of one that is gone already.
fn about(w: HWND) -> String {
    let (mut class, mut pid) = ([0; 100], 0);
    let n = unsafe { GetWindowThreadProcessId(w, &mut pid); GetClassNameW(w, class.as_mut_ptr(), 100) };
    let mut place = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe { GetWindowRect(w, &mut place) };
    format!("{} of process {pid}, visible {}, {} x {}", String::from_utf16_lossy(&class[..n as usize]), unsafe { IsWindowVisible(w) } != 0, place.right - place.left, place.bottom - place.top)
}

/// Windows tells of every window in turn, also when it is gone again by then. An event of our own at the beginning shows that it does, and one at the end that
/// it has told of all before.
///
/// Not with a window of our own: for that one Windows puts its sign for the language of the keyboard into this program, which looks like a window of the agent,
/// and on a busy PC `DestroyWindow` then sometimes never came back. A test run hung on that for 90 minutes.
fn watch(d: HDESK, ready: &std::sync::mpsc::Sender<()>, ended: &std::sync::mpsc::Receiver<()>, step: &Step) -> Vec<String> {
    unsafe extern "system" fn came_up(_: HWINEVENTHOOK, _: u32, w: HWND, object: i32, part: i32, _: u32, _: u32) { if object == OBJID_WINDOW { SHOWN.with_borrow_mut(|s| s.push((part, about(w)))); } }
    let at = |s| *step.lock().unwrap() = s;
    let listen = || unsafe { let mut m: MSG = std::mem::zeroed(); while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 { DispatchMessageW(&m); } };
    // All that was told before it.
    let until_now = || {
        at("waiting for word of our own event");
        unsafe { NotifyWinEvent(EVENT_OBJECT_SHOW, GetDesktopWindow(), OBJID_WINDOW, OURS) };
        assert!(wait(|| { listen(); SHOWN.with_borrow(|s| s.iter().any(|s| s.0 == OURS)) }), "Windows doesn't tell of an event");
        SHOWN.take().into_iter().filter(|s| s.0 != OURS).map(|s| s.1).collect()
    };
    unsafe {
        at("going to the desktop");
        assert!(SetThreadDesktop(d) != 0, "{}", std::io::Error::last_os_error());
        at("beginning to listen");
        let hook = SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, std::ptr::null_mut(), Some(came_up), 0, 0, WINEVENT_OUTOFCONTEXT);
        assert!(!hook.is_null());
        let _: Vec<String> = until_now();
        ready.send(()).unwrap();
        at("listening");
        // Also when the test has failed.
        while ended.recv_timeout(Duration::from_millis(5)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) { listen(); }
        let shown = until_now();
        at("no longer listening");
        UnhookWinEvent(hook);
        shown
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
