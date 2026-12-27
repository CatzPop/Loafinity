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
        assert!(matches!(&serde_json::from_value(w.loaf(&["agents"])).unwrap(), Reply::Agents { agents } if agents.len() == 1 && agents[0].found && agents[0].env_names.is_empty()));
        let chat = w.start("greet me\nplease");
        let seen = w.watch(&chat, &["--until-rest"]).all();
        let saved = events(&seen);
        no_gaps(&saved);
        assert_eq!(text(&saved), "a greeting of a few words", "{talk:?}\n{}", w.log());
        let line = w.line(&chat);
        assert_eq!((line.title.as_str(), line.state, line.running), ("greet me", ChatState::Done, true));

        // Again, with the agent that is there; and live pieces add up to the finished block.
        let last = w.history(&chat).len().to_string();
        let mut watch = w.watch(&chat, &["--after", &last]);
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
        // ACP has no ends of blocks, so there the numbers of two would stick together.
        let per_block = if talk == Talk::Claude { 20 } else { 400 };
        let mut w = World::new(talk, json!({ "every_ms": 10, "turns": [{ "when": "count", "do": [{ "count": { "to": 400, "per_block": per_block } }] }] }));
        let chat = w.start("count for me");
        let mut watch = w.watch(&chat, &["--until-rest"]);
        // In the middle of a block: Claude's second one, and the only one of ACP.
        let mut live = String::new();
        let mut seen = watch.until(|m| { if let FromEngine::Live { live: Live::Text { piece, .. }, .. } = m { live += piece; } live.contains("30") });
        w.kill_engine();
        w.start_engine();
        assert_eq!(w.line(&chat).state, ChatState::Working, "the turn was over too early to prove anything");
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
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::Sent, .. })), 1);
        let all = w.at_rest(&chat);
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
    let (mut r, mut to) = loaf_pipe::connect(w.pipe(), std::time::Duration::from_secs(20)).await.unwrap();
    to.send(&ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch: vec![] }).await.unwrap();
    for command in [Command::Send { chat, text: "again".into(), attachments: vec![], when: When::Soon }, Command::Stop { chat }, Command::Close { chat }] {
        let id = loaf_core::ids::CommandId::new();
        for _ in 0..2 { to.send(&ToEngine::Do { id, command: command.clone() }).await.unwrap(); }
        let mut answers = vec![];
        while answers.len() < 2 { if let FromEngine::Answer { id: of, result } = r.next().await.unwrap().unwrap() { assert_eq!(of, id); answers.push(result.unwrap()); } }
        assert_eq!(answers[0], answers[1]);
        if matches!(command, Command::Send { .. }) { w.at_rest(&chat.to_string()); }
    }
    let all = w.history(&chat.to_string());
    assert_eq!((count(&all, |e| matches!(e, EventBody::MessageAdded { .. })), count(&all, |e| matches!(e, EventBody::Closed))), (2, 1));
}
