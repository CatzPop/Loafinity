//! Pausing all chats, and going on, also when the engine is ended right behind it.

mod world;

use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
use world::*;

/// Claude, plain ACP and Grok.
const ALL: [(Talk, bool); 3] = [(Talk::Claude, false), (Talk::Acp, false), (Talk::Acp, true)];

fn script(grok: bool) -> Value {
    let mut s = json!({ "turns": [
        { "when": "hang", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] },
        { "when": "run", "do": [{ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } }] },
        { "when": "slow", "do": [{ "text": "one moment" }, { "wait_for": "ask" }, { "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } }, { "wait_for": "end" }, { "text": "all of it" }] },
        { "when": "deaf", "do": [{ "text": "I hear nothing" }, { "tool": { "name": "Read", "output": "x" } }, { "hang": "deaf" }] },
    ] });
    if grok { s["grok"] = json!(true); }
    s
}
fn did(r: Result<Reply, Problem>) -> (Vec<ChatId>, Vec<ChatId>) { match r { Ok(Reply::Did { chats, left }) => (chats, left), r => panic!("{r:?}") } }
/// The messages the agents got, of all chats. The one of the engine as "GO ON".
fn got(w: &World) -> Vec<String> { w.agent_got().into_iter().filter_map(|g| match g.what { What::Message { text, .. } => Some(if text.starts_with("All chats were paused") { "GO ON".into() } else { text }), _ => None }).collect() }
fn works(w: &World, chat: &str) { wait_for("the turn begins", || count(&w.history(chat), |e| matches!(e, EventBody::TurnStarted)) == 1); }
fn stopped(w: &World, chat: &str) { wait_for("the turn is stopped", || count(&w.history(chat), |e| matches!(e, EventBody::TurnEnded { end: TurnEnd::Stopped, .. })) == 1); }

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_waits_is_held_over_a_restart_and_goes_first() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let (chat, idle) = (w.start("hang on"), w.start("hello"));
        w.at_rest(&idle);
        works(&w, &chat);
        w.loaf(&["send", &chat, "later", "--after-turn"]);
        let id: ChatId = chat.parse().unwrap();
        let mut s = Screen::new(&w, vec![]).await;
        let (command, all) = (CommandId::new(), (vec![id], vec![]));
        assert_eq!(did(s.ask_as(command, Command::PauseAll).await), all);
        assert_eq!(did(s.ask_as(command, Command::PauseAll).await), all, "the same command again");
        stopped(&w, &chat);
        for restart in [true, false] {
            let line = w.line(&chat);
            assert_eq!((line.paused, line.state, w.line(&idle).paused), (true, ChatState::Stopped, false), "{}", w.log());
            // It never left the engine.
            assert!(!got(&w).contains(&"later".into()) && count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::Sent, .. })) == 1);
            if restart { w.kill_engine(); w.start_engine(); w.at_rest(&chat); }
        }
        assert_eq!(did(Screen::new(&w, vec![]).await.ask(Command::GoOn).await), (vec![id], vec![]));
        wait_for("both are answered", || got(&w).len() == 4 && w.line(&chat).state == ChatState::Done);
        let line = w.line(&chat);
        assert_eq!((line.paused, got(&w).into_iter().filter(|m| m != "hello").collect::<Vec<_>>()), (false, ["hang on", "later", "GO ON"].map(String::from).to_vec()));
        assert_eq!(did(Screen::new(&w, vec![]).await.ask(Command::GoOn).await), (vec![], vec![]), "nothing is paused any more");
        for c in [&chat, &idle] { w.loaf(&["close", c]); }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_dies_right_after_the_pause_still_stops_the_turn() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let chat = w.start("hang on");
        works(&w, &chat);
        did(Screen::new(&w, vec![]).await.ask(Command::PauseAll).await);
        w.kill_engine();
        w.start_engine();
        stopped(&w, &chat);
        assert!(w.line(&chat).paused);
        // The user's own message lets it go on as well, without a word of the engine.
        w.loaf(&["send", &chat, "you there"]);
        wait_for("it is answered", || text(&w.history(&chat)).ends_with("You said: you there"));
        assert_eq!((w.line(&chat).paused, got(&w)), (false, vec!["hang on".into(), "you there".into()]));
        w.loaf(&["close", &chat]);
    }
}

/// Before the agent has heard of the stop.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_goes_on_also_when_it_was_only_just_paused() {
    for (talk, grok) in ALL {
        let w = World::new(talk, script(grok));
        let chat = w.start("hang on");
        works(&w, &chat);
        let mut s = Screen::new(&w, vec![]).await;
        did(s.ask(Command::PauseAll).await);
        assert_eq!(did(s.ask(Command::GoOn).await), (vec![chat.parse().unwrap()], vec![]));
        stopped(&w, &chat);
        wait_for("it goes on", || got(&w) == ["hang on", "GO ON"] && w.line(&chat).state == ChatState::Done);
        assert!(!w.line(&chat).paused);
        w.loaf(&["close", &chat]);
    }
}

/// A turn that the user stopped stays so: only the message goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_chat_in_which_only_a_message_waited_is_not_told_to_go_on() {
    let w = World::new(Talk::Claude, script(false));
    let chat = w.start("hang on");
    works(&w, &chat);
    w.loaf(&["stop", &chat]);
    stopped(&w, &chat);
    w.loaf(&["close", &chat]);
    let (id, mut s) = (chat.parse().unwrap(), Screen::new(&w, vec![]).await);
    // Its agent has to start first.
    s.ask(Command::Send { chat: id, text: "later".into(), attachments: vec![], when: When::Soon }).await.unwrap();
    assert_eq!(did(s.ask(Command::PauseAll).await), (vec![id], vec![]));
    assert_eq!(did(s.ask(Command::GoOn).await), (vec![id], vec![]));
    wait_for("it is answered", || text(&w.history(&chat)).ends_with("You said: later") && w.line(&chat).state == ChatState::Done);
    assert_eq!(got(&w), ["hang on", "later"]);
    w.loaf(&["close", &chat]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_stays_also_over_a_restart() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let chat = w.start("run it");
        w.at_rest(&chat);
        assert_eq!(did(Screen::new(&w, vec![]).await.ask(Command::PauseAll).await), (vec![], vec![]));
        // As when it asks while it is paused already: by a turn that began by itself.
        w.kill_engine();
        w.store().write(|w| w.pause(chat.parse().unwrap(), true)).unwrap();
        w.start_engine();
        let line = w.line(&chat);
        assert_eq!(w.loaf(&["answer", &chat, &line.asks[0].id.0, "--allow"]), json!({ "kind": "ok" }));
        w.at_rest(&chat);
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::AskGone { .. } | EventBody::TurnEnded { end: TurnEnd::Stopped, .. })), 0);
        w.loaf(&["close", &chat]);
        assert!(!w.line(&chat).paused);
    }
}

/// The engine died before the stop got there, and the agent asked while there was none. What the user allows then goes on, whatever becomes of the engine.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_that_came_while_no_engine_ran_stays_and_so_does_its_turn() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let chat = w.start("slow one");
        works(&w, &chat);
        w.kill_engine();
        w.store().write(|w| w.pause(chat.parse().unwrap(), true)).unwrap();
        w.go("ask");
        let logs = || std::fs::read_dir(w.runs()).unwrap().flatten().filter(|f| f.path().extension().is_some_and(|e| e == "log")).map(|f| String::from_utf8_lossy(&std::fs::read(f.path()).unwrap()).into_owned()).collect::<String>();
        wait_for("the agent asks", || ["can_use_tool", "request_permission"].iter().any(|a| logs().contains(a)));
        w.start_engine();
        w.at_rest(&chat);
        let line = w.line(&chat);
        assert_eq!((line.state, line.paused, line.asks.len()), (ChatState::YourTurn, true, 1), "{}", w.log());
        assert_eq!(w.loaf(&["answer", &chat, &line.asks[0].id.0, "--allow"]), json!({ "kind": "ok" }));
        wait_for("it works on", || count(&w.history(&chat), |e| matches!(e, EventBody::ToolEnded { .. })) == 1);
        w.kill_engine();
        w.start_engine();
        // A stop would be on its way before this one is.
        w.loaf(&["send", &chat, "later"]);
        w.go("end");
        wait_for("all is done", || w.line(&chat).state == ChatState::Done && text(&w.history(&chat)).ends_with("You said: later"));
        assert!(text(&w.history(&chat)).contains("all of it"));
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::AskGone { .. } | EventBody::TurnEnded { end: TurnEnd::Stopped, .. })), 0);
        assert_eq!(got(&w), ["slow one", "later"], "no turn was cut, so nobody tells it to go on");
        w.loaf(&["close", &chat]);
    }
}

/// Its agent hasn't even said yet that it stopped.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_the_user_is_just_stopping_is_not_told_to_go_on() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let chat = w.start("deaf one");
        wait_for("it is at work", || count(&w.history(&chat), |e| matches!(e, EventBody::ToolEnded { .. })) == 1);
        w.loaf(&["stop", &chat]);
        for restart in [false, true] {
            // A resume is answered when the log of the agent is read.
            if restart { w.kill_engine(); w.start_engine(); w.loaf(&["resume", &chat]); }
            let mut s = Screen::new(&w, vec![]).await;
            assert_eq!(did(s.ask(Command::PauseAll).await), (vec![], vec![chat.parse().unwrap()]), "it may still do something");
            assert_eq!(did(s.ask(Command::GoOn).await), (vec![], vec![]));
            assert!(!w.line(&chat).paused);
        }
        w.loaf(&["close", &chat]);
    }
}

/// Its message is held, however often all is paused, and goes alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_second_pause_does_not_take_a_turn_the_user_stops_for_its_own() {
    for (talk, grok) in ALL {
        let w = World::new(talk, script(grok));
        let chat = w.start("deaf one");
        wait_for("it is at work", || count(&w.history(&chat), |e| matches!(e, EventBody::ToolEnded { .. })) == 1);
        w.loaf(&["send", &chat, "later", "--after-turn"]);
        w.loaf(&["stop", &chat]);
        let mut s = Screen::new(&w, vec![]).await;
        for _ in 0..2 { did(s.ask(Command::PauseAll).await); }
        assert!(w.line(&chat).paused);
        did(s.ask(Command::GoOn).await);
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::MessageAdded { .. })), 2, "nobody tells it to go on");
        w.loaf(&["close", &chat]);
    }
}

/// The agent was given the message and says nothing of it yet. The engine dies, and still knows that the user stopped it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_before_the_turn_began_is_known_after_a_restart() {
    let mut w = World::new(Talk::Acp, json!({ "turns": [{ "when": "deaf", "do": [{ "hang": "deaf" }] }] }));
    let chat = w.start("deaf one");
    wait_for("it has the message", || got(&w).len() == 1);
    w.loaf(&["stop", &chat]);
    w.kill_engine();
    w.start_engine();
    w.loaf(&["resume", &chat]);
    let mut s = Screen::new(&w, vec![]).await;
    assert_eq!(did(s.ask(Command::PauseAll).await), (vec![], vec![chat.parse().unwrap()]));
    assert_eq!(did(s.ask(Command::GoOn).await), (vec![], vec![]));
    assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::MessageAdded { .. })), 1);
    w.loaf(&["close", &chat]);
}

/// The user goes on right after a restart, while nobody knows yet whether the stop got there. It goes out once, and so does the word to go on.
#[tokio::test(flavor = "multi_thread")]
async fn going_on_before_the_stop_went_out_stops_and_goes_on_once() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let chat = w.start("hang on");
        works(&w, &chat);
        w.kill_engine();
        w.store().write(|w| w.pause(chat.parse().unwrap(), true)).unwrap();
        w.start_engine();
        assert_eq!(did(Screen::new(&w, vec![]).await.ask(Command::GoOn).await), (vec![chat.parse().unwrap()], vec![]));
        wait_for("it goes on", || got(&w) == ["hang on", "GO ON"] && w.line(&chat).state == ChatState::Done);
        stopped(&w, &chat);
        w.loaf(&["close", &chat]);
    }
}

/// All goes on, but the last word in this chat is the user's stop.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_of_the_user_takes_back_the_word_to_go_on_that_still_waits() {
    for (talk, grok) in ALL {
        let w = World::new(talk, script(grok));
        let chat = w.start("deaf one");
        wait_for("it is at work", || count(&w.history(&chat), |e| matches!(e, EventBody::ToolEnded { .. })) == 1);
        let mut s = Screen::new(&w, vec![]).await;
        for c in [Command::PauseAll, Command::GoOn] { assert_eq!(did(s.ask(c).await), (vec![chat.parse().unwrap()], vec![])); }
        let taken_back = || count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::TakenBack, .. }));
        assert_eq!(taken_back(), 0);
        w.loaf(&["stop", &chat]);
        assert_eq!(taken_back(), 1);
        // And it stays the user's.
        assert_eq!(did(s.ask(Command::PauseAll).await), (vec![], vec![chat.parse().unwrap()]));
        w.loaf(&["close", &chat]);
    }
}

/// The user resumes one chat of those that are paused: what waits in it goes, and nothing else is said to its agent.
#[tokio::test(flavor = "multi_thread")]
async fn a_resume_takes_the_pause_away() {
    for (talk, grok) in ALL {
        let mut w = World::new(talk, script(grok));
        let chat = w.start("hang on");
        works(&w, &chat);
        w.loaf(&["send", &chat, "later", "--after-turn"]);
        did(Screen::new(&w, vec![]).await.ask(Command::PauseAll).await);
        stopped(&w, &chat);
        let (id, resume) = (CommandId::new(), Command::Resume { chat: chat.parse().unwrap() });
        assert_eq!(Screen::new(&w, vec![]).await.ask_as(id, resume.clone()).await, Ok(Reply::Ok));
        w.kill_engine();
        w.start_engine();
        assert_eq!(Screen::new(&w, vec![]).await.ask_as(id, resume).await, Ok(Reply::Ok));
        wait_for("it is answered", || text(&w.history(&chat)).ends_with("You said: later") && w.line(&chat).state == ChatState::Done);
        assert_eq!((w.line(&chat).paused, got(&w)), (false, vec!["hang on".into(), "later".into()]));
        w.loaf(&["close", &chat]);
    }
}
