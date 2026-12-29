//! The keeper itself. The agent's three lines (in, out, errors) each have a thread; the engine's connections share one more.
//!
//! An engine is served from the log file, never from memory: so a slow engine costs nothing, and what it gets is written down for sure.

use crate::{job::{Jobs, settle}, log::{Log, Reader, now}, spawn::{Agent, Program, find_in, is_path}, start::{failed_file, write_new}, together::Together};
use loaf_core::{Millis, ids::LineId, keeper::*};
use loaf_pipe::{Listener, ReadError};
use std::{
    collections::HashSet, env, ffi::OsString, io::{self, BufRead, BufReader, Read, Write}, path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, atomic::{AtomicUsize, Ordering::SeqCst}, mpsc}, thread, time::{Duration, Instant},
};
use tokio::sync::{mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel}, watch};

/// The first word of an engine must come within this time.
const HELLO_WITHIN: Duration = Duration::from_secs(5);
/// An engine that comes while the agent is being started gets its first answer after this time at the latest.
const AGENT_WITHIN: Duration = Duration::from_secs(2);
/// How long to wait for the last output after the agent has ended.
const LAST_OUTPUT: Duration = Duration::from_secs(5);
/// After the agent has ended: how long to stay when nobody is connected, and at most.
const STAY_ALONE: Duration = Duration::from_secs(3);
const STAY: Duration = Duration::from_secs(30);
/// A full disk: how long until the next try.
const TRY_AGAIN: Duration = Duration::from_millis(500);
/// Error output is for people, so a line of it needn't be longer.
const MAX_ERR_LINE: usize = 64 << 10;

struct Keeper {
    spec: KeeperSpec,
    state: Mutex<State>,
    /// The last record there is.
    last: watch::Sender<u64>,
    /// The how-manieth engine is served now.
    engine: watch::Sender<u64>,
    connected: AtomicUsize,
    /// How many records wait until the log can be written.
    waiting: AtomicUsize,
    jobs: Jobs,
}

struct State {
    log: Log,
    /// All that was ever passed on.
    passed_on: HashSet<LineId>,
    /// `None` once the agent takes no more.
    to_agent: Option<mpsc::Sender<String>>,
    /// Also while it is being started.
    running: bool,
    asked_to_end: bool,
    /// The last record is written.
    complete: bool,
}

/// Returns when the agent has ended and nobody needs this keeper any more. `together`: what its agent shares with those of other keepers.
pub fn run(spec: &Path, together: Option<&Together>) -> io::Result<()> {
    settle();
    let text = std::fs::read(spec)?;
    std::fs::remove_file(spec).ok();
    let begin = || {
        let s: KeeperSpec = serde_json::from_slice(&text)?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        // The pipe first: it fails when a keeper of the same name is there already.
        let listener = { let _in = runtime.enter(); Listener::bind(&s.pipe)? };
        let log = Log::create(&s.log)?;
        let jobs = Jobs::new(s.run, together)?;
        Ok::<_, io::Error>((s, runtime, listener, log, jobs))
    };
    let (s, runtime, listener, log, jobs) = begin().inspect_err(|e| { write_new(&failed_file(spec), e.to_string().as_bytes(), 0o600).ok(); })?;
    let k = Keeper::new(s, log, jobs);
    // Beside it: with a full disk the first record has to wait, and an engine must get an answer all the same.
    let k1 = k.clone();
    thread::spawn(move || start_agent(&k1));
    runtime.block_on(serve(k, listener));
    Ok(())
}

fn start_agent(k: &Arc<Keeper>) {
    let could_not = |reason: String| { k.state().running = false; k.write(Said::CouldNotStart { reason }); };
    let l = &k.spec.launch;
    let program = match find(&l.program, l.env.0.iter().find(|(n, _)| is_path(n)).map(|(_, v)| v.into()).or_else(|| env::var_os("PATH"))) {
        Some(p) => p,
        None => return could_not(format!("there is no program {}", l.program.display())),
    };
    if !l.cwd.is_dir() { return could_not(format!("there is no folder {}", l.cwd.display())); }
    let (agent, (mut stdin, stdout, stderr)) = match k.jobs.start(&Program { file: &program, args: &l.args, env: &l.env.0, cwd: &l.cwd }) { Ok(a) => a, Err(e) => return could_not(k.jobs.why_not(&e)) };
    // On Mac and Linux it runs already. When its programs began is worked out from this, so not from when the record could be written.
    let began = now();
    let (tx, rx) = mpsc::channel::<String>();
    // In one step: whoever has read this record can send.
    k.write_and(Said::Started { pid: agent.pid }, Some(began), |s| if !s.asked_to_end { s.to_agent = Some(tx) });
    // It waited for its first record.
    if let Err(e) = agent.go() {
        agent.kill();
        k.write(Said::Err { line: format!("loaf-keeper: {e}") });
    }
    // Its own thread: an agent that is busy may not read for a while. Ends with the sender, and that closes the agent's input.
    thread::spawn(move || for line in rx { if stdin.write_all(line.as_bytes()).and_then(|()| stdin.write_all(b"\n")).and_then(|()| stdin.flush()).is_err() { break } });
    let (done, all_read) = mpsc::channel::<()>();
    let (k1, done1) = (k.clone(), done.clone());
    thread::spawn(move || { pump(stdout, MAX_LINE, |line, cut| k1.write(Said::In { line, cut })); drop(done1) });
    let k1 = k.clone();
    thread::spawn(move || { pump(stderr, MAX_ERR_LINE, |line, _| k1.write(Said::Err { line })); drop(done) });
    let k1 = k.clone();
    thread::spawn(move || k1.see_it_end(&agent, all_read));
}

/// Where the program is. A bare name is looked up like in a terminal, but never in the project folder: a project may not decide what runs.
pub fn find(program: &Path, path: Option<OsString>) -> Option<PathBuf> {
    let folders: Vec<_> = match program.components().count() {
        1 if !program.has_root() => env::split_paths(&path?).filter(|f| f.is_absolute()).collect(),
        _ if program.is_absolute() => vec![PathBuf::new()],
        _ => return None,
    };
    find_in(&folders, program)
}

/// Reads lines to the end. A line gets no longer than `max` as JSON text; `true` says that something was cut off.
fn pump(from: impl Read, max: usize, mut each: impl FnMut(String, bool)) {
    let mut from = BufReader::with_capacity(64 << 10, from);
    let mut line = Vec::new();
    let mut cut = false;
    loop {
        let end = match from.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // What came last may lack its line end.
            Ok([]) | Err(_) => { if cut || !line.is_empty() { give(&line, cut, max, &mut each); } return }
            Ok(got) => {
                let end = got.iter().position(|&b| b == b'\n');
                let new = &got[..end.unwrap_or(got.len())];
                let room = new.len().min(max - line.len());
                line.extend_from_slice(&new[..room]);
                cut |= room < new.len();
                let used = end.map_or(got.len(), |i| i + 1);
                from.consume(used);
                end
            }
        };
        if end.is_some() {
            give(&line, cut, max, &mut each);
            line.clear();
            line.shrink_to(1 << 20);
            cut = false;
        }
    }
}

fn give(line: &[u8], cut: bool, max: usize, each: &mut impl FnMut(String, bool)) {
    let mut text = String::from_utf8_lossy(line.strip_suffix(b"\r").unwrap_or(line)).into_owned();
    let fits = fitting(&text, max);
    let cut = cut || fits < text.len();
    text.truncate(fits);
    each(text, cut);
}

/// How many bytes of the text fit into a JSON text of at most `max`.
fn fitting(text: &str, max: usize) -> usize {
    if text.len() <= max / 6 { return text.len(); }
    let mut size = 2;
    for (i, c) in text.char_indices() {
        size += match c { '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2, c if c < ' ' => 6, c => c.len_utf8() };
        if size > max { return i; }
    }
    text.len()
}

impl Keeper {
    fn state(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap_or_else(|e| e.into_inner()) }

    fn new(spec: KeeperSpec, log: Log, jobs: Jobs) -> Arc<Self> {
        let state = State { log, passed_on: HashSet::new(), to_agent: None, running: true, asked_to_end: false, complete: false };
        Arc::new(Self { spec, state: Mutex::new(state), last: watch::channel(0).0, engine: watch::channel(0).0, connected: AtomicUsize::new(0), waiting: AtomicUsize::new(0), jobs })
    }

    fn write(&self, what: Said) { self.write_and(what, None, |_| {}) }

    /// Waits as long as the log can't be written. The agent waits with it then, and nothing is lost. `at`: when it happened, if not just now.
    fn write_and(&self, what: Said, at: Option<Millis>, then: impl FnOnce(&mut State)) {
        let mut waits = false;
        loop {
            {
                let mut s = self.state();
                // Only something left behind by the agent can still speak after the end.
                if s.complete { return; }
                if let Ok(pos) = s.log.push_at(&what, at.unwrap_or_else(now)) {
                    s.complete = matches!(what, Said::Ended { .. } | Said::CouldNotStart { .. });
                    then(&mut s);
                    self.last.send_replace(pos);
                    if waits { self.waiting.fetch_sub(1, SeqCst); }
                    return;
                }
                if !waits { self.waiting.fetch_add(1, SeqCst); }
                waits = true;
            }
            thread::sleep(TRY_AGAIN);
        }
    }

    fn see_it_end(&self, agent: &Agent, all_read: mpsc::Receiver<()>) {
        agent.wait();
        let asked = {
            let mut s = self.state();
            (s.running, s.to_agent) = (false, None);
            s.asked_to_end
        };
        // What it started and left behind goes too; it would keep the output open as well.
        let code = self.jobs.over(agent);
        // Not given up while something waits for a full disk, nor right after that: more may come behind it.
        let mut full = false;
        while let Err(mpsc::RecvTimeoutError::Timeout) = all_read.recv_timeout(LAST_OUTPUT) {
            let still = self.waiting.load(SeqCst) > 0;
            if !still && !full { break; }
            full = still;
        }
        self.write(Said::Ended { code, asked });
    }

    fn deliver(&self, id: LineId, line: String) -> FromKeeper {
        let mut s = self.state();
        if s.passed_on.contains(&id) { return FromKeeper::Delivered { id, again: true }; }
        if line.contains('\n') { return FromKeeper::NotDelivered { id, reason: "it is more than one line".into() }; }
        if fitting(&line, MAX_LINE) < line.len() { return FromKeeper::NotDelivered { id, reason: "it is too long".into() }; }
        let Some(to_agent) = s.to_agent.clone() else { return FromKeeper::NotDelivered { id, reason: if s.running && !s.asked_to_end { "the agent isn't running yet" } else { "the agent has ended" }.into() } };
        let said = Said::Out { id: id.clone(), line };
        match s.log.push(&said) {
            Err(e) => FromKeeper::NotDelivered { id, reason: format!("the log can't be written: {e}") },
            Ok(pos) => {
                s.passed_on.insert(id.clone());
                // Still under the lock, so the agent gets lines in the order of the log. If it has just ended the line goes nowhere:
                // "in the log" only means "may have arrived".
                if let Said::Out { line, .. } = said { to_agent.send(line).ok(); }
                self.last.send_replace(pos);
                FromKeeper::Delivered { id, again: false }
            }
        }
    }

    fn end(self: &Arc<Self>, wait: Duration) {
        {
            let mut s = self.state();
            if !s.running { return; }
            (s.asked_to_end, s.to_agent) = (true, None);
        }
        let k = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            // Again and again, because it may only just be starting.
            while !k.state().complete { k.jobs.end_all(); tokio::time::sleep(Duration::from_millis(200)).await; }
        });
    }
}

async fn serve(k: Arc<Keeper>, mut listener: Listener) {
    let everything = async {
        while !k.state().complete { tokio::time::sleep(Duration::from_millis(50)).await; }
        let end = Instant::now();
        let mut alone = end;
        while end.elapsed() < STAY && alone.elapsed() < STAY_ALONE {
            if k.connected.load(SeqCst) > 0 { alone = Instant::now(); }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::pin!(everything);
    loop {
        tokio::select! {
            () = &mut everything => return,
            c = listener.accept() => match c {
                Ok((r, w)) => { tokio::spawn(connection(k.clone(), r, w)); }
                Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

enum Tell { Say(FromKeeper), ReadFrom(u64) }

async fn connection(k: Arc<Keeper>, mut from: loaf_pipe::Reader, to: loaf_pipe::Writer) {
    match tokio::time::timeout(HELLO_WITHIN, from.next::<ToKeeper>()).await { Ok(Ok(Some(ToKeeper::Hello { .. }))) => {} _ => return }
    k.connected.fetch_add(1, SeqCst);
    // From here on the engine before is out.
    let mut me = 0;
    k.engine.send_modify(|n| { *n += 1; me = *n });
    // Usually the agent runs a moment later, and then the engine can send to it at once.
    tokio::time::timeout(AGENT_WITHIN, k.last.subscribe().wait_for(|&l| l > 0)).await.ok();
    let (tell, told) = unbounded_channel();
    let hello = { let s = k.state(); FromKeeper::Hello { protocol: PROTOCOL, run: k.spec.run, chat: k.spec.chat, last: s.log.last(), running: s.running } };
    tell.send(Tell::Say(hello)).ok();
    let mut answers = tokio::spawn(answer(k.clone(), me, told, to));
    loop {
        let m = tokio::select! { m = from.next::<ToKeeper>() => m, _ = &mut answers => break };
        if *k.engine.borrow() != me { continue; }
        match m {
            Ok(Some(m)) => take(&k, m, &tell),
            Err(ReadError::NotUnderstood { .. }) => {}
            Ok(None) | Err(_) => break,
        }
    }
    answers.abort();
    k.connected.fetch_sub(1, SeqCst);
}

fn take(k: &Arc<Keeper>, m: ToKeeper, tell: &UnboundedSender<Tell>) {
    match m {
        ToKeeper::ReadFrom { pos } => { tell.send(Tell::ReadFrom(pos.max(1))).ok(); }
        ToKeeper::Deliver { id, line } => { tell.send(Tell::Say(k.deliver(id, line))).ok(); }
        ToKeeper::End { wait_ms } => k.end(Duration::from_millis(wait_ms)),
        ToKeeper::Hello { .. } | ToKeeper::Other => {}
    }
}

/// Everything that goes to one engine. Ends when it is gone, or another one has come.
async fn answer(k: Arc<Keeper>, me: u64, mut told: UnboundedReceiver<Tell>, mut to: loaf_pipe::Writer) {
    let (mut engine, mut last) = (k.engine.subscribe(), k.last.subscribe());
    let mut log: Option<Reader> = None;
    loop {
        if *engine.borrow_and_update() != me { to.send(&FromKeeper::Replaced).await.ok(); return; }
        let end = *last.borrow_and_update();
        let more = log.as_ref().is_some_and(|l| l.at() <= end);
        let next = tokio::select! {
            biased;
            t = told.recv() => t,
            // Nothing to wait for while there are records to send.
            () = std::future::ready(()), if more => None,
            _ = engine.changed() => continue,
            _ = last.changed() => continue,
        };
        let sent = match next {
            Some(Tell::Say(m)) => to.send(&m).await.is_ok(),
            Some(Tell::ReadFrom(pos)) => {
                let r = k.state().log.reader(&k.spec.log, pos);
                log = r.ok();
                // It must not wait for records that never come. It can read the file itself, or connect again.
                log.is_some()
            }
            None if more => match log.as_mut().map(Reader::next) { Some(Ok(Some(record))) => to.send(&FromKeeper::Record { record }).await.is_ok(), _ => false },
            None => false,
        };
        if !sent { return; }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loaf_core::{ids::{ChatId, RunId}, plugin::Launch};

    /// From the start, and again while the agent says its last words.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_full_disk_makes_everything_wait_and_loses_nothing() {
        let dir = tempfile::tempdir().unwrap();
        // Gives back what it gets.
        let launch = Launch { program: if cfg!(windows) { "findstr" } else { "cat" }.into(), args: if cfg!(windows) { vec!["^".into()] } else { vec![] }, cwd: dir.path().into(), ..Default::default() };
        let spec = KeeperSpec { run: RunId::new(), chat: ChatId::new(), launch, log: dir.path().join("log"), pipe: format!("loaf-test-{}", uuid::Uuid::new_v4()) };
        let listener = Listener::bind(&spec.pipe).unwrap();
        let jobs = Jobs::new(spec.run, None).unwrap();
        let k = Keeper::new(spec, Log::create(&dir.path().join("log")).unwrap(), jobs);
        let full = |n| k.state().log.fail_after = n;
        full(Some(9));
        let k1 = k.clone();
        thread::spawn(move || start_agent(&k1));
        tokio::spawn(serve(k.clone(), listener));
        let (mut r, mut w) = loaf_pipe::connect(&k.spec.pipe, HELLO_WITHIN).await.unwrap();
        let deliver = |id: &str| ToKeeper::Deliver { id: id.into(), line: format!("hello {id}") };
        w.send(&ToKeeper::Hello { protocol: PROTOCOL }).await.unwrap();
        let mut next = async || tokio::time::timeout(Duration::from_secs(20), r.next::<FromKeeper>()).await.expect("no answer").unwrap().unwrap();
        assert!(matches!(next().await, FromKeeper::Hello { last: 0, running: true, .. }));
        w.send(&deliver("a")).await.unwrap();
        assert!(matches!(next().await, FromKeeper::NotDelivered { .. }));
        w.send(&ToKeeper::ReadFrom { pos: 1 }).await.unwrap();
        while k.waiting.load(SeqCst) == 0 { tokio::time::sleep(Duration::from_millis(5)).await; }
        let runs = now();
        full(None);
        let FromKeeper::Record { record: Record { pos: 1, at, what: Said::Started { .. } } } = next().await else { panic!() };
        assert!(at <= runs, "what the agent starts while the disk is full seems to begin {} ms later than it does", at - runs);
        // Whoever has read `Started` can send at once.
        for id in ["a", "b"] { w.send(&deliver(id)).await.unwrap(); }
        let mut delivered = 0;
        while delivered < 2 { match next().await { FromKeeper::Delivered { again: false, .. } => delivered += 1, FromKeeper::Record { .. } => {} m => panic!("{m:?}") } }
        full(Some(9));
        w.send(&ToKeeper::End { wait_ms: 20_000 }).await.unwrap();
        // Longer than the last output is waited for otherwise.
        tokio::time::sleep(LAST_OUTPUT + Duration::from_secs(2)).await;
        assert!(!k.state().complete);
        full(None);
        while !k.state().complete { tokio::time::sleep(Duration::from_millis(20)).await; }
        let mut log = Reader::open(&k.spec.log, 1).unwrap();
        let said: Vec<_> = std::iter::from_fn(|| log.next().unwrap()).map(|r| r.what).collect();
        for id in ["a", "b"] { assert_eq!(said.iter().filter(|s| matches!(s, Said::In { line, .. } if *line == format!("hello {id}"))).count(), 1, "{said:?}"); }
        assert!(matches!(said.last(), Some(Said::Ended { asked: true, .. })), "{said:?}");
    }

    fn lines(input: &[u8], max: usize) -> Vec<(String, bool)> {
        let mut all = vec![];
        pump(input, max, |l, cut| all.push((l, cut)));
        all
    }

    #[test]
    fn lines_as_they_come() {
        let l = |s: &str| (s.to_string(), false);
        assert_eq!(lines(b"one\r\n\ntwo \xff\nhalf", 1000), [l("one"), l(""), l("two \u{fffd}"), l("half")]);
        assert_eq!(lines(b"", 1000), []);
    }

    #[test]
    fn a_long_line_is_cut_and_the_next_is_whole() {
        for piece in ["x", "\"", "\u{1}", "\u{20ac}", "\n"] {
            let long = if piece == "\n" { "\\".repeat(500) } else { piece.repeat(500) };
            let got = lines(format!("{long}\nnext\n").as_bytes(), 100);
            assert!(got.len() == 2 && got[0].1 && long.starts_with(&got[0].0) && got[1] == ("next".into(), false), "{got:?}");
            let size = serde_json::to_string(&got[0].0).unwrap().len();
            assert!((94..=100).contains(&size), "{size}");
        }
        assert_eq!(lines("y".repeat(98).as_bytes(), 100), [("y".repeat(98), false)]);
    }

    #[cfg(unix)]
    #[test]
    fn a_program_is_never_taken_from_the_project() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("a"), dir.path().join("b"));
        for (f, mode) in [(&first, 0o644), (&second, 0o755)] {
            std::fs::create_dir(f).unwrap();
            std::fs::write(f.join("tool"), "").unwrap();
            std::fs::set_permissions(f.join("tool"), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        std::fs::create_dir(first.join("folder")).unwrap();
        let path = || Some(env::join_paths(["".into(), ".".into(), first.clone(), second.clone()]).unwrap());
        assert_eq!(find("tool".as_ref(), path()), Some(second.join("tool")), "the first one may not be run");
        assert_eq!(find(&second.join("tool"), None), Some(second.join("tool")));
        assert_eq!(find(&first.join("tool"), None), None);
        for p in ["other", "./Cargo.toml", "src/main.rs", "folder", "..", "", "Tool.exe"] { assert_eq!(find(p.as_ref(), path()), None, "{p}"); }
    }

    #[cfg(windows)]
    #[test]
    fn a_program_is_never_taken_from_the_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("tool.cmd"), "").unwrap();
        std::fs::write(dir.path().join("v1.2.exe"), "").unwrap();
        let path = || Some(env::join_paths([".".into(), dir.path().to_path_buf()]).unwrap());
        assert_eq!(find("tool".as_ref(), path()), Some(dir.path().join("tool.cmd")));
        assert_eq!(find("tool.CMD".as_ref(), path()), Some(dir.path().join("tool.CMD")));
        assert_eq!(find("v1.2".as_ref(), path()), Some(dir.path().join("v1.2.exe")));
        assert_eq!(find(&dir.path().join("tool"), None), Some(dir.path().join("tool.cmd")));
        for p in ["other", r".\Cargo.toml", r"src\main.rs", "Cargo.toml", r"\tool"] { assert_eq!(find(p.as_ref(), path()), None, "{p}"); }
    }
}
