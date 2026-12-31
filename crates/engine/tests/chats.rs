//! Whole chats: `loaf`, the engine, a keeper and a fake agent, each a program of its own.

mod world;

use loaf_core::{command::*, event::*, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::json;
use world::*;

const BOTH: [Talk; 2] = [Talk::Claude, Talk::Acp];

fn no_gaps(all: &[Event]) { assert!(all.iter().enumerate().all(|(i, e)| e.seq == i as u64 + 1), "{all:#?}"); }

#[test]
fn starts_streams_sends_stops_and_closes() {
    for talk in BOTH {
        let w = World::new(talk, json!({ "every_ms": 5, "turns": [{ "when": "greet", "do": [{ "text": "a greeting of a few words" }] }, { "when": "hang", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] }] }));
        assert!(matches!(&serde_json::from_value(w.loaf(&["agents"])).unwrap(), Reply::Agents { agents } if agents.iter().any(|a| a.id.0 == "fake" && a.found == Some(true) && a.env_names.is_empty())));
        let chat = w.start("greet me\nplease");
        let seen = w.watch(&chat, &["--until-rest"]).all();
        let saved = events(&seen);
        no_gaps(&saved);
        assert_eq!(text(&saved), "a greeting of a few words", "{talk:?}\n{}", w.log());
        let line = w.line(&chat);
        assert_eq!((line.title.as_str(), line.state, line.running), ("greet me", ChatState::Done, true));

        // Again, with the agent that is there; and live pieces add up to the finished block.
        let last = w.history(&chat).len() - 1;
        let mut watch = w.watch(&chat, &["--after", &last.to_string()]);
        // It has told the last event, so it is there before the turn begins: whoever comes later finds the text finished, and no live pieces.
        watch.until(|m| matches!(m, FromEngine::Event { .. }));
        assert_eq!(w.loaf(&["send", &chat, "greet me again"])["kind"], "accepted");
        let seen = watch.until(|m| matches!(m, FromEngine::Event { event: Event { body: EventBody::TurnEnded { .. }, .. } }));
        let live: String = seen.iter().filter_map(|m| match m { FromEngine::Live { live: Live::Text { piece, .. }, .. } => Some(piece.as_str()), _ => None }).collect();
        assert_eq!((live.as_str(), text(&events(&seen)).as_str()), ("a greeting of a few words", "a greeting of a few words"));
        let block = seen.iter().position(|m| matches!(m, FromEngine::Event { event: Event { body: EventBody::Text { .. }, .. } })).unwrap();
        assert!(!seen[block..].iter().any(|m| matches!(m, FromEngine::Live { .. })), "a live piece after its finished block");

        // Whoever comes in the middle gets the unfinished block first.
        w.loaf(&["send", &chat, "hang on"]);
        watch.until(|m| matches!(m, FromEngine::Live { live: Live::Text { piece, .. }, .. } if piece.contains("stay")));
        assert_eq!(w.line(&chat).state, ChatState::Working);
        assert_eq!(w.loaf(&["stop", &chat]), json!({ "kind": "ok" }));
        let all = w.at_rest(&chat);
        no_gaps(&all);
        assert!(all.iter().any(|e| matches!(e.body, EventBody::TurnEnded { end: TurnEnd::Stopped, .. })), "{all:#?}");
        // Nothing runs, so there is nothing to do.
        assert_eq!(w.loaf(&["stop", &chat]), json!({ "kind": "ok" }));

        assert_eq!(w.loaf(&["close", &chat]), json!({ "kind": "ok" }));
        let all = w.history(&chat);
        assert!(matches!(&all[all.len() - 2..], [Event { body: EventBody::RunEnded { end: RunEnd::Asked, .. }, .. }, Event { body: EventBody::Closed, .. }]), "{all:#?}");
        let line = w.line(&chat);
        assert_eq!((line.state, line.running), (ChatState::Closed, false));
        assert_eq!(count(&all, |e| matches!(e, EventBody::RunStarted { .. })), 1);
        let got = w.agent_got();
        assert_eq!((got.iter().filter(|g| matches!(g.what, What::Message { .. })).count(), got.iter().filter(|g| matches!(g.what, What::Stop)).count()), (3, 1), "{got:#?}");

        // A message opens it again, and the agent goes on with the same chat.
        assert_eq!(w.loaf(&["send", &chat, "greet me once more"])["kind"], "accepted");
        let all = w.at_rest(&chat);
        assert_eq!(count(&all, |e| matches!(e, EventBody::RunStarted { resumed: true, .. })), 1);
        assert_eq!((text(&all).matches("a greeting").count(), w.line(&chat).state), (3, ChatState::Done), "{}", w.log());
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn a_turn_goes_on_after_the_engine_was_ended_by_force() {
    for talk in BOTH {
        let numbers = |from: u64, to: u64| (from..=to).map(|n| format!("{n}\n")).collect::<String>();
        let mut steps = vec![json!({ "half_text": numbers(21, 30) }), json!({ "wait_for": "killed" }), json!({ "half_text": numbers(31, 60) }), json!({ "wait_for": "seen" }), json!({ "text": numbers(61, 400) })];
        // ACP has no ends of blocks, so there the numbers of two would stick together.
        steps.insert(0, if talk == Talk::Claude { json!({ "text": numbers(1, 20) }) } else { json!({ "half_text": numbers(1, 20) }) });
        let mut w = World::new(talk, json!({ "every_ms": 10, "turns": [{ "when": "count", "do": steps }] }));
        let chat = w.start("count for me");
        let mut watch = w.watch(&chat, &["--until-rest"]);
        // In the middle of a block: Claude's second one, and the only one of ACP.
        let mut live = String::new();
        let mut seen = watch.until(|m| { if let FromEngine::Live { live: Live::Text { piece, .. }, .. } = m { live += piece; } live.contains("30") });
        w.kill_engine();
        let said = || std::fs::read_dir(w.runs()).unwrap().map(|f| std::fs::read(f.unwrap().path()).unwrap().len()).sum::<usize>();
        let before = said();
        w.go("killed");
        wait_for("it goes on without an engine", || said() > before);
        w.start_engine();
        assert_eq!(w.line(&chat).state, ChatState::Working);
        w.go("seen");
        seen.extend(watch.all());
        let all = w.history(&chat);
        no_gaps(&all);
        // (It leaves at the end of the turn; that the message is answered comes right behind it.)
        let seen = events(&seen);
        assert!(all.len() - seen.len() <= 1 && all[..seen.len()] == seen, "who watched has seen every event once: {seen:#?}");
        let numbers: Vec<u64> = text(&all).split_whitespace().map(|n| n.parse().unwrap()).collect();
        assert_eq!(numbers, (1..=400).collect::<Vec<_>>(), "{}", w.log());
        assert_eq!((count(&all, |e| matches!(e, EventBody::RunStarted { .. })), count(&all, |e| matches!(e, EventBody::TurnEnded { end: TurnEnd::Finished, .. }))), (1, 1));
        assert_eq!(w.agent_got().iter().filter(|g| matches!(g.what, What::Message { .. })).count(), 1);
        // It can still be talked with.
        w.loaf(&["send", &chat, "hello"]);
        assert!(text(&w.at_rest(&chat)).ends_with("You said: hello"));
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn a_message_in_a_turn_and_one_for_after_it() {
    for talk in BOTH {
        let w = World::new(talk, json!({ "every_ms": 5, "turns": [{ "when": "count", "do": [{ "count": { "to": 100, "per_block": 20 } }] }] }));
        let chat = w.start("count for me");
        wait_for("the turn begins", || w.history(&chat).iter().any(|e| matches!(e.body, EventBody::TurnStarted)));
        for m in ["one", "two"] { assert_eq!(w.loaf(&["send", &chat, m, "--after-turn"])["kind"], "accepted"); }
        let all = w.at_rest(&chat);
        let sent: Vec<_> = all.iter().filter(|e| matches!(e.body, EventBody::MessageMoved { state: MessageState::Sent, .. })).map(|e| e.seq).collect();
        let ended = all.iter().find(|e| matches!(e.body, EventBody::TurnEnded { .. })).unwrap().seq;
        assert!(sent.len() == 3 && sent[0] < ended && ended < sent[1], "one for after the turn went into it: {sent:?}, {ended}");
        no_gaps(&all);
        let text = text(&all);
        assert!(text.contains("\n100") && text.find("You said: one") < text.find("You said: two") && text.contains("You said: one"), "{text}\n{}", w.log());
        wait_for("all three are answered", || count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::Answered, .. })) == 3);
        w.loaf(&["close", &chat]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_command_twice_does_it_once() {
    let w = World::new(Talk::Acp, json!({}));
    let chat: loaf_core::ids::ChatId = w.start("hello").parse().unwrap();
    w.at_rest(&chat.to_string());
    let (mut r, mut to) = loaf_pipe::connect(w.pipe(), SOON).await.unwrap();
    to.send(&ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch: vec![] }).await.unwrap();
    for command in [Command::Send { chat, text: "again".into(), attachments: vec![], when: When::Soon }, Command::Stop { chat }, Command::Close { chat }] {
        let id = loaf_core::ids::CommandId::new();
        for _ in 0..2 { to.send(&ToEngine::Do { id, command: command.clone() }).await.unwrap(); }
        let mut answers = vec![];
        while answers.len() < 2 { if let FromEngine::Answer { id: of, result } = tokio::time::timeout(SOON, r.next()).await.expect("no answer").unwrap().unwrap() { assert_eq!(of, id); answers.push(result.unwrap()); } }
        assert_eq!(answers[0], answers[1]);
        if matches!(command, Command::Send { .. }) { w.at_rest(&chat.to_string()); }
    }
    let all = w.history(&chat.to_string());
    assert_eq!((count(&all, |e| matches!(e, EventBody::MessageAdded { .. })), count(&all, |e| matches!(e, EventBody::Closed))), (2, 1));
}

#[test]
fn an_agent_that_could_not_sign_in_is_ended_and_the_next_message_starts_a_new_one() {
    for grok in [false, true] {
        let w = World::new(Talk::Acp, json!({ "signed_out": true, "grok": grok }));
        let chat = w.start("hello");
        wait_for("the agent is ended", || !w.line(&chat).running);
        assert_eq!(w.line(&chat).state, ChatState::Stopped);
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::Notice { text, .. } if text.contains("still waits"))), 1, "nobody is told that the message waits");
        w.script(json!({ "grok": grok }));
        assert_eq!(w.loaf(&["send", &chat, "again"])["kind"], "accepted");
        wait_for("both are answered", || count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::Answered, .. })) == 2);
        let all = w.history(&chat);
        let text = text(&all);
        assert!(text.find("You said: hello") < text.find("You said: again") && text.contains("You said: hello"), "{text}");
        assert_eq!(count(&all, |e| matches!(e, EventBody::RunStarted { .. })), 2);
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn the_input_of_a_tool_that_was_stopped_is_forgotten() {
    let part = |event| json!({ "raw": { "type": "stream_event", "event": event } });
    let w = World::new(Talk::Claude, json!({ "turns": [{ "when": "use", "do": [
        part(json!({ "type": "message_start", "message": { "id": "m1" } })), part(json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": "t1", "name": "Bash" } })),
        part(json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "input_json_delta", "partial_json": "{\"comm" } })), { "hang": "quiet" }] }] }));
    let is_tool = |m: &FromEngine| matches!(m, FromEngine::Live { live: Live::Tool { .. }, .. });
    let chat = w.start("use a tool");
    // Whoever comes while it is being written gets it.
    w.watch(&chat, &[]).until(is_tool);
    w.loaf(&["stop", &chat]);
    w.at_rest(&chat);
    let mut watch = w.watch(&chat, &[]);
    watch.until(|m| matches!(m, FromEngine::Event { event: Event { body: EventBody::TurnEnded { .. }, .. } }));
    w.loaf(&["send", &chat, "hello"]);
    let seen = watch.until(|m| matches!(m, FromEngine::Event { event: Event { body: EventBody::TurnEnded { .. }, .. } }));
    assert!(!seen.iter().any(is_tool), "{seen:#?}");
    w.loaf(&["close", &chat]);
}

#[test]
fn a_run_whose_keeper_was_never_started_gets_one_after_a_restart() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let chat = w.half_started(&w.setup(), "hello", false).0.to_string();
    w.start_engine();
    let all = w.at_rest(&chat);
    assert!(text(&all) == "You said: hello" && w.line(&chat).running, "{all:#?}");
    w.loaf(&["close", &chat]);
}

#[test]
fn an_agent_that_cannot_be_read_holds_up_only_its_own_chats() {
    let mut w = World::new(Talk::Acp, json!({}));
    let good = w.start("hello");
    w.at_rest(&good);
    w.kill_engine();
    let other = AgentSetup { id: "other".into(), ..w.setup() };
    w.store().write(|w| w.save_agent(&other)).unwrap();
    let bad = w.half_started(&other, "hello", false).0.to_string();
    assert_eq!(rusqlite::Connection::open(w.db()).unwrap().execute("UPDATE agents SET setup = '{}' WHERE id = 'other'", []).unwrap(), 1);
    w.start_engine();
    w.loaf(&["send", &good, "still there"]);
    assert!(text(&w.at_rest(&good)).ends_with("You said: still there"));
    // Its agent may be at work, so it gets no second one.
    assert!(w.line(&bad).running);
    assert_ne!(w.loaf(&["send", &bad, "hello"])["kind"], "accepted");
    let shop = w.dir.path().join("shop");
    let no = w.loaf(&["start", "other", "hello", "--folder", shop.to_str().unwrap()]).to_string();
    assert!(no.contains("can't be read"), "{no}");
    assert_eq!(count(&w.history(&bad), |e| matches!(e, EventBody::RunStarted { .. })), 1);
    assert!(w.agent_got().iter().filter(|g| matches!(g.what, What::Started { .. })).count() == 1);
    w.loaf(&["close", &good]);
}

#[test]
fn nothing_is_lost_while_the_history_cannot_be_saved() {
    let w = World::new(Talk::Claude, json!({ "every_ms": 10, "turns": [{ "when": "count", "do": [{ "count": { "to": 5 } }, { "wait_for": "locked" }, { "count": { "from": 6, "to": 200, "per_block": 5 } }] }] }));
    let chat = w.start("count for me");
    let mut watch = w.watch(&chat, &["--until-rest"]);
    let mut seen = watch.until(|m| matches!(m, FromEngine::Event { event: Event { body: EventBody::Text { .. }, .. } }));
    // Longer than the engine waits for a lock.
    let other = rusqlite::Connection::open(w.db()).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    w.go("locked");
    wait_for("the engine can't save", || w.log().contains("isn't saved yet"));
    other.execute_batch("ROLLBACK").unwrap();
    seen.extend(watch.all());
    let (all, seen) = (w.history(&chat), events(&seen));
    no_gaps(&all);
    assert!(all.len() - seen.len() <= 1 && all[..seen.len()] == seen, "who watched has seen every event once: {seen:#?}");
    assert_eq!(text(&all).split_whitespace().map(|n| n.parse().unwrap()).collect::<Vec<u64>>(), (1..=200).collect::<Vec<_>>());
    w.loaf(&["close", &chat]);
}
