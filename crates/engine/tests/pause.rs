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
