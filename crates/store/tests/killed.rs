//! Risk 7 of the design: the engine is ended by force in the middle of writing, 1,000 times, and no event is lost or doubled.
//!
//! A child process plays the engine: it reads on in a made-up keeper's log from where the database says it was, a little too early on purpose,
//! and saves. What each record leads to follows from its number, so the history can be checked to the letter.

mod common;
use common::*;
use loaf_core::{event::*, ids::*};
use loaf_store::*;
use std::{fs, io::{BufRead, BufReader, Read, Write}, os::windows::process::CommandExt, path::Path, process::{Command, Stdio}, thread, time::Duration};

const LANES: u64 = 8;
const KILLS: u64 = 125;
const NO_WINDOW: u32 = 0x0800_0000;

fn id(n: u64) -> MessageId { MessageId(uuid::Uuid::from_u128(u128::from(n) + 1)) }
fn events_of(n: u64) -> Vec<EventBody> {
    let mut e = vec![text(format!("word{n} was said"))];
    if n.is_multiple_of(2) { e.push(EventBody::TokensUsed { tokens: Tokens { input: Some(n), ..Default::default() } }); }
    if n.is_multiple_of(5) { e.push(EventBody::ToolEnded { tool: "t".into(), ok: true, output: (0..4000).map(|i| format!("{} ", i * n)).collect(), files: vec![] }); }
    if n.is_multiple_of(7) { e.extend([message(id(n), "hello"), EventBody::MessageMoved { message: id(n), state: MessageState::Sent }]); }
    // A record that leads to nothing.
    if n.is_multiple_of(11) { e.clear(); }
    e
}

/// xorshift: chance that can be repeated.
struct Chance(u64);
impl Chance { fn below(&mut self, n: u64) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 % n } }

/// Not a test: the engine of the test below, which starts this program again with only this in it.
#[test]
#[ignore = "started by the test below"]
fn engine() {
    let Ok(dir) = std::env::var("LOAF_KILL_DIR") else { return };
    let mut s = Store::open(Path::new(&dir).join(FILE)).unwrap();
    if s.chats().unwrap().is_empty() {
        let run = RunId::new();
        s.write(|w| { let c = chat_in(w, r"C:\work\demo", "fake")?; w.add_run(c, &spec(run), Path::new("log"), "pipe", 1) }).unwrap();
    }
    let run = s.open_runs().unwrap().remove(0);
    let mut chance = Chance(run.read_pos * 7 + 1);
    let mut next = run.read_pos.saturating_sub(20) + 1;
    loop {
        let to = next + 1 + chance.below(4);
        s.write(|w| w.add_records(run.spec.run, (next..to).map(|n| record(n, events_of(n))).collect())).unwrap();
        next = to;
        // "Saved" is only said when it is, and not for what was skipped because it was there.
        if to - 1 <= run.read_pos { continue; }
        let mut out = std::io::stdout().lock();
        writeln!(out, "saved {}", to - 1).unwrap();
        out.flush().unwrap();
    }
}

/// Everything that is in there, against what should be.
fn check(dir: &Path, confirmed: u64) -> u64 {
    let s = Store::open(dir.join(FILE)).unwrap();
    let Some(line) = s.chats().unwrap().pop() else { assert_eq!(confirmed, 0); return 0 };
    let run = s.open_runs().unwrap().remove(0);
    assert!(run.read_pos >= confirmed, "{confirmed} was said to be saved, but only {} is", run.read_pos);
    let want: Vec<_> = (1..=run.read_pos).flat_map(|n| events_of(n).into_iter().enumerate().map(move |(part, e)| ((n, part as u32), e))).collect();
    let have = all(&s, line.id);
    assert_eq!(have.len(), want.len());
    for (i, (h, (origin, body))) in have.iter().zip(&want).enumerate() {
        assert!(h.seq == i as u64 + 1 && h.origin.map(|o| (o.pos, o.part)) == Some(*origin) && h.body == *body, "event {} is not what it should be: {:?} for {origin:?}", h.seq, h.origin);
    }
    // And what is kept beside the events.
    let said = |f: fn(&EventBody) -> bool| want.iter().filter(|(_, e)| f(e)).count();
    assert_eq!(s.search("was said", None, u32::MAX).unwrap().len(), said(|e| matches!(e, EventBody::Text { .. })));
    assert_eq!(s.messages(MessageState::Sent).unwrap().len(), said(|e| matches!(e, EventBody::MessageAdded { .. })));
    assert_eq!(s.usage(None).unwrap().0.input.unwrap_or(0), want.iter().map(|(_, e)| if let EventBody::TokensUsed { tokens } = e { tokens.input.unwrap() } else { 0 }).sum::<u64>());
    assert_eq!(s.usage(None).unwrap().0.input, line.tokens.input);
    run.read_pos
}

fn lane(nr: u64) -> (u64, u64) {
    let dir = tempfile::tempdir().unwrap();
    let (mut chance, mut confirmed, mut writing) = (Chance(nr + 1), 0, 0);
    for i in 1..=KILLS {
        let mut child = Command::new(std::env::current_exe().unwrap()).args(["engine", "--exact", "--ignored", "--nocapture"]).env("LOAF_KILL_DIR", dir.path())
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(NO_WINDOW).spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap());
        let mut said = String::new();
        // Three of four while it is surely writing; the others at any moment, also while it makes or opens the file.
        if i % 4 != 0 {
            while !said.contains("saved") { assert!(out.read_line(&mut said).unwrap() > 0, "the engine ended by itself: {}", { let mut e = String::new(); child.stderr.take().unwrap().read_to_string(&mut e).unwrap(); e }); }
            thread::sleep(Duration::from_micros(chance.below(15_000)));
        } else { thread::sleep(Duration::from_micros(chance.below(60_000))); }
        assert!(child.try_wait().unwrap().is_none(), "the engine ended by itself");
        child.kill().unwrap();
        child.wait().unwrap();
        out.read_to_string(&mut said).unwrap();
        // The last line may be cut off in the middle.
        let last = said.split_inclusive('\n').filter(|l| l.ends_with('\n')).filter_map(|l| l.split("saved ").nth(1)?.trim().parse().ok()).max();
        if last.is_some() { writing += 1; }
        confirmed = confirmed.max(last.unwrap_or(0));
        // Not each time: opening it here tidies up, and the next engine should also find it as the dead one left it.
        if i % 10 == 0 || i == KILLS || !dir.path().join(FILE).exists() { confirmed = check(dir.path(), confirmed); }
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().contains(".new")).count(), 0);
    (confirmed, writing)
}

#[test]
fn ended_by_force_a_thousand_times() {
    let lanes: Vec<_> = (0..LANES).map(|n| thread::spawn(move || lane(n))).collect();
    let done: Vec<_> = lanes.into_iter().map(|l| l.join().unwrap()).collect();
    println!("{} kills, {} of them surely while writing; records saved per lane: {:?}", LANES * KILLS, done.iter().map(|d| d.1).sum::<u64>(), done.iter().map(|d| d.0).collect::<Vec<_>>());
    assert!(done.iter().all(|(saved, writing)| *saved > KILLS / 2 && *writing > KILLS / 2));
}
