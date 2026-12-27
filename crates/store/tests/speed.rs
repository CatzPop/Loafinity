//! A search through 100,000 messages takes under 0.2 s.

mod common;
use common::*;
use loaf_store::*;
use std::time::{Duration, Instant};

const WORDS: [&str; 40] = ["the", "file", "and", "test", "error", "in", "to", "of", "a", "build", "function", "change", "line", "window", "engine", "chat", "message", "position", "saved", "read", "write", "agent", "tokens", "because", "should", "when", "it", "is", "not", "with", "for", "database", "search", "plan", "review", "commit", "branch", "Café", "path_name", "result"];

#[test]
fn a_search_through_100_000_messages() {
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
        // The shortest of a few: other programs on this PC may be busy.
        let mut best = Duration::MAX;
        for _ in 0..4 {
            let from = Instant::now();
            let found = s.search(what, chat, 50).unwrap();
            best = best.min(from.elapsed());
            assert_eq!(found.len(), hits, "{what}");
            assert!(chat.is_none_or(|c| found.iter().all(|h| h.chat == c)));
        }
        println!("{best:>12.1?}  {what}{}", if chat.is_some() { "  (in one chat)" } else { "" });
        assert!(best < Duration::from_millis(200), "{what} took {best:?}");
    }
}
