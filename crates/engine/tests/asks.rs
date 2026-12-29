//! Approvals, questions, a stop with one open, and going on with a chat whose agent has ended.

mod world;

use loaf_core::{command::*, event::*, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
use world::*;

/// Claude, plain ACP and Grok.
const ALL: [(Talk, bool); 3] = [(Talk::Claude, false), (Talk::Acp, false), (Talk::Acp, true)];

fn asks(grok: bool) -> Value {
    let tool = |more: Value| { let mut t = json!({ "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true }); for (k, v) in more.as_object().unwrap() { t[k] = v.clone(); } json!({ "tool": t }) };
    let mut s = json!({ "turns": [{ "when": "use", "do": [tool(json!({})), { "text": "used it" }] }, { "when": "crash", "do": [tool(json!({ "while_asked": [{ "crash": {} }] })), { "text": "after all" }] }] });
    if grok { s["grok"] = json!(true); }
    s
}
fn asked(w: &World, chat: &str) -> Ask {
    w.at_rest(chat);
    let line = w.line(chat);
    assert_eq!((line.state, line.asks.len()), (ChatState::YourTurn, 1), "{}", w.log());
    line.asks.into_iter().next().unwrap()
}
fn ended(all: &[Event], ok: bool) -> usize { count(all, |e| matches!(e, EventBody::ToolEnded { ok: o, .. } if *o == ok)) }
fn problem(kind: &str) -> Value { json!({ "kind": "problem", "problem": { "kind": kind } }) }

#[test]
fn approved_denied_and_stopped() {
    std::thread::scope(|s| for (talk, grok) in ALL { s.spawn(move || {
        let w = World::new(talk, asks(grok));
        let chat = w.start("use it");
        let ask = asked(&w, &chat);
        let AskWhat::Approval { options, .. } = &ask.what else { panic!("{ask:?}") };
        let yes = options.iter().find(|o| o.what == ChoiceKind::AllowOnce).unwrap().id.clone();
        assert_eq!(w.loaf(&["answer", &chat, &ask.id.0, "--allow"]), json!({ "kind": "ok" }));
        assert_eq!(w.loaf(&["answer", &chat, &ask.id.0, "--choice", &yes]), problem("already_answered"));
        let all = w.at_rest(&chat);
        assert!(text(&all).ends_with("used it") && ended(&all, true) == 1, "{all:#?}");
        assert_eq!(count(&all, |e| matches!(e, EventBody::AskAnswered { .. })), 1);

        w.loaf(&["send", &chat, "use it again"]);
        let ask = asked(&w, &chat);
        assert_eq!(w.loaf(&["answer", &chat, &ask.id.0, "--deny"]), json!({ "kind": "ok" }));
        let all = w.at_rest(&chat);
        assert_eq!((ended(&all, true), ended(&all, false)), (1, 1), "{all:#?}");

        w.loaf(&["send", &chat, "use it once more"]);
        let ask = asked(&w, &chat);
        assert_eq!(w.loaf(&["stop", &chat]), json!({ "kind": "ok" }));
        let all = w.at_rest(&chat);
        assert_eq!((count(&all, |e| matches!(e, EventBody::AskGone { .. })), w.line(&chat).state), (1, ChatState::Stopped), "{all:#?}");
        assert_eq!(w.loaf(&["answer", &chat, &ask.id.0, "--choice", &yes]), problem("ask_gone"));
        w.loaf(&["send", &chat, "hello"]);
        assert!(text(&w.at_rest(&chat)).ends_with("You said: hello"));
        w.loaf(&["close", &chat]);
    }); });
}

#[test]
fn a_question_of_claude() {
    let w = World::new(Talk::Claude, json!({ "turns": [{ "when": "ask", "do": [{ "question": { "text": "Which colour?", "options": ["Red", "Blue"] } }, { "text": "thanks" }] }] }));
    let chat = w.start("ask me");
    let ask = asked(&w, &chat);
    assert_eq!(w.loaf(&["answer", &chat, &ask.id.0, "--pick", "blue"]), json!({ "kind": "ok" }));
    let all = w.at_rest(&chat);
    assert!(text(&all).ends_with("thanks"), "{all:#?}");
    let got = w.agent_got().into_iter().find_map(|g| match g.what { What::Answer { said, .. } => Some(said.to_string()), _ => None }).unwrap();
    assert!(got.contains("Blue"), "{got}");
    w.loaf(&["close", &chat]);
}

#[tokio::test(flavor = "multi_thread")]
async fn two_screens_answer_at_once_right_after_a_restart() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, asks(grok));
        let chat = w.start("use it");
        let ask = asked(&w, &chat);
        let AskWhat::Approval { options, .. } = &ask.what else { panic!("{ask:?}") };
        w.kill_engine();
        w.start_engine();
        let answer = |what| Command::Answer { chat: chat.parse().unwrap(), ask: ask.id.clone(), answer: Answer::Choice { id: options.iter().find(|o| o.what == what).unwrap().id.clone(), reason: None } };
        let (mut a, mut b) = (Screen::new(&w, vec![]).await, Screen::new(&w, vec![]).await);
        let (a, b) = tokio::join!(a.ask(answer(ChoiceKind::AllowOnce)), b.ask(answer(ChoiceKind::DenyOnce)));
        let no = Err(Problem::AlreadyAnswered);
        assert!((a == Ok(Reply::Ok) && b == no) || (a == no && b == Ok(Reply::Ok)), "{a:?} {b:?}");
        let all = w.at_rest(&chat);
        assert_eq!((ended(&all, true), ended(&all, false)), if b == no { (1, 0) } else { (0, 1) });
        assert_eq!(w.agent_got().iter().filter(|g| matches!(g.what, What::Answer { .. })).count(), 1);
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn a_chat_goes_on_after_a_crash_and_after_it_was_closed() {
    std::thread::scope(|s| for (talk, grok) in ALL { s.spawn(move || {
        let w = World::new(talk, asks(grok));
        let chat = w.start("hello");
        w.at_rest(&chat);
        w.loaf(&["send", &chat, "crash now"]);
        wait_for("the agent dies", || !w.line(&chat).running);
        let line = w.line(&chat);
        assert_eq!((line.state, line.asks.len()), (ChatState::Stopped, 0));
        // The second time there is nothing left to do.
        for _ in 0..2 { assert_eq!(w.loaf(&["resume", &chat]), json!({ "kind": "ok" })); }
        w.loaf(&["send", &chat, "still there"]);
        wait_for("it answers", || text(&w.history(&chat)).ends_with("You said: still there"));
        w.at_rest(&chat);
        w.loaf(&["close", &chat]);
        assert_eq!(w.loaf(&["resume", &chat]), json!({ "kind": "ok" }));
        let line = w.line(&chat);
        assert!(line.running && line.state != ChatState::Closed, "{line:?}");
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::RunStarted { resumed: true, .. })), 2);
        w.loaf(&["close", &chat]);
    }); });
}

/// The next one would most likely end the same way, so it isn't started for ever. The chat says that the message waits.
#[test]
fn an_agent_that_ends_before_its_first_turn_is_not_started_again_by_itself() {
    std::thread::scope(|s| for talk in [Talk::Claude, Talk::Acp] { s.spawn(move || {
        let w = World::new(talk, json!({}));
        let chat = w.start("hello");
        w.at_rest(&chat);
        w.loaf(&["close", &chat]);
        w.script(json!({ "wont_start": "it is broken" }));
        assert_eq!(w.loaf(&["resume", &chat])["kind"], "ok");
        wait_for("it ends", || !w.line(&chat).running);
        assert_eq!(w.loaf(&["send", &chat, "one"])["kind"], "accepted");
        let tail = w.at_rest(&chat);
        let starts = |all: &[Event]| count(all, |e| matches!(e, EventBody::RunStarted { .. }));
        let waits = |all: &[Event]| count(all, |e| matches!(e, EventBody::Notice { level: NoticeLevel::Warning, text } if text.starts_with("A message still waits")));
        assert_eq!((starts(&tail), waits(&tail)), (3, 1), "{tail:#?}");
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!((starts(&w.history(&chat)), w.line(&chat).running), (3, false));
        w.script(json!({}));
        w.loaf(&["send", &chat, "two"]);
        wait_for("both are answered", || text(&w.history(&chat)).ends_with("You said: one\nYou said: two"));
        w.loaf(&["close", &chat]);
    }); });
}

/// Neither Claude nor Grok ends its work in the background for a stop. Closing the chat does.
#[test]
fn a_stop_says_so_when_only_work_in_the_background_runs() {
    let w = World::new(Talk::Claude, json!({ "turns": [{ "when": "build", "do": [{ "raw": { "type": "system", "subtype": "background_tasks_changed", "tasks": [{ "task_id": "b1", "description": "A build" }] } }, { "text": "It runs." }] }] }));
    let chat = w.start("build it");
    wait_for("it waits for the build", || w.line(&chat).state == ChatState::Waiting);
    let no = w.loaf(&["stop", &chat]);
    assert!(no["problem"]["text"].as_str().is_some_and(|t| t.contains("close the chat")), "{no}");
    assert_eq!(w.line(&chat).state, ChatState::Waiting);
    assert_eq!(w.loaf(&["close", &chat]), json!({ "kind": "ok" }));
}

#[test]
fn a_message_that_waits_for_a_sign_in_goes_out_when_the_chat_is_resumed() {
    let w = World::new(Talk::Acp, json!({ "signed_out": true }));
    let chat = w.start("hello");
    wait_for("the agent is ended", || !w.line(&chat).running);
    w.script(json!({}));
    assert_eq!(w.loaf(&["resume", &chat]), json!({ "kind": "ok" }));
    wait_for("it is answered", || text(&w.history(&chat)) == "You said: hello");
    w.loaf(&["close", &chat]);
}
