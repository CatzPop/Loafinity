//! A search through 100,000 messages takes under 0.2 s of processor time, and never waits long.

mod common;
use common::*;
use loaf_core::event::*;
use loaf_store::*;
use serde_json::json;
use std::{sync::Mutex, time::{Duration, Instant}};

/// One at a time, or they measure each other.
static ALONE: Mutex<()> = Mutex::new(());

/// How long this thread has had the processor. What other programs take meanwhile isn't in it, and neither is waiting for the disk.
fn worked() -> Duration {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{Foundation::FILETIME, System::Threading::{GetCurrentThread, GetThreadTimes}};
        let mut t = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
        let [began, ended, kernel, user] = &mut t;
        assert!(unsafe { GetThreadTimes(GetCurrentThread(), began, ended, kernel, user) } != 0, "{}", std::io::Error::last_os_error());
        Duration::from_nanos(t[2..].iter().map(|t| (u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)) * 100).sum())
    }
    #[cfg(unix)]
    {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        assert!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) } == 0, "{}", std::io::Error::last_os_error());
        Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    }
}

/// The shortest of at least four tries, in time on the processor: on a busy PC the clock on the wall says nothing. Even so it is slower there, so it
/// goes on until one is short enough; what is really too slow never is, and after a minute that is said.
///
/// Waiting (for the disk, a lock, another thread) takes no processor, so one call must also once be over within ten times the limit on the wall.
fn shortest(what: &str, limit: Duration, mut f: impl FnMut()) {
    // Windows counts in steps of 16 ms, so one call alone could look shorter than it is.
    const CALLS: u32 = 8;
    let (began, mut best, mut real, mut tries) = (Instant::now(), Duration::MAX, Duration::MAX, 0);
    while tries < 4 || best >= limit || real >= limit * 10 {
        assert!(tries < 4 || began.elapsed() < Duration::from_secs(60), "{what} took {best:?} on the processor and {real:?} in all, the shortest of {tries}");
        let from = worked();
        for _ in 0..CALLS { let from = Instant::now(); f(); real = real.min(from.elapsed()); }
        best = best.min((worked() - from) / CALLS);
        tries += 1;
    }
    println!("{best:>12.1?} on the processor, {real:.1?} in all: {what}");
}

const WORDS: [&str; 40] = ["the", "file", "and", "test", "error", "in", "to", "of", "a", "build", "function", "change", "line", "window", "engine", "chat", "message", "position", "saved", "read", "write", "agent", "tokens", "because", "should", "when", "it", "is", "not", "with", "for", "database", "search", "plan", "review", "commit", "branch", "Café", "path_name", "result"];

#[test]
fn a_search_through_100_000_messages() {
    let _alone = ALONE.lock();
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().join(FILE)).unwrap();
    let chats: Vec<_> = (0..100).map(|_| chat(&mut s)).collect();
    let mut x = 1u64;
    let mut word = || { x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); let r = x >> 33; if r.is_multiple_of(10) { format!("name{}", r % 20_011) } else { WORDS[(r / 10 % 40) as usize].to_string() } };
    let from = Instant::now();
    for i in 0..1000u64 {
        s.write(|w| w.add_events(chats[(i % 100) as usize], i, (0..100).map(|n| text(format!("{} number{}", (0..60).map(|_| word()).collect::<Vec<_>>().join(" "), i * 100 + n))).collect())).unwrap();
    }
    println!("saved in {:?}", from.elapsed());
    s.write(|w| w.add_events(chats[7], 1, vec![text("a needle")])).unwrap();
    drop(s);
    let from = Instant::now();
    let s = Store::open(dir.path().join(FILE)).unwrap();
    println!("{} MB, opened and checked in {:?}", std::fs::metadata(s.file()).unwrap().len() >> 20, from.elapsed());

    let one = Some(chats[3]);
    for (what, chat, hits) in [
        ("needle", None, 1), ("needle", one, 0), ("nothing", None, 0), ("number4711", None, 11), ("number99", None, 50), ("name12", None, 50),
        ("the", None, 50), ("the", one, 50), ("t", None, 0), ("a", None, 50), ("th fi an te er bu", None, 50), ("na", None, 50), ("na nu", one, 50),
        ("the file and test error build function change line window engine chat", None, 50), ("cafe path_name", one, 50),
    ] {
        let mut found = vec![];
        shortest(what, Duration::from_millis(200), || found = s.search(what, chat, 50).unwrap());
        assert_eq!(found.len(), hits, "{what}");
        assert!(chat.is_none_or(|c| found.iter().all(|h| h.chat == c)));
    }
}

/// The engine looks once per agent for what an earlier one of a chat planned, and everything else waits for that.
#[test]
fn the_uses_of_one_tool_in_a_chat_of_100_000_events() {
    let _alone = ALONE.lock();
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::open(dir.path().join(FILE)).unwrap();
    let c = chat(&mut s);
    let started = |name: &str, i: u64| EventBody::ToolStarted { tool: format!("t{i}").as_str().into(), name: name.into(), what: ToolKind::Other, title: "x".into(), input: json!({ "command": "a command as they are ".repeat(10) }) };
    let ended = |i: u64, big: bool| {
        let output = (0..if big { 700 } else { 10 }).map(|n| format!("{:x} {}\n", (i * 1000 + n).wrapping_mul(6364136223846793005), WORDS[(n % 40) as usize])).collect();
        EventBody::ToolEnded { tool: format!("t{i}").as_str().into(), ok: true, output, files: vec![] }
    };
    for i in 0..100u64 {
        s.write(|w| w.add_events(c, i, (i * 500..i * 500 + 500).flat_map(|n| [started(if n == 77 { "CronCreate" } else { "Bash" }, n), ended(n, n % 10 == 0)]).collect())).unwrap();
    }
    println!("{} MB", std::fs::metadata(s.file()).unwrap().len() >> 20);
    let from = Instant::now();
    let (mut before, mut more, mut found) = (None, true, 0);
    while more {
        let (events, older) = s.history(c, before, 1000).unwrap();
        found += events.iter().filter(|e| matches!(&e.body, EventBody::ToolStarted { name, .. } if name == "CronCreate")).count();
        (before, more) = (events.first().map(|e| e.seq), older && !events.is_empty());
    }
    assert_eq!(found, 1);
    println!("the whole history: {:?}", from.elapsed());
    shortest("the uses of one tool", Duration::from_millis(500), || assert_eq!(s.uses_of(c, "CronCreate").unwrap().len(), 1));
}
