//! What dies, what happens (`docs/design.md`), and the ways to send. A message is never lost, and never taken up twice.

mod world;

use loaf_core::{command::*, event::*, plugin::Env, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
use world::*;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Agent { Claude, Acp, Grok }
use Agent::*;
const ALL: [Agent; 3] = [Claude, Acp, Grok];

fn world(agent: Agent, mut script: Value) -> World {
    if agent == Grok { script["grok"] = json!(true); }
    let mut w = World::asleep(if agent == Claude { Talk::Claude } else { Talk::Acp }, script);
    // Else the engine looks for Claude's history in the real folder of the user.
    let env = Env([("CLAUDE_CONFIG_DIR".into(), w.dir.path().join("agent/home/.claude").to_str().unwrap().into())].into());
    let setup = AgentSetup { env, ..w.setup() };
    w.store().write(|s| s.save_agent(&setup)).unwrap();
    w.start_engine();
    w
}
fn each(all: impl IntoIterator<Item = Agent>, f: impl Fn(Agent) + Sync) { std::thread::scope(|s| for a in all { let f = &f; s.spawn(move || f(a)); }); }
fn ok() -> Value { json!({ "kind": "ok" }) }
fn send(w: &World, chat: &str, text: &str, how: &[&str]) -> String {
    let r = w.loaf(&[&["send", chat, text], how].concat());
    r["message"].as_str().unwrap_or_else(|| panic!("{r}")).into()
}
/// How far a message got, step by step.
fn way(w: &World, chat: &str, message: &str) -> Vec<MessageState> { w.history(chat).iter().filter_map(|e| match &e.body { EventBody::MessageMoved { message: m, state } if m.to_string() == message => Some(*state), _ => None }).collect() }
fn is(w: &World, chat: &str, message: &str, state: MessageState) -> bool { way(w, chat, message).last() == Some(&state) }
/// How often it came in, and how often the agent started on it. By its text: plain ACP has no ids.
fn got(w: &World, text: &str) -> (usize, usize) {
    let all = w.agent_got();
    (all.iter().filter(|g| matches!(&g.what, What::Message { text: t, .. } if t == text)).count(), all.iter().filter(|g| matches!(&g.what, What::TakenUp { text: t, .. } if t == text)).count())
}
fn dead(w: &World, chat: &str) { wait_for("its end is seen", || !w.line(chat).running); }
fn answered(w: &World, chat: &str, message: &str) { wait_for("it is answered", || is(w, chat, message, MessageState::Answered)); }
fn run_of(w: &World, chat: &str) -> String { w.history(chat).iter().rev().find_map(|e| match &e.body { EventBody::RunStarted { run, .. } => Some(run.to_string()), _ => None }).unwrap() }

/// From the end of its agent to the end of the story. `had`: the message is in the agent's own history.
fn goes_on(w: &World, agent: Agent, chat: &str, message: &str, text: &str, had: Option<bool>) {
    use MessageState::*;
    dead(w, chat);
    let line = w.line(chat);
    let (state, shown) = match (agent, had) { (Acp, _) | (Claude, None) => (Unclear, ChatState::YourTurn), (Grok, _) => (Sent, ChatState::Stopped), (Claude, Some(true)) => (TakenUp, ChatState::Stopped), (Claude, Some(false)) => (Waiting, ChatState::Stopped) };
    assert_eq!((way(w, chat, message).last(), line.state), (Some(&state), shown), "{agent:?} {text}: {:#?}\n{}", w.history(chat), w.log());
    let came = got(w, text).0;
    if state == Unclear { assert_eq!(w.loaf(&["settle", chat, message, if had == Some(true) { "--leave" } else { "--send-again" }]), ok()); }
    assert_eq!(w.loaf(&["resume", chat]), ok());
    if had == Some(true) {
        let end = if agent == Acp { TakenBack } else { TakenUp };
        wait_for("it is known", || is(w, chat, message, end));
        assert_eq!(w.line(chat).state, ChatState::Stopped, "{agent:?} {text}");
        let next = send(w, chat, "and on", &[]);
        answered(w, chat, &next);
        assert_eq!((way(w, chat, message).last(), got(w, text)), (Some(&end), (came, 1)), "{agent:?} {text}: sent again");
    } else {
        answered(w, chat, message);
        assert_eq!(got(w, text), (came + 1, 1), "{agent:?} {text}");
    }
    assert_eq!(w.loaf(&["close", chat]), ok());
}

#[test]
fn an_agent_that_dies_while_a_message_comes_in() {
    each(ALL, |agent| {
        let at = |at: &str| json!({ "when": at, "crash_at": at });
        let w = world(agent, json!({ "turns": [at("got"), at("half_history"), at("history")] }));
        // (What is left of a half line Claude may have read or not. Grok tells it when it opens the chat.)
        for (text, had) in [("got", Some(false)), ("half_history", if agent == Grok { Some(false) } else { None }), ("history", Some(true))] {
            let chat = w.start("hello");
            w.at_rest(&chat);
            let m = send(&w, &chat, text, &[]);
            goes_on(&w, agent, &chat, &m, text, had);
        }
    });
}

#[test]
fn an_agent_that_dies_while_the_engine_is_away() {
    each(ALL, |agent| {
        let mut w = world(agent, json!({ "turns": [{ "when": "slow", "do": [{ "tool": { "name": "Bash", "while_running": [{ "wait_for": "die" }, { "crash": {} }] } }] }] }));
        let chat = w.start("slow");
        wait_for("the turn begins", || w.line(&chat).state == ChatState::Working && got(&w, "slow").1 == 1);
        let m = send(&w, &chat, "later", &["--after-turn"]);
        let log = w.runs().join(format!("{}.log", run_of(&w, &chat)));
        w.kill_engine();
        w.go("die");
        wait_for("its keeper sees it end", || std::fs::read_to_string(&log).unwrap().contains(r#""kind":"ended""#));
        w.start_engine();
        dead(&w, &chat);
        // It never left the engine, so nobody needs to look for it.
        assert_eq!((way(&w, &chat, &m), w.line(&chat).state), (vec![], ChatState::Stopped));
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::Notice { text, .. } if text.starts_with("A message still waits"))), 1);
        assert_eq!(w.loaf(&["resume", &chat]), ok());
        answered(&w, &chat, &m);
        assert_eq!((got(&w, "later"), got(&w, "slow")), ((1, 1), (1, 1)));
        w.loaf(&["close", &chat]);
    });
}

#[test]
fn a_keeper_that_dies_with_a_message_on_its_way() {
    each(ALL, |agent| {
        let w = world(agent, json!({ "turns": [{ "when": "deaf", "do": [{ "text": "no more" }], "after": [{ "hang": "deaf" }] }] }));
        let chat = w.start("deaf");
        w.at_rest(&chat);
        let m = send(&w, &chat, "two", &[]);
        wait_for("the keeper has it", || std::fs::read_to_string(w.runs().join(format!("{}.log", run_of(&w, &chat)))).unwrap().contains(&m));
        assert_eq!(way(&w, &chat, &m), [MessageState::Sent]);
        // It has gone out, so it can't be taken back.
        assert_eq!(w.loaf(&["take-back", &chat, &m])["problem"]["kind"], "failed");
        kill_keeper(&run_of(&w, &chat));
        goes_on(&w, agent, &chat, &m, "two", Some(false));
    });
}

#[test]
fn a_screen_that_dies_changes_nothing() {
    let w = world(Claude, json!({ "turns": [{ "when": "slow", "do": [{ "text": "begun" }, { "wait_ms": 1000 }, { "text": "ended" }] }] }));
    let chat = w.start("slow");
    let mut watch = w.watch(&chat, &[]);
    watch.until(|m| matches!(m, FromEngine::Event { event: Event { body: EventBody::Text { .. }, .. } }));
    drop(watch);
    let all = w.at_rest(&chat);
    assert_eq!((text(&all).as_str(), w.line(&chat).state), ("begun\nended", ChatState::Done));
    w.loaf(&["close", &chat]);
}

#[test]
fn the_three_ways_to_send_into_a_turn() {
    each(ALL, |agent| {
        let w = world(agent, json!({ "turns": [
            { "when": "tool soon", "do": [{ "tool": { "name": "Bash", "while_running": [{ "wait_for": "soon" }] } }, { "text": "the end" }] },
            { "when": "tool after", "do": [{ "tool": { "name": "Bash", "while_running": [{ "wait_for": "after" }] } }, { "text": "the end" }] }, { "when": "hang", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] }] }));
        let chat = w.start("hello");
        w.at_rest(&chat);
        let begins = |text: &str| { let m = send(&w, &chat, text, &[]); wait_for("its turn begins", || is(&w, &chat, &m, MessageState::TakenUp)); m };
        for (text, how) in [("soon", None), ("after", Some("--after-turn"))] {
            let first = begins(&format!("tool {text}"));
            let m = send(&w, &chat, text, how.as_slice());
            // The tool runs until then.
            if agent == Claude && how.is_none() { wait_for("it comes in during the tool", || got(&w, text).0 == 1); }
            w.go(text);
            answered(&w, &chat, &m);
            answered(&w, &chat, &first);
            let all = w.history(&chat);
            let seq = |message: &str, state| all.iter().find(|e| matches!(&e.body, EventBody::MessageMoved { message: m, state: s } if m.to_string() == message && *s == state)).unwrap().seq;
            let over = all.iter().find(|e| e.seq > seq(&first, MessageState::TakenUp) && matches!(e.body, EventBody::TurnEnded { .. })).unwrap().seq;
            assert_eq!(seq(&m, MessageState::Sent) < over, agent == Claude && how.is_none(), "{agent:?} {text}: {all:#?}");
            assert_eq!(got(&w, text), (1, 1));
        }

        let first = begins("hang");
        let held = send(&w, &chat, "held", &["--after-turn"]);
        for _ in 0..2 { assert_eq!(w.loaf(&["take-back", &chat, &held]), ok()); }
        if agent == Acp {
            assert_eq!(w.loaf(&["send", &chat, "now", "--now"]), json!({ "kind": "problem", "problem": { "kind": "cannot_do" } }));
            assert_eq!(w.loaf(&["stop", &chat]), ok());
        } else {
            // The second one waits until the first has begun, and then breaks into that.
            let (one, two) = (send(&w, &chat, "hang now", &["--now"]), send(&w, &chat, "now", &["--now"]));
            answered(&w, &chat, &two);
            wait_for("the first one is over", || !matches!(way(&w, &chat, &one).last(), Some(MessageState::Sent | MessageState::TakenUp | MessageState::Waiting)));
            assert_eq!((got(&w, "hang now"), got(&w, "now")), ((1, 1), (1, 1)));
        }
        wait_for("the turn is over", || is(&w, &chat, &first, MessageState::Answered));
        assert_eq!((way(&w, &chat, &held), got(&w, "held")), (vec![MessageState::TakenBack], (0, 0)));
        w.loaf(&["close", &chat]);
    });
}

#[test]
fn an_unclear_message_is_settled_also_in_a_closed_chat_and_only_once() {
    let w = world(Acp, json!({ "turns": [{ "when": "got", "crash_at": "got" }] }));
    for again in [true, false] {
        let chat = w.start("hello");
        w.at_rest(&chat);
        let text = if again { "got one" } else { "got two" };
        let m = send(&w, &chat, text, &[]);
        dead(&w, &chat);
        assert_eq!(w.loaf(&["take-back", &chat, &m])["problem"]["kind"], "failed");
        assert_eq!(w.loaf(&["close", &chat]), ok());
        assert_eq!(w.line(&chat).state, ChatState::YourTurn, "a closed chat hides the question");
        let settle = |how| w.loaf(&["settle", &chat, &m, how]);
        assert_eq!(settle(if again { "--send-again" } else { "--leave" }), ok());
        for how in ["--send-again", "--leave"] { assert_eq!(settle(how)["problem"]["kind"], "already_answered"); }
        if again { answered(&w, &chat, &m); w.at_rest(&chat); }
        assert_eq!((w.line(&chat).state, got(&w, text)), if again { (ChatState::Done, (2, 1)) } else { (ChatState::Closed, (1, 0)) });
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn a_closed_chat_with_two_unclear_messages_is_opened_again() {
    for how in ["settle", "resume"] {
        let mut w = World::asleep(Talk::Acp, json!({}));
        let (chat, run, one) = w.half_started(&w.setup(), "one", true);
        let two = loaf_core::ids::MessageId::new();
        let unclear = |message| EventBody::MessageMoved { message, state: MessageState::Unclear };
        w.store().write(|s| s.add_events(chat, 1, vec![EventBody::MessageAdded { message: two, text: "two".into(), attachments: vec![] }, unclear(one), unclear(two), EventBody::RunEnded { run, end: RunEnd::Lost }, EventBody::Closed])).unwrap();
        w.start_engine();
        let (chat, one, two) = (chat.to_string(), one.to_string(), two.to_string());
        if how == "resume" { assert_eq!(w.loaf(&["resume", &chat]), ok()); }
        assert_eq!(w.loaf(&["settle", &chat, &one, "--send-again"]), ok());
        assert_eq!(w.loaf(&["settle", &chat, &two, "--leave"]), ok());
        answered(&w, &chat, &one);
        w.at_rest(&chat);
        assert_eq!((w.line(&chat).state, count(&w.history(&chat), |e| *e == EventBody::Reopened)), (ChatState::Done, 1), "{how}");
        w.loaf(&["close", &chat]);
    }
}
