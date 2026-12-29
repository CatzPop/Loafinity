//! Watching, and what happens when the connection is lost.

mod stand_in;

use loaf_core::{command::*, event::*, ids::*};
use serde_json::{Value, json};
use stand_in::*;
use std::time::Duration;

const FOLDER: &str = if cfg!(windows) { r"C:\made-up\shop" } else { "/made-up/shop" };
fn text(n: u64) -> EventBody { EventBody::Text { block: format!("b{n}").as_str().into(), text: format!("line {n}") } }
fn done() -> EventBody { EventBody::TurnEnded { end: TurnEnd::Finished, need: Some(Need::Nothing) } }
fn seqs(lines: &[Value]) -> Vec<u64> { lines.iter().filter(|l| l["kind"] == "event").map(|l| l["event"]["seq"].as_u64().unwrap()).collect() }

/// `loaf watch` beside the test.
fn watch(e: &Engine, args: &[&str]) -> tokio::task::JoinHandle<Ran> {
    let mut p = e.program(&[&["watch"], args].concat());
    tokio::task::spawn_blocking(move || Ran::of(p.output().unwrap()))
}
async fn end(w: tokio::task::JoinHandle<Ran>) -> Ran { tokio::time::timeout(Duration::from_secs(60), w).await.expect("watch hangs").unwrap() }
fn lines(r: &Ran) -> Vec<Value> { r.out.lines().map(|l| serde_json::from_str(l).unwrap()).collect() }

#[tokio::test(flavor = "multi_thread")]
async fn shows_a_chat_as_it_goes() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    e.state().add(chat, EventBody::TurnStarted);
    e.state().add(chat, text(1));
    let w = watch(&e, &[&chat.to_string(), "--until-rest"]);
    e.until("watched", |s| Engine::watched(s, chat)).await;
    {
        let mut s = e.state();
        for piece in ["str", "eam"] { s.live(chat, Live::Text { block: "x".into(), piece: piece.into() }); }
        s.add(chat, EventBody::Text { block: "x".into(), text: "streamed".into() });
        s.add(chat, EventBody::ToolStarted { tool: "t".into(), name: "Shell".into(), what: ToolKind::Command, title: "echo hello".into(), input: Value::Null });
        s.add(chat, EventBody::ToolEnded { tool: "t".into(), ok: true, output: "hello".into(), files: vec![] });
        s.add(chat, done());
    }
    let r = end(w).await;
    assert_eq!((r.code, r.out.as_str()), (0, "agent: line 1\nagent: streamed\n> Shell: echo hello\n< ok\n    hello\n-- turn finished\n"), "{}", r.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn picks_up_after_the_engine_was_gone() {
    let mut e = Engine::start();
    let (chat, other) = (e.chat(FOLDER), e.chat(FOLDER));
    e.state().add(chat, EventBody::TurnStarted);
    let w = watch(&e, &[&chat.to_string(), "--until-rest", "--json"]);
    let mut n = 1;
    for round in 0..5 {
        e.until("watched", |s| Engine::watched(s, chat)).await;
        for _ in 0..20 { n += 1; e.state().add(chat, text(n)); e.state().add(other, text(n)); }
        e.down().await;
        // It goes on while nobody can see it.
        for _ in 0..20 { n += 1; e.state().add(chat, text(n)); e.state().add(other, text(n)); }
        if round == 4 { e.state().add(chat, done()); n += 1; }
        tokio::time::sleep(Duration::from_millis(200)).await;
        e.up();
    }
    let r = end(w).await;
    assert_eq!(r.code, 0, "{}", r.err);
    assert_eq!(seqs(&lines(&r)), (1..=n).collect::<Vec<_>>());
    // It said how far it was, and what it watches.
    let s = e.state();
    assert!(s.hellos.len() >= 6);
    assert!(s.hellos[1..].iter().any(|h| matches!(h, ToEngine::Hello { have_pos: Some(_), watch, .. } if *watch == [chat])), "{:?}", s.hellos);
}

#[tokio::test(flavor = "multi_thread")]
async fn picks_up_when_cut_at_every_event() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let other = e.chat(FOLDER);
    e.state().add(other, text(1));
    e.state().add(chat, EventBody::TurnStarted);
    for n in 2..=8 { e.state().add(chat, text(n)); e.state().add(other, text(n)); }
    e.state().add(chat, done());
    for cut in 1..=9 {
        e.state().cut_after = Some(cut);
        let r = end(watch(&e, &[&chat.to_string(), "--until-rest", "--json"])).await;
        assert_eq!(seqs(&lines(&r)), (1..=9).collect::<Vec<_>>(), "cut after {cut}: {}", r.err);
        e.state().cut_after = None;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn begins_where_it_is_told() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let id = chat.to_string();
    e.state().add(chat, EventBody::TurnStarted);
    for n in 2..=5 { e.state().add(chat, text(n)); }
    e.state().add(chat, done());
    let seen = |r: Ran| seqs(&lines(&r));
    assert_eq!(seen(end(watch(&e, &[&id, "--until-rest", "--json", "--after", "4"])).await), [5, 6]);
    assert_eq!(seen(end(watch(&e, &[&id, "--until-rest", "--json", "--new"])).await), [0; 0]);
    // Without --until-rest it goes on until the chat is deleted; then it says so.
    let w = watch(&e, &[&id, "--json", "--new"]);
    e.until("watched", |s| Engine::watched(s, chat)).await;
    e.state().add(chat, text(7));
    e.does(&["delete", &id]).await;
    let r = end(w).await;
    assert_eq!((r.code, seqs(&lines(&r)), lines(&r).last().unwrap()), (0, vec![7], &json!({ "kind": "chat_deleted", "chat": chat })));
    assert_eq!(e.loaf(&["watch", &id]).await.code, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn ends_when_the_agent_asks() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    e.state().add(chat, EventBody::TurnStarted);
    e.state().add(chat, EventBody::Asked { ask: Ask { id: "r:1".into(), tool: None, title: "Run".into(), details: "echo \u{1b}[8mhidden".into(), what: AskWhat::Approval { options: vec![], deny_with_reason: false } } });
    let r = end(watch(&e, &[&chat.to_string(), "--until-rest"])).await;
    assert!(r.code == 0 && r.out.contains("YOUR TURN") && r.out.contains(r"echo \u{1b}[8mhidden"), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn sees_whether_a_message_that_waits_starts_the_next_agent() {
    let e = Engine::start();
    for (end, goes_on) in [(RunEnd::Died { code: None }, true), (RunEnd::Died { code: None }, false), (RunEnd::Asked, false)] {
        let chat = e.chat(FOLDER);
        let (run, m) = (RunId::new(), MessageId::new());
        let add = |body| e.state().add(chat, body);
        add(EventBody::TurnStarted);
        let w = watch(&e, &[&chat.to_string(), "--until-rest", "--json"]);
        e.until("watched", |s| Engine::watched(s, chat)).await;
        // One by one, as they come over the pipe.
        for body in [EventBody::MessageAdded { message: m, text: "t".into(), attachments: vec![] }, done(), EventBody::RunEnded { run, end }, EventBody::SettingChanged { setting: Setting::Model("m".into()) }] { add(body); tokio::time::sleep(Duration::from_millis(50)).await; }
        if goes_on {
            for body in [EventBody::RunStarted { run: RunId::new(), resumed: true }, EventBody::MessageMoved { message: m, state: MessageState::Sent }, EventBody::TurnStarted, EventBody::MessageMoved { message: m, state: MessageState::TakenUp }, done()] { add(body); }
        } else { add(EventBody::Notice { level: NoticeLevel::Warning, text: "it waits".into() }); }
        let r = self::end(w).await;
        assert_eq!(seqs(&lines(&r)), (1..=if goes_on { 10 } else { 6 }).collect::<Vec<_>>(), "{}", r.err);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_for_an_engine_that_starts_slowly() {
    let e = Engine::start();
    e.state().slow_hello = Some(Duration::from_secs(6));
    assert_eq!(e.loaf(&["list", "--wait", "30"]).await.code, 0);
    e.state().slow_hello = Some(Duration::from_secs(6));
    let r = e.loaf(&["list", "--wait", "1"]).await;
    assert!(r.code == 3 && r.err.contains("hello"), "{r:?}");
}

/// A hole in the history must never pass for a whole one.
#[tokio::test(flavor = "multi_thread")]
async fn says_so_when_events_are_missing() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    for n in 1..=4 { e.state().add(chat, text(n)); }
    e.state().skip_seq = Some(3);
    let r = end(watch(&e, &[&chat.to_string(), "--until-rest", "--json"])).await;
    assert!(r.code == 2 && r.out.contains("skipped events: after 2 came 4"), "{r:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_is_done_once_when_the_answer_got_lost() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    e.state().hang_up_before_answer = true;
    let r = e.json(&["send", &chat.to_string(), "only once"]).await;
    assert_eq!(r[0]["kind"], "accepted");
    let s = e.state();
    assert_eq!((s.asked, s.done.len(), s.events.len()), (2, 1, 1));
}

/// The last line for people, and all that `--json` gives. The reason comes once before that, for whoever waits.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_cannot_run_is_an_error_with_its_reason() {
    let e = Engine::start();
    e.state().bye = Some("the history is damaged".into());
    let r = e.loaf(&["list", "--wait", "1"]).await;
    assert!(r.code == 3 && r.err.lines().last().unwrap().ends_with("hangs up at once: the history is damaged"), "{r:?}");
    assert_eq!((r.err.matches("says goodbye").count(), e.state().hellos.len() > 3), (1, true), "{r:?}");
    let said = &e.json(&["list", "--wait", "1"]).await[0];
    assert!(said["kind"] == "error" && said["text"].as_str().unwrap().contains("the history is damaged"), "{said}");
    // Another one may come while it waits.
    let mut p = e.program(&["list", "--wait", "30"]);
    let waits = tokio::task::spawn_blocking(move || Ran::of(p.output().unwrap()));
    tokio::time::sleep(Duration::from_secs(1)).await;
    e.state().bye = None;
    assert_eq!(end(waits).await.code, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_engine() {
    let mut e = Engine::start();
    let chat = e.chat(FOLDER).to_string();
    let w = watch(&e, &[&chat, "--wait", "1"]);
    e.until("watched", |s| Engine::watched(s, chat.parse().unwrap())).await;
    e.down().await;
    let r = end(w).await;
    assert!(r.code == 3 && r.err.contains("isn't running"), "{r:?}");
    let r = e.loaf(&["list", "--wait", "0"]).await;
    assert!(r.code == 3 && r.err.contains("isn't running"), "{r:?}");
    assert_eq!(e.json(&["list", "--wait", "0"]).await[0]["kind"], "error");
}
