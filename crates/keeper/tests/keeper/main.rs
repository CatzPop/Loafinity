//! Real keepers with real agents. The agents, engines and terminals are this test program itself, started again with `PLAY` set.

use loaf_core::{ids::*, keeper::*, plugin::{Env, Launch}};
use loaf_keeper::{Together, left_running, log::Reader as LogReader, place, start, why_not_started, write_spec};
use std::{collections::BTreeMap, env, fs, io::Write, path::{Path, PathBuf}, process::{Child, Command, Stdio}, sync::{Arc, atomic::{AtomicBool, Ordering::SeqCst}}, time::{Duration, Instant}};
use system::Proc;

// What each system does its own way, and the tests of that.
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod system;

/// Only a failure waits this long. On a PC that is busy with other things a program can take many seconds to start.
const SOON: Duration = Duration::from_secs(60);

// ---- what this program plays when it is started again ----

fn play(part: &str) -> Command {
    let mut c = Command::new(env::current_exe().unwrap());
    c.args(["--exact", "played_part", "--nocapture", "--test-threads=1"]).env("PLAY", part);
    system::hide(&mut c);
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
    system::when_played();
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
        // Ends itself, but leaves something behind that holds its output open.
        "leaves" => { let c = play("leaf").spawn().unwrap(); say(format!("pid {}", c.id())); std::process::exit(0); }
        "engine" => tokio::runtime::Runtime::new().unwrap().block_on(engine()),
        other => system::play_part(other),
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
    let (mut r, mut w) = greet(&var("PIPE"), &ToKeeper::Hello { protocol: PROTOCOL }).await;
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

/// Connects and says this first. The keeper hangs up on whoever says nothing for five seconds, and on a busy PC a test can stand still that long
/// between the two. Then it tries again, as the engine does.
async fn greet(pipe: &str, first: &impl serde::Serialize) -> (loaf_pipe::Reader, loaf_pipe::Writer) {
    let by = Instant::now() + SOON;
    loop {
        let (r, mut w) = loaf_pipe::connect(pipe, SOON).await.unwrap();
        match w.send(first).await { Ok(()) => return (r, w), Err(e) => assert!(Instant::now() < by, "the keeper always hangs up: {e}") }
    }
}

struct Run { dir: tempfile::TempDir, spec: KeeperSpec, /** `None`: not started, or gone already. */ keeper: Option<Proc> }

fn prepare(part: &str) -> Run {
    system::hold_all();
    let dir = tempfile::tempdir().unwrap();
    let c = play(part);
    let launch = Launch { program: c.get_program().into(), args: c.get_args().map(|a| a.to_str().unwrap().into()).collect(), env: Env(BTreeMap::from([("PLAY".into(), part.into())])), cwd: dir.path().into() };
    let spec = KeeperSpec { run: RunId::new(), chat: ChatId::new(), launch, log: dir.path().join("logs").join("run.log"), pipe: format!("loaf-test-{}", uuid::Uuid::new_v4()) };
    Run { dir, spec, keeper: None }
}

fn keeper() -> &'static Path { env!("CARGO_BIN_EXE_loaf-keeper").as_ref() }

impl Run {
    fn file(&self) -> PathBuf { let f = self.dir.path().join("spec.json"); write_spec(&f, &self.spec).unwrap(); f }
    fn start(mut self) -> Self { self.keeper = Proc::open(start(keeper(), &self.file()).unwrap().pid); self }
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
        self.told_free()
    }
    fn told_free(&mut self) -> bool {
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
        let (r, w) = greet(&self.spec.pipe, &ToKeeper::Hello { protocol: PROTOCOL }).await;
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
        let by = Instant::now() + Duration::from_secs(20);
        while fs::remove_dir_all(self.dir.path()).is_err() && Instant::now() < by { std::thread::sleep(Duration::from_millis(20)); }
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

fn wait(mut done: impl FnMut() -> bool) -> bool {
    let t = Instant::now();
    while !done() { if t.elapsed() > SOON { return false; } std::thread::sleep(Duration::from_millis(10)); }
    true
}

// ---- the tests ----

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
    let _stranger = greet(&run.spec.pipe, &serde_json::json!({ "kind": "something new" })).await;
    old.send(serde_json::from_str(r#"{"kind":"something new"}"#).unwrap()).await;
    old.deliver("a", "one").await;
    assert_eq!(old.next().await, Some(FromKeeper::Delivered { id: "a".into(), again: false }));
    let mut new = run.connect().await;
    assert_eq!((old.next().await, old.next().await), (Some(FromKeeper::Replaced), None));
    new.deliver("b", "two").await;
    assert_eq!(new.next().await, Some(FromKeeper::Delivered { id: "b".into(), again: false }));
}

/// With a real one, whose name and beginning the system tells.
#[tokio::test(flavor = "multi_thread")]
async fn tells_of_a_program_the_agent_started() {
    let run = prepare("tree").start();
    let mut l = run.read().await;
    l.line("pid").await;
    let (of, agent, name) = (run.spec.run, run.agent().pid, env::current_exe().unwrap().file_name().unwrap().to_string_lossy().to_lowercase());
    let began = loaf_keeper::log::Reader::open(&run.spec.log, 1).unwrap().next().unwrap().unwrap().at;
    let left = |turn, tool| left_running(of, (agent, began), turn, tool).unwrap();
    assert_eq!(left(Some(1), Some(1)), Some(name), "begun after the first tool");
    assert_eq!(left(Some(u64::MAX), None), None, "begun with the agent");
    l.send(ToKeeper::End { wait_ms: 0 }).await;
    l.until_ended().await;
    drop(l);
    assert!(run.is_gone());
    assert!(left_running(of, (agent, began), None, None).is_err(), "not known is not nothing");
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
    // Elsewhere it runs on without its file.
    assert_eq!(fs::read_dir(&bin).unwrap().count(), if cfg!(windows) { 2 } else { 1 });
    l.send(ToKeeper::ReadFrom { pos: 1 }).await;
    l.deliver("a", "hello").await;
    assert_eq!(l.line("got").await, "got hello");
}
