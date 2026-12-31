//! Everything around a chat dies, is missing or doesn't listen.

mod world;

use loaf_core::{command::*, event::*, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::json;
use std::{process::{Command as Program, Stdio}, time::Duration};
use world::*;

const BOTH: [Talk; 2] = [Talk::Claude, Talk::Acp];

/// Risk 1 of `docs/design.md`.
fn a_hundred_kills(talk: Talk) {
    // The pause is in the middle of each block, so most kills are too. (`every_ms` would do the same in three minutes: Windows waits 16 ms at least.)
    // Every fifth block waits there for the next kill. So it isn't done before the last one, however slow the engines are.
    // A tool behind each: only that ends a block of text in ACP.
    let numbers = |from: u64| (from..from + 10).map(|n| format!("{n}\n")).collect::<String>();
    let steps: Vec<_> = (0..500).flat_map(|n| [json!({ "half_text": numbers(n * 20 + 1) }), if n % 5 == 4 { json!({ "wait_for": format!("kill-{}", n / 5) }) } else { json!({ "wait_ms": 80 }) }, json!({ "text": numbers(n * 20 + 11) }), json!({ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi" } })]).collect();
    let mut w = World::new(talk, json!({ "turns": [{ "when": "count", "do": steps }] }));
    let chat = w.start("count for me");
    let mut saved = 0_u64;
    for n in 0..100_u64 {
        // From "hardly started" to "has read everything and saves what is new".
        std::thread::sleep(Duration::from_millis(n * 37 % 300));
        // On a busy PC no engine may have lived long enough to save anything, so this one may.
        if n % 10 == 9 { wait_for("something is saved between the kills", || w.last_seq(&chat) > saved); }
        w.kill_engine();
        w.go(&format!("kill-{n}"));
        if n % 10 == 9 {
            let all = w.store().history(chat.parse().unwrap(), None, 100_000).unwrap().0;
            saved = all.last().unwrap().seq;
            assert!(!all.iter().any(|e| matches!(e.body, EventBody::TurnEnded { .. })), "the turn was over at kill {n}");
        }
        w.start_engine();
    }
    let all = w.at_rest(&chat);
    assert!(all.iter().enumerate().all(|(i, e)| e.seq == i as u64 + 1));
    let numbers: Vec<u64> = text(&all).split_whitespace().map(|n| n.parse().unwrap()).collect();
    assert!(numbers == (1..=10_000).collect::<Vec<_>>(), "{} numbers\n{}", numbers.len(), w.log());
    let one = |f: fn(&EventBody) -> bool| assert_eq!(count(&all, f), 1);
    one(|e| matches!(e, EventBody::RunStarted { .. }));
    one(|e| matches!(e, EventBody::TurnStarted));
    one(|e| matches!(e, EventBody::TurnEnded { end: TurnEnd::Finished, .. }));
    assert_eq!(count(&all, |e| matches!(e, EventBody::ToolEnded { .. })), 500);
    assert_eq!(w.agent_got().iter().filter(|g| matches!(g.what, What::Message { .. })).count(), 1);
    w.loaf(&["close", &chat]);
}
#[test]
fn claude_counts_on_while_the_engine_is_ended_a_hundred_times() { a_hundred_kills(Talk::Claude); }
#[test]
fn acp_counts_on_while_the_engine_is_ended_a_hundred_times() { a_hundred_kills(Talk::Acp); }

#[test]
fn a_message_that_was_accepted_arrives_once() {
    for talk in BOTH {
        let mut w = World::new(talk, json!({}));
        let chat = w.start("message 0.");
        w.at_rest(&chat);
        for n in 1..=15 {
            assert_eq!(w.loaf(&["send", &chat, &format!("message {n}.")])["kind"], "accepted");
            // At once, and a little later each time.
            std::thread::sleep(Duration::from_millis(n / 3));
            w.kill_engine();
            w.start_engine();
            w.at_rest(&chat);
        }
        let got: Vec<_> = w.agent_got().into_iter().filter_map(|g| match g.what { What::Message { text, .. } => Some(text), _ => None }).collect();
        assert_eq!(got, (0..=15).map(|n| format!("message {n}.")).collect::<Vec<_>>());
        assert_eq!(text(&w.history(&chat)), (0..=15).map(|n| format!("You said: message {n}.")).collect::<Vec<_>>().join("\n"));
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn a_keeper_that_dies_takes_the_turn_with_it() {
    for talk in BOTH {
        let w = World::new(talk, json!({ "turns": [{ "when": "hang", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] }] }));
        let chat = w.start("hang on");
        wait_for("the turn begins", || w.history(&chat).iter().any(|e| matches!(e.body, EventBody::TurnStarted)));
        let run = w.history(&chat).iter().find_map(|e| match &e.body { EventBody::RunStarted { run, .. } => Some(run.to_string()), _ => None }).unwrap();
        kill_keeper(&run);
        wait_for("the end is seen", || !w.line(&chat).running);
        let all = w.history(&chat);
        assert!(matches!(all.last().unwrap().body, EventBody::RunEnded { end: RunEnd::Lost, .. }) && all.iter().any(|e| matches!(e.body, EventBody::TurnEnded { end: TurnEnd::CutOff, .. })), "{all:#?}");
        assert_eq!(w.line(&chat).state, ChatState::Stopped);
        // The next message brings the chat back.
        w.loaf(&["send", &chat, "hello"]);
        assert!(text(&w.at_rest(&chat)).ends_with("You said: hello"));
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn a_program_that_is_not_there_is_named() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let good = w.setup();
    w.store().write(|s| s.save_agent(&AgentSetup { program: w.dir.path().join("no-agent.exe"), ..good.clone() })).unwrap();
    w.start_engine();
    let why = |w: &World, chat: &str| {
        wait_for("it is over", || !w.line(chat).running);
        assert_eq!(w.line(chat).state, ChatState::Stopped);
        w.history(chat).into_iter().rev().find_map(|e| match e.body { EventBody::RunEnded { end: RunEnd::CouldNotStart { reason }, .. } => Some(reason), _ => None }).unwrap()
    };
    let first = w.start("hello");
    let said = why(&w, &first);
    assert!(said.contains("there is no program") && said.contains("no-agent.exe"), "{said}");
    w.kill_engine();
    w.store().write(|s| s.save_agent(&good)).unwrap();
    let missing = w.dir.path().join("no-keeper.exe");
    w.start_engine_with(&missing);
    let second = w.start("hello");
    let said = why(&w, &second);
    assert!(said.contains("the program that holds agents can't be used") && said.contains("no-keeper.exe"), "{said}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_that_does_not_read_holds_up_nobody() {
    let w = World::new(Talk::Claude, json!({ "turns": [{ "when": "count", "do": [{ "count": { "to": 60_000, "per_block": 60_000 } }] }] }));
    let chat = w.start("hello");
    w.at_rest(&chat);
    let mut deaf = Screen::new(&w, vec![chat.parse().unwrap()]).await;
    w.loaf(&["send", &chat, "count"]);
    // Everybody else is served meanwhile, and the turn comes to its end.
    let other = w.start("hello");
    assert_eq!(text(&w.at_rest(&other)), "You said: hello");
    assert!(text(&w.at_rest(&chat)).ends_with("60000"));
    // It was hung up on, and not everything kept for it.
    let mut n = 0;
    while let Ok(Some(_)) = tokio::time::timeout(SOON, deaf.r.next::<FromEngine>()).await.expect("still connected") { n += 1; }
    assert!(n < 30_000, "{n}");
    for c in [&chat, &other] { w.loaf(&["close", c]); }
}

#[test]
fn loaf_finds_the_engine_without_being_told_where() {
    // On Mac and Linux the name is the same for every engine of this user, so it would meet the real one.
    if !cfg!(windows) && std::env::var_os("CI").is_none() { eprintln!("not tested: only on GitHub, where no engine is in use"); return; }
    let dir = tempfile::tempdir().unwrap();
    let user = format!("Zoë O'Till-{}", std::process::id());
    let run = |p: std::path::PathBuf| { let mut p = Program::new(p); p.env("USERNAME", &user).env_remove("LOAF_PIPE").stdin(Stdio::null()).stderr(Stdio::null()); system::hide(&mut p); p };
    let mut engine = run(env!("CARGO_BIN_EXE_loaf-engine").into()).env("LOAF_DATA", dir.path()).env("LOAF_KEEPER", program("loaf-keeper")).stdout(Stdio::null()).spawn().unwrap();
    let mut out = run(program("loaf")).args(["--json", "--wait", "120", "list"]).stdout(Stdio::piped()).spawn().unwrap();
    // It prints one line, so nobody has to read it meanwhile.
    ended(&mut out);
    let out = out.wait_with_output().unwrap();
    engine.kill().unwrap();
    engine.wait().unwrap();
    let log = std::fs::read_to_string(dir.path().join("engine.log")).unwrap_or_else(|e| format!("no log: {e}"));
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&out.stdout).ok(), Some(json!({ "kind": "chats", "chats": [] })), "{}\n{log}", String::from_utf8_lossy(&out.stdout));
}
