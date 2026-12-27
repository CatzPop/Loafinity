//! A good guest on the PC: a newer engine takes over from an older one, quitting with and without the chats, old logs go, and an engine that
//! can't run says why.

mod world;

use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use world::*;

const BOTH: [Talk; 2] = [Talk::Claude, Talk::Acp];
fn ok() -> Value { json!({ "kind": "ok" }) }
/// Works until the test says go.
fn slow() -> Value { json!({ "turns": [{ "when": "slow", "do": [{ "tool": { "name": "Bash", "while_running": [{ "wait_for": "go" }] } }, { "text": "the end" }] }, { "when": "ask", "do": [{ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } }] }] }) }
fn works(w: &World, chat: &str) { wait_for("it works", || w.line(chat).state == ChatState::Working && w.agent_got().iter().any(|g| matches!(g.what, What::TakenUp { .. }))); }
fn messages(w: &World) -> usize { w.agent_got().iter().filter(|g| matches!(g.what, What::Message { .. })).count() }
fn copies(w: &World) -> Vec<PathBuf> { let mut all: Vec<_> = std::fs::read_dir(w.dir.path().join("data/keeper")).unwrap().map(|f| f.unwrap().path()).collect(); all.sort(); all }
fn logs(w: &World) -> Vec<String> { let mut all: Vec<_> = std::fs::read_dir(w.runs()).into_iter().flatten().map(|f| f.unwrap().file_name().into_string().unwrap()).collect(); all.sort(); all }

#[test]
fn a_newer_engine_takes_over_while_chats_run_in_old_keepers() {
    for talk in BOTH {
        let mut w = World::asleep(talk, slow());
        w.env.push(("LOAF_VERSION".into(), "0.0.9".into()));
        w.start_engine();
        let chat = w.start("slow");
        works(&w, &chat);
        let old = copies(&w);
        assert_eq!(old.len(), 1);

        // The app was replaced, its keeper too. (What stands behind a program changes nothing in it.)
        let newer = w.dir.path().join("newer-keeper.exe");
        let mut bytes = std::fs::read(program("loaf-keeper")).unwrap();
        bytes.extend(b"newer");
        std::fs::write(&newer, bytes).unwrap();
        w.env.clear();
        let mut before = w.replace_engine(&newer);
        assert!(before.wait().unwrap().success(), "{}", w.log());
        wait_for("the new one answers", || w.loaf(&["list"])["kind"] == "chats");
        assert_eq!(copies(&w).len(), 2, "the old keeper still runs");
        assert_eq!(w.line(&chat).state, ChatState::Working);

        w.go("go");
        let all = w.at_rest(&chat);
        assert_eq!((text(&all).as_str(), count(&all, |e| matches!(e, EventBody::RunStarted { .. })), messages(&w)), ("the end", 1, 1), "{all:#?}");
        // The old keeper takes messages of the new engine, and a new chat gets a new keeper.
        w.loaf(&["send", &chat, "more"]);
        assert!(text(&w.at_rest(&chat)).ends_with("You said: more"));
        let other = w.start("hello");
        w.at_rest(&other);
        for c in [&chat, &other] { assert_eq!(w.loaf(&["close", c]), ok()); }
        // Nobody runs from the old copy any more.
        wait_for("the old copy goes", || { w.kill_engine(); w.start_engine_with(&newer); w.loaf(&["list"]); let c = copies(&w); c.len() == 1 && c != old });
    }
}

#[test]
fn an_engine_that_is_not_newer_leaves_the_running_one_alone() {
    let mut w = World::new(Talk::Claude, slow());
    let chat = w.start("slow");
    works(&w, &chat);
    for version in [env!("CARGO_PKG_VERSION"), "0.0.9"] {
        w.env = vec![("LOAF_VERSION".into(), version.into())];
        let first = w.replace_engine(&program("loaf-keeper"));
        let mut second = w.put_engine(first);
        assert!(second.wait().unwrap().success(), "{version}: {}", w.log());
        assert_eq!(w.line(&chat).state, ChatState::Working, "{version}");
    }
    w.go("go");
    w.at_rest(&chat);
    w.loaf(&["close", &chat]);
}

#[test]
fn after_quit_the_chats_go_on() {
    for talk in BOTH {
        let mut w = World::new(talk, slow());
        let chat = w.start("slow");
        works(&w, &chat);
        assert_eq!(w.loaf(&["quit"]), ok());
        assert!(w.wait_engine(), "{}", w.log());
        w.go("go");
        let over = if talk == Talk::Claude { r#"\"type\":\"result\""# } else { "stopReason" };
        wait_for("it works without an engine", || logs(&w).iter().any(|l| std::fs::read_to_string(w.runs().join(l)).unwrap().contains(over)));
        w.start_engine();
        let all = w.at_rest(&chat);
        assert_eq!((text(&all).as_str(), messages(&w), w.line(&chat).state), ("the end", 1, ChatState::Done), "{all:#?}");
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn quit_and_stop_all_chats_ends_every_agent_and_starts_none() {
    for talk in BOTH {
        let mut w = World::new(talk, slow());
        let [idle, slow, ask] = ["hello", "slow", "ask"].map(|t| w.start(t));
        w.at_rest(&idle);
        works(&w, &slow);
        wait_for("it asks", || w.line(&ask).state == ChatState::YourTurn);
        let held = w.loaf(&["send", &slow, "later", "--after-turn"])["message"].as_str().unwrap().to_string();
        assert_eq!(w.loaf(&["quit", "--stop-chats"]), ok(), "{}", w.log());
        assert!(w.wait_engine(), "{}", w.log());
        for l in logs(&w) { assert!(std::fs::read_to_string(w.runs().join(&l)).unwrap().contains(r#""kind":"ended""#), "{l} still runs"); }

        // As after a restart of the PC: nothing begins by itself, and nothing is put away.
        w.start_engine();
        assert_eq!([&idle, &slow, &ask].map(|c| (w.line(c).state, w.line(c).running)), [(ChatState::Done, false), (ChatState::Stopped, false), (ChatState::Stopped, false)]);
        for c in [&idle, &slow, &ask] { let all = w.history(c); assert_eq!((count(&all, |e| matches!(e, EventBody::RunStarted { .. })), count(&all, |e| matches!(e, EventBody::RunEnded { end: RunEnd::Asked, .. }))), (1, 1), "{all:#?}"); }
        assert_eq!(w.loaf(&["resume", &slow]), ok());
        wait_for("the message that waited is answered", || w.history(&slow).iter().any(|e| matches!(&e.body, EventBody::MessageMoved { message, state: MessageState::Answered } if message.to_string() == held)));
        w.loaf(&["close", &slow]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_cannot_stop_a_chat_stays_and_says_which() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "hello", false);
    w.env.push(("LOAF_STOP_WITHIN".into(), "4".into()));
    w.store().write(|s| s.add_events(chat, 1, vec![EventBody::TitleChanged { title: "the deaf one".into(), by: TitleBy::User }])).unwrap();
    // A keeper that lets the engine in and never says a word.
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let _deaf = tokio::time::timeout(Duration::from_secs(60), l.accept()).await.unwrap().unwrap();
    let (mut s, mut other) = (Screen::new(&w, vec![]).await, Screen::new(&w, vec![]).await);
    let (all, start) = tokio::join!(s.ask(Command::Quit { stop_chats: true }), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        other.ask(Command::Start { agent: "fake".into(), folder: w.dir.path().join("shop"), text: Some("hello".into()), attachments: vec![], model: None, effort: None, permissions: Permissions::default(), folders: vec![] }).await
    });
    assert!(matches!(&start, Err(Problem::Failed { text }) if text.contains("being stopped")), "{start:?}");
    assert!(matches!(&all, Err(Problem::Failed { text }) if text.contains("the deaf one")), "{all:?}");
    // It is still there. Quit alone works, and the same command again doesn't end the next engine.
    let quit = CommandId::new();
    assert_eq!(s.ask_as(quit, Command::Quit { stop_chats: false }).await, Ok(Reply::Ok));
    assert!(w.wait_engine());
    w.start_engine();
    let mut s = Screen::new(&w, vec![]).await;
    assert_eq!(s.ask_as(quit, Command::Quit { stop_chats: false }).await, Ok(Reply::Ok));
    assert!(matches!(s.ask(Command::List).await, Ok(Reply::Chats { .. })));
}

#[test]
fn a_log_goes_when_its_run_is_over_and_old() {
    let mut w = World::asleep(Talk::Claude, slow());
    w.env.push(("LOAF_KEEP_LOGS".into(), "1".into()));
    std::fs::create_dir_all(w.runs()).unwrap();
    // Not of a run the history knows, and nothing of ours.
    let mut strange = vec![format!("{}.log", RunId::new()), "notes.log".into()];
    strange.sort();
    for f in &strange { std::fs::write(w.runs().join(f), "x").unwrap(); }
    w.start_engine();
    let chat = w.start("slow");
    works(&w, &chat);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(logs(&w).len(), 3, "the run is still open: {:?}", logs(&w));
    w.go("go");
    w.at_rest(&chat);
    w.loaf(&["close", &chat]);
    wait_for("its log goes", || logs(&w) == strange);
    // The chat lacks nothing.
    w.kill_engine();
    w.start_engine();
    assert_eq!(text(&w.history(&chat)), "the end");
    w.loaf(&["send", &chat, "more"]);
    assert!(text(&w.at_rest(&chat)).ends_with("You said: more"));
    assert_eq!(w.loaf(&["delete", &chat]), ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_cannot_run_says_why_until_one_can() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let good = std::fs::read(w.db()).unwrap();
    std::fs::write(w.db(), "no history at all, but long enough to be looked at").unwrap();
    w.start_engine();
    // Everybody is told, not only the first.
    for _ in 0..2 {
        let (mut r, mut say) = loaf_pipe::connect(w.pipe(), Duration::from_secs(20)).await.unwrap();
        say.send(&ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch: vec![] }).await.unwrap();
        let said = tokio::time::timeout(Duration::from_secs(20), r.next::<FromEngine>()).await.unwrap().unwrap();
        assert!(matches!(&said, Some(FromEngine::Bye { reason }) if reason.starts_with("the engine can't run: ") && reason.contains("history file")), "{said:?}");
    }
    let said = w.loaf_says(&["list"]);
    assert!(said.contains("the engine can't run: ") && said.contains("history file"), "{said}");
    assert_eq!(std::fs::read(w.db()).unwrap(), b"no history at all, but long enough to be looked at");
    // The next one doesn't have to wait for it.
    std::fs::write(w.db(), good).unwrap();
    let mut before = w.replace_engine(&program("loaf-keeper"));
    assert_eq!(before.wait().unwrap().code(), Some(1));
    assert_eq!(w.loaf(&["list"])["kind"], "chats");
}
