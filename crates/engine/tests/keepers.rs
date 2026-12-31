//! The engine and somebody who plays the keeper, so that a test decides what it says and when.

mod world;

use loaf_core::{command::*, event::*, ids::*, keeper::{self, *}, plugin::Env};
use serde_json::json;
use std::{time::Duration};
use world::*;

/// A folder that isn't there.
const MORE: &str = if cfg!(windows) { "C:/more" } else { "/no/more" };

async fn next<T: serde::de::DeserializeOwned>(r: &mut loaf_pipe::Reader) -> T { tokio::time::timeout(SOON, r.next()).await.expect("nothing comes").unwrap().expect("hung up") }

/// An engine that connects, and from where on it wants to read.
async fn engine(l: &mut loaf_pipe::Listener) -> (loaf_pipe::Reader, loaf_pipe::Writer, u64) {
    let (mut r, w) = tokio::time::timeout(SOON, l.accept()).await.expect("no engine comes").unwrap();
    assert!(matches!(next(&mut r).await, ToKeeper::Hello { .. }));
    let ToKeeper::ReadFrom { pos } = next(&mut r).await else { panic!("no `ReadFrom`") };
    (r, w, pos)
}
async fn deliver(r: &mut loaf_pipe::Reader) -> (LineId, String) { match next(r).await { ToKeeper::Deliver { id, line } => (id, line), m => panic!("{m:?}") } }

async fn connect(w: &World, watch: Vec<ChatId>) -> (loaf_pipe::Reader, loaf_pipe::Writer) { hello(w.pipe(), watch).await }
fn record(pos: u64, what: Said) -> FromKeeper { FromKeeper::Record { record: Record { pos, at: 1, what } } }
fn says(pos: u64, line: serde_json::Value) -> FromKeeper { record(pos, Said::In { line: line.to_string(), cut: false }) }
/// Claude is ready after three records.
async fn begins(to: &mut loaf_pipe::Writer, run: RunId, chat: ChatId) { begins_with(to, run, chat, 3).await }
/// `last`: how far the log goes already. The rest comes from the test.
async fn begins_with(to: &mut loaf_pipe::Writer, run: RunId, chat: ChatId, last: u64) { begins_as(to, run, chat, last, NOBODY).await }
async fn begins_as(to: &mut loaf_pipe::Writer, run: RunId, chat: ChatId, last: u64, pid: u32) {
    let init = json!({ "type": "control_request", "request_id": "init", "request": { "subtype": "initialize" } }).to_string();
    let ready = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "init", "response": { "models": [] } } });
    to.send(&FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last, running: true }).await.unwrap();
    for m in [record(1, Said::Started { pid }), record(2, Said::Out { id: "init".into(), line: init }), says(3, ready)] { to.send(&m).await.unwrap(); }
}

/// Records 4 to 7: the first message and its whole turn.
fn one_turn(message: MessageId) -> [FromKeeper; 4] {
    let moved = |state: &str| json!({ "type": "command_lifecycle", "command_uuid": message, "state": state });
    [record(4, Said::Out { id: format!("message:{message}").as_str().into(), line: json!({ "type": "user", "uuid": message }).to_string() }), says(5, moved("started")), says(6, json!({ "type": "result", "subtype": "success" })), says(7, moved("completed"))]
}
/// Records 4 and 5: the first message, and Claude asks something.
fn asks(message: MessageId) -> [FromKeeper; 2] {
    let ask = json!({ "type": "control_request", "request_id": "q1", "request": { "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "echo hi" }, "tool_use_id": "t1" } });
    [record(4, Said::Out { id: format!("message:{message}").as_str().into(), line: json!({ "type": "user", "uuid": message }).to_string() }), says(5, ask)]
}
async fn play(to: &mut loaf_pipe::Writer, all: impl IntoIterator<Item = FromKeeper>) { for m in all { to.send(&m).await.unwrap(); } }
async fn tell(say: &mut loaf_pipe::Writer, command: Command) -> CommandId { let id = CommandId::new(); say.send(&ToEngine::Do { id, command }).await.unwrap(); id }
async fn answered(screen: &mut loaf_pipe::Reader) -> (CommandId, Result<Reply, Problem>) { loop { if let FromEngine::Answer { id, result } = next(screen).await { return (id, result); } } }
fn is_answered(w: &World, chat: &str) -> bool { w.history(chat).iter().any(|e| matches!(e.body, EventBody::MessageMoved { state: MessageState::Answered, .. })) }
fn starts(all: &[Event]) -> usize { count(all, |e| matches!(e, EventBody::RunStarted { .. })) }
fn still_waits(all: &[Event]) -> usize { count(all, |e| matches!(e, EventBody::Notice { text, .. } if text.starts_with("A message still waits"))) }

#[tokio::test(flavor = "multi_thread")]
async fn a_message_for_after_the_turn_waits_for_one_that_is_on_its_way() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    let (mut screen, mut say) = connect(&w, vec![chat]).await;
    say.send(&ToEngine::Do { id: CommandId::new(), command: Command::Send { chat, text: "two".into(), attachments: vec![], when: When::After } }).await.unwrap();
    let second = loop { if let FromEngine::Answer { result, .. } = next(&mut screen).await { let Ok(Reply::Accepted { message }) = result else { panic!("{result:?}") }; break message; } };
    begins(&mut to, run, chat).await;
    let (id, line) = deliver(&mut r).await;
    assert_eq!(id.0, format!("message:{first}"));
    // Claude has it, and its turn hasn't begun yet. The notice shows that the engine has read this far.
    to.send(&record(4, Said::Out { id, line })).await.unwrap();
    to.send(&record(5, Said::Err { line: "a word".into() })).await.unwrap();
    while !matches!(next(&mut screen).await, FromEngine::Event { event: Event { body: EventBody::Notice { .. }, .. } }) {}
    assert!(tokio::time::timeout(Duration::from_millis(500), r.next::<ToKeeper>()).await.is_err(), "the second one goes into the turn of the first");
    let moved = |state: &str| json!({ "type": "command_lifecycle", "command_uuid": first, "state": state });
    for m in [says(6, moved("started")), says(7, json!({ "type": "result", "subtype": "success" })), says(8, moved("completed"))] { to.send(&m).await.unwrap(); }
    assert_eq!(deliver(&mut r).await.0.0, format!("message:{second}"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_after_a_restart_comes_behind_its_message_and_outlives_a_lost_connection() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, message) = w.half_started(&w.setup(), "hello", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, pos) = engine(&mut l).await;
    assert_eq!(pos, 1);

    // The user stops it before the engine has read the log.
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let (stop, list) = (CommandId::new(), CommandId::new());
    say.send(&ToEngine::Do { id: stop, command: Command::Stop { chat } }).await.unwrap();
    say.send(&ToEngine::Do { id: list, command: Command::List }).await.unwrap();
    loop { if let FromEngine::Answer { id, .. } = next(&mut screen).await { assert_eq!(id, list, "the stop is answered before the agent has it"); break; } }

    let hello = |last| FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last, running: true };
    begins(&mut to, run, chat).await;
    let (id, line) = deliver(&mut r).await;
    assert_eq!(id.0, format!("message:{message}"), "{line}");
    to.send(&record(4, Said::Out { id, line })).await.unwrap();
    let first = deliver(&mut r).await;
    assert_eq!(first.0.0, format!("stop:{stop}"));

    // Lost before the keeper had the stop: it comes again, and only what is new is read.
    drop((r, to));
    let (mut r, mut to, pos) = engine(&mut l).await;
    assert_eq!(pos, 5);
    to.send(&hello(4)).await.unwrap();
    let again = deliver(&mut r).await;
    assert_eq!(again, first);
    to.send(&record(5, Said::Out { id: again.0, line: again.1 })).await.unwrap();
    loop { if let FromEngine::Answer { id, result } = next(&mut screen).await { assert_eq!((id, result), (stop, Ok(Reply::Ok))); break; } }
    to.send(&record(6, Said::Ended { code: Some(0), asked: false })).await.unwrap();
    let chat = chat.to_string();
    wait_for("the end is saved", || !w.line(&chat).running);
}

/// The engine died before the stop got there, and gives it again by itself. So does the screen, with the same command. Then the agent ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_is_given_again_from_two_sides_is_one() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "hello", true);
    let stop = CommandId::new();
    w.store().write(|w| w.stop(chat, stop)).unwrap();
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins(&mut to, run, chat).await;
    let (id, line) = deliver(&mut r).await;
    to.send(&record(4, Said::Out { id, line })).await.unwrap();
    assert_eq!(deliver(&mut r).await.0.0, format!("stop:{stop}"));
    let (mut screen, mut say) = connect(&w, vec![]).await;
    say.send(&ToEngine::Do { id: stop, command: Command::Stop { chat } }).await.unwrap();
    // Answered behind it, so the engine has the stop.
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list);
    to.send(&record(5, Said::Ended { code: Some(0), asked: false })).await.unwrap();
    assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)), "{}", w.log());
    assert!(!w.line(&chat.to_string()).running);
}

/// Claude says no, or has nothing to stop yet and begins the turn right after. Then the next pause stops it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_stopped_nothing_does_not_hold_for_the_turn() {
    for how in ["error", "success"] {
        let mut w = World::asleep(Talk::Claude, json!({}));
        let (chat, run, message) = w.half_started(&w.setup(), "hello", true);
        let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
        w.start_engine();
        let (mut r, mut to, _) = engine(&mut l).await;
        let (mut screen, mut say) = connect(&w, vec![]).await;
        begins(&mut to, run, chat).await;
        let (id, line) = deliver(&mut r).await;
        to.send(&record(4, Said::Out { id, line })).await.unwrap();
        let stop = tell(&mut say, Command::Stop { chat }).await;
        let (id, line) = deliver(&mut r).await;
        assert_eq!(id.0, format!("stop:{stop}"));
        to.send(&record(5, Said::Out { id, line })).await.unwrap();
        assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)));
        let reply = json!({ "type": "control_response", "response": { "subtype": how, "request_id": format!("stop:{stop}"), "error": "made up" } });
        play(&mut to, [says(6, reply), says(7, json!({ "type": "command_lifecycle", "command_uuid": message, "state": "started" }))]).await;
        wait_for("its turn begins", || count(&w.history(&chat.to_string()), |e| matches!(e, EventBody::TurnStarted)) == 1);
        let pause = tell(&mut say, Command::PauseAll).await;
        assert_eq!(answered(&mut screen).await, (pause, Ok(Reply::Did { chats: vec![chat], left: vec![] })), "{how}");
        let again = deliver(&mut r).await.0.0;
        assert!(again.starts_with("stop:") && again != format!("stop:{stop}"), "{how}: {again}");
    }
}

/// The same while no engine ran, and the screen asks its stop again before the next one has read the log.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_met_the_next_turn_without_an_engine_is_the_users_when_it_is_asked_again() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, message) = w.half_started(&w.setup(), "hello", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    let moved = |m: MessageId, state: &str| json!({ "type": "command_lifecycle", "command_uuid": m, "state": state });
    let (stop, second) = (CommandId::new(), MessageId::new());
    let user = |m: MessageId| Said::Out { id: format!("message:{m}").as_str().into(), line: json!({ "type": "user", "uuid": m }).to_string() };
    // What the last engine saved: the first turn runs, and the user stops it.
    w.store().write(|w| { w.add_events(chat, 1, vec![EventBody::MessageMoved { message, state: MessageState::TakenUp }, EventBody::TurnStarted])?; w.stop(chat, stop) }).unwrap();
    w.start_engine();
    let (_r, mut to, _) = engine(&mut l).await;
    let (mut screen, mut say) = connect(&w, vec![]).await;
    say.send(&ToEngine::Do { id: stop, command: Command::Stop { chat } }).await.unwrap();
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list);
    begins_with(&mut to, run, chat, 10).await;
    let line = json!({ "type": "control_request", "request_id": format!("stop:{stop}"), "request": { "subtype": "interrupt" } }).to_string();
    play(&mut to, [record(4, user(message)), says(5, moved(message, "started")), record(6, user(second)), says(7, json!({ "type": "result", "subtype": "success" })), says(8, moved(message, "completed")), says(9, moved(second, "started")), record(10, Said::Out { id: format!("stop:{stop}").as_str().into(), line })]).await;
    assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)));
    let pause = tell(&mut say, Command::PauseAll).await;
    assert_eq!(answered(&mut screen).await, (pause, Ok(Reply::Did { chats: vec![], left: vec![chat] })));
}

/// All is paused while the user's stop is on its way to a message whose turn hasn't begun. Claude has nothing to stop yet: then the pause still stops the turn.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_stop_that_stops_nothing_does_not_take_the_place_of_the_pauses() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, message) = w.half_started(&w.setup(), "hello", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    let (mut screen, mut say) = connect(&w, vec![]).await;
    begins(&mut to, run, chat).await;
    let moved = |m: MessageId, state: &str| json!({ "type": "command_lifecycle", "command_uuid": m, "state": state });
    let (id, line) = deliver(&mut r).await;
    play(&mut to, [record(4, Said::Out { id, line }), says(5, moved(message, "started"))]).await;
    tell(&mut say, Command::Send { chat, text: "two".into(), attachments: vec![], when: When::Soon }).await;
    assert!(matches!(answered(&mut screen).await.1, Ok(Reply::Accepted { .. })));
    let (id, line) = deliver(&mut r).await;
    to.send(&record(6, Said::Out { id, line })).await.unwrap();
    let stop = tell(&mut say, Command::Stop { chat }).await;
    let (id, line) = deliver(&mut r).await;
    play(&mut to, [says(7, json!({ "type": "result", "subtype": "success" })), says(8, moved(message, "completed"))]).await;
    wait_for("the first turn ends", || is_answered(&w, &chat.to_string()));
    let pause = tell(&mut say, Command::PauseAll).await;
    assert_eq!(answered(&mut screen).await, (pause, Ok(Reply::Did { chats: vec![chat], left: vec![] })));
    let yes = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": format!("stop:{stop}") } });
    to.send(&record(9, Said::Out { id, line })).await.unwrap();
    assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)));
    to.send(&says(10, yes)).await.unwrap();
    let next = deliver(&mut r).await.0.0;
    assert!(next.starts_with("stop:") && next != format!("stop:{stop}"), "{next}");
}

/// The first turn ends just as the user stops it, and the stop meets the next one. That is the user's too, also when all is paused before it is there.
/// But a turn that begins behind the stop isn't stopped by it.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_comes_too_late_is_the_users_only_for_a_turn_it_meets() {
    for (meets, early) in [(true, false), (true, true), (false, false)] {
        let mut w = World::asleep(Talk::Claude, json!({}));
        let (chat, run, message) = w.half_started(&w.setup(), "hello", true);
        let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
        w.start_engine();
        let (mut r, mut to, _) = engine(&mut l).await;
        let (mut screen, mut say) = connect(&w, vec![]).await;
        begins(&mut to, run, chat).await;
        let (id, line) = deliver(&mut r).await;
        let moved = |m: MessageId, state: &str| json!({ "type": "command_lifecycle", "command_uuid": m, "state": state });
        play(&mut to, [record(4, Said::Out { id, line }), says(5, moved(message, "started"))]).await;
        tell(&mut say, Command::Send { chat, text: "two".into(), attachments: vec![], when: if meets { When::Soon } else { When::After } }).await;
        let (_, Ok(Reply::Accepted { message: second })) = answered(&mut screen).await else { panic!("not accepted") };
        if meets { let (id, line) = deliver(&mut r).await; to.send(&record(6, Said::Out { id, line })).await.unwrap(); } else { to.send(&record(6, Said::Err { line: "a word".into() })).await.unwrap(); }
        let stop = tell(&mut say, Command::Stop { chat }).await;
        let (id, line) = deliver(&mut r).await;
        assert_eq!(id.0, format!("stop:{stop}"));
        play(&mut to, [says(7, json!({ "type": "result", "subtype": "success" })), says(8, moved(message, "completed"))]).await;
        wait_for("the first turn ends", || is_answered(&w, &chat.to_string()));
        if meets { to.send(&says(9, moved(second, "started"))).await.unwrap(); } else { to.send(&record(9, Said::Err { line: "a word".into() })).await.unwrap(); }
        let turns = || count(&w.history(&chat.to_string()), |e| matches!(e, EventBody::TurnStarted));
        if meets { wait_for("the next turn begins", || turns() == 2); }
        if early { let pause = tell(&mut say, Command::PauseAll).await; assert_eq!(answered(&mut screen).await, (pause, Ok(Reply::Did { chats: vec![chat], left: vec![] }))); }
        to.send(&record(10, Said::Out { id, line })).await.unwrap();
        if meets {
            assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)));
            let pause = tell(&mut say, Command::PauseAll).await;
            assert_eq!(answered(&mut screen).await, (pause, Ok(Reply::Did { chats: vec![], left: vec![chat] })), "{early}");
        } else {
            assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)));
            assert_eq!(deliver(&mut r).await.0.0, format!("message:{second}"));
            let pause = tell(&mut say, Command::PauseAll).await;
            assert_eq!(answered(&mut screen).await, (pause, Ok(Reply::Did { chats: vec![chat], left: vec![] })), "it began behind the stop");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_for_an_idle_agent_that_turns_out_dead_starts_the_next_one() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins(&mut to, run, chat).await;
    let (id, line) = deliver(&mut r).await;
    let moved = |state: &str| json!({ "type": "command_lifecycle", "command_uuid": first, "state": state });
    for m in [record(4, Said::Out { id, line }), says(5, moved("started")), says(6, json!({ "type": "result", "subtype": "success" })), says(7, moved("completed"))] { to.send(&m).await.unwrap(); }
    let name = chat.to_string();
    wait_for("it is answered", || w.history(&name).iter().any(|e| matches!(e.body, EventBody::MessageMoved { state: MessageState::Answered, .. })));
    // As after a restart of the PC: the message comes before the engine has read that the agent is dead.
    w.kill_engine();
    drop((r, to));
    w.start_engine();
    let (_r, mut to, _) = engine(&mut l).await;
    assert_eq!(w.loaf(&["send", &name, "two"])["kind"], "accepted");
    begins_with(&mut to, run, chat, 8).await;
    let line = json!({ "type": "user", "uuid": first }).to_string();
    for m in [record(4, Said::Out { id: format!("message:{first}").as_str().into(), line }), says(5, moved("started")), says(6, json!({ "type": "result", "subtype": "success" })), says(7, moved("completed")), record(8, Said::Ended { code: Some(0), asked: false })] { to.send(&m).await.unwrap(); }
    wait_for("the next one answers", || text(&w.history(&name)) == "You said: two");
    let all = w.history(&name);
    let end = all.iter().position(|e| matches!(e.body, EventBody::RunEnded { .. })).unwrap();
    assert!(matches!(all[end + 1].body, EventBody::RunStarted { .. }), "{all:#?}");
    w.loaf(&["close", &name]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_the_keeper_did_not_get_is_given_again() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "one", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let ask = json!({ "type": "control_request", "request_id": "q1", "request": { "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "echo hi" }, "tool_use_id": "t1" } });
    let asked: AskId = format!("{run}:q1").as_str().into();
    let choice = |id: &str| Command::Answer { chat, ask: asked.clone(), answer: Answer::Choice { id: id.into(), reason: None } };
    let (mut lines, allow) = (vec![], CommandId::new());
    let mut kept = vec![];
    for round in 0..2 {
        let (mut r, mut to, _) = engine(&mut l).await;
        begins_with(&mut to, run, chat, if round == 0 { 3 } else { 5 }).await;
        let (id, line) = if round == 0 { deliver(&mut r).await } else { lines.remove(0) };
        for m in [record(4, Said::Out { id: id.clone(), line: line.clone() }), says(5, ask.clone())] { to.send(&m).await.unwrap(); }
        if round == 0 {
            lines.push((id, line));
            wait_for("it asks", || !w.line(&chat.to_string()).asks.is_empty());
            let mut s = Screen::new(&w, vec![]).await;
            assert_eq!(s.ask(choice("no such choice")).await, Err(Problem::CannotDo), "a wrong answer uses the question up");
            let (screen, mut say) = connect(&w, vec![]).await;
            say.send(&ToEngine::Do { id: allow, command: choice("allow") }).await.unwrap();
            kept.push((screen, say));
            lines.push(deliver(&mut r).await);
            assert_eq!(s.ask(choice("deny")).await, Err(Problem::AlreadyAnswered));
            w.kill_engine();
            // Another chat, with an answer that can't be read.
            let other = ChatId::new();
            w.store().write(|s| { let project = s.project_for(w.dir.path())?.id; s.add_chat(&loaf_store::NewChat { id: other, project, agent: "fake".into(), at: 1 }) }).unwrap();
            rusqlite::Connection::open(w.db()).unwrap().execute("INSERT INTO asks VALUES (?, 'x', 'given', '{}', 'rubbish')", [other.0.as_bytes()]).unwrap();
            w.start_engine();
        } else {
            // Asked again because the engine was gone: it was done, and that is said.
            assert_eq!(Screen::new(&w, vec![]).await.ask_as(allow, choice("allow")).await, Ok(Reply::Ok));
            assert_eq!(deliver(&mut r).await, lines[0], "another answer than the user gave");
            to.send(&record(6, Said::Ended { code: Some(0), asked: false })).await.unwrap();
            wait_for("the end is saved", || !w.line(&chat.to_string()).running);
        }
    }
    let mut s = Screen::new(&w, vec![]).await;
    assert_eq!(s.ask(choice("allow")).await, Err(Problem::AskGone));
}

#[tokio::test(flavor = "multi_thread")]
async fn screens_do_not_wait_until_the_agents_are_looked_for() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let mut setup = w.setup();
    // As slow as a drive that has to wake up.
    let mut path: Vec<_> = (0..if cfg!(windows) { 20_000 } else { 300_000 }).map(|n| std::path::PathBuf::from(format!("{}/no such folder/{n}", if cfg!(windows) { "C:" } else { "" }))).collect();
    path.push(setup.program.parent().unwrap().into());
    setup.program = setup.program.file_stem().unwrap().into();
    setup.env = Env([("PATH".into(), std::env::join_paths(path).unwrap().into_string().unwrap())].into());
    w.store().write(|w| w.save_agent(&setup)).unwrap();
    w.start_engine();
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let asked = std::time::Instant::now();
    say.send(&ToEngine::Do { id: CommandId::new(), command: Command::Agents }).await.unwrap();
    let FromEngine::Hello { picture, .. } = next(&mut screen).await else { panic!("no hello") };
    let found_in = |agents: &[AgentLine]| agents.iter().find(|a| a.id.0 == "fake").unwrap().found;
    assert_eq!(found_in(&picture.agents), None, "it was looked for first");
    // Who asks only once gets no wrong answer. When it takes longer than ten seconds, as on a busy PC, the answer comes first and says so.
    let (mut found, mut answered) = (false, false);
    while !found || !answered {
        match next(&mut screen).await {
            FromEngine::Agent { agent } => if agent.id.0 == "fake" { assert_eq!(agent.found, Some(true)); found = true; },
            FromEngine::Answer { result, .. } => {
                match result {
                    Ok(Reply::Agents { agents }) => assert!(found && found_in(&agents) == Some(true), "a wrong answer after {:?}", asked.elapsed()),
                    Err(Problem::Failed { text }) => assert!(!found && text.contains("still being looked for") && asked.elapsed() > Duration::from_secs(9), "{text}, after {:?}", asked.elapsed()),
                    other => panic!("{other:?}"),
                }
                answered = true;
            }
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_could_not_sign_in_takes_no_message_while_it_ends() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "hello", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    to.send(&FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last: 3, running: true }).await.unwrap();
    let init = json!({ "jsonrpc": "2.0", "id": "open-start", "method": "initialize", "params": {} }).to_string();
    for m in [record(1, Said::Started { pid: NOBODY }), record(2, Said::Out { id: "open-start".into(), line: init }), says(3, json!({ "jsonrpc": "2.0", "id": "open-start", "error": { "code": -32000, "message": "sign in" } }))] { to.send(&m).await.unwrap(); }
    assert!(matches!(next(&mut r).await, ToKeeper::End { .. }));
    let chat = chat.to_string();
    // Accepted, it would wait for good.
    let send = || w.loaf(&["send", &chat, "again"]);
    let no = send().to_string();
    assert!(no.contains("being ended"), "{no}");
    to.send(&record(4, Said::Ended { code: Some(0), asked: true })).await.unwrap();
    wait_for("the end is saved", || !w.line(&chat).running);
    assert_eq!(send()["kind"], "accepted");
    wait_for("both are answered", || count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::Answered, .. })) == 2);
    w.loaf(&["close", &chat]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_last_setting_counts_also_when_the_agent_ends_before_it_answers() {
    for folders in [false, true] {
        let mut w = World::asleep(Talk::Claude, json!({}));
        for f in ["a", "b"] { w.trust(f); }
        let (chat, run, first) = w.half_started(&w.setup(), "one", false);
        let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
        w.start_engine();
        let (mut r, mut to, _) = engine(&mut l).await;
        begins(&mut to, run, chat).await;
        let (id, line) = deliver(&mut r).await;
        to.send(&record(4, Said::Out { id, line })).await.unwrap();
        let moved = |state: &str| json!({ "type": "command_lifecycle", "command_uuid": first, "state": state });
        for m in [says(5, moved("started")), says(6, json!({ "type": "result", "subtype": "success" })), says(7, moved("completed"))] { to.send(&m).await.unwrap(); }
        let name = chat.to_string();
        wait_for("it is answered", || w.history(&name).iter().any(|e| matches!(e.body, EventBody::MessageMoved { state: MessageState::Answered, .. })));
        let (mut screen, mut say) = connect(&w, vec![]).await;
        let mut ids = vec![];
        for n in ["a", "b"] {
            let (id, setting) = (CommandId::new(), if folders { Setting::Folders(vec![n.into()]) } else { Setting::Model(n.into()) });
            say.send(&ToEngine::Do { id, command: Command::Set { chat, setting } }).await.unwrap();
            ids.push(id);
        }
        if folders { assert!(matches!(next(&mut r).await, ToKeeper::End { .. })); } else {
            for pos in [8, 9] { let (id, line) = deliver(&mut r).await; to.send(&record(pos, Said::Out { id, line })).await.unwrap(); }
        }
        // The engine has both before the agent ends.
        say.send(&ToEngine::Do { id: CommandId::new(), command: Command::List }).await.unwrap();
        loop { match next(&mut screen).await { FromEngine::Answer { result: Ok(Reply::Chats { .. }), .. } => break, FromEngine::Answer { id, result } => assert!(!folders && ids.contains(&id) && result.is_ok()), _ => {} } }
        to.send(&record(if folders { 8 } else { 10 }, Said::Ended { code: Some(0), asked: folders })).await.unwrap();
        wait_for("the end is saved", || !w.line(&name).running);
        let line = w.line(&name);
        if folders { assert_eq!(line.folders, [std::path::PathBuf::from("b")]); } else { assert_eq!(line.model.as_deref(), Some("b")); }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_behind_two_stops_of_which_one_did_not_arrive() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (r, mut to, _) = engine(&mut l).await;
    begins_with(&mut to, run, chat, 5).await;
    play(&mut to, asks(first)).await;
    wait_for("it asks", || !w.line(&chat.to_string()).asks.is_empty());
    w.kill_engine();
    drop((r, to));
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    // All three come before the log is read.
    let (mut screen, mut say) = connect(&w, vec![]).await;
    for command in [Command::Stop { chat }, Command::Stop { chat }, Command::Answer { chat, ask: format!("{run}:q1").as_str().into(), answer: Answer::Choice { id: "allow".into(), reason: None } }] { tell(&mut say, command).await; }
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list);
    begins_with(&mut to, run, chat, 5).await;
    play(&mut to, asks(first)).await;
    let (one, two) = (deliver(&mut r).await, deliver(&mut r).await);
    play(&mut to, [FromKeeper::NotDelivered { id: one.0.clone(), reason: "the log can't be written".into() }, record(6, Said::Out { id: two.0, line: two.1 })]).await;
    let list = tell(&mut say, Command::List).await;
    while answered(&mut screen).await.0 != list {}
    assert_eq!(deliver(&mut r).await, one, "the answer went past a stop");
    play(&mut to, [record(7, Said::Out { id: one.0, line: one.1 })]).await;
    assert_eq!(deliver(&mut r).await.0.0, "answer:q1");
}

/// Claude has read it, and its turn hasn't begun yet.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_has_read_a_message_is_not_idle_until_it_drops_it() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    w.trust(MORE);
    let (chat, run, first) = w.half_started(&w.setup(), "one", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins(&mut to, run, chat).await;
    deliver(&mut r).await;
    play(&mut to, one_turn(first)).await;
    let mut s = Screen::new(&w, vec![]).await;
    let send = |text: &str, when| Command::Send { chat, text: text.into(), attachments: vec![], when };
    s.ask(send("two", When::Soon)).await.unwrap();
    let (id, line) = deliver(&mut r).await;
    let second = id.0.strip_prefix("message:").unwrap().to_string();
    play(&mut to, [record(8, Said::Out { id, line }), says(9, json!({ "type": "user", "uuid": second, "isReplay": true, "message": { "role": "user", "content": "two" } }))]).await;
    let name = chat.to_string();
    let is = |state| w.history(&name).iter().any(|e| matches!(e.body, EventBody::MessageMoved { message, state: s } if s == state && message.to_string() == second));
    wait_for("it is read", || is(MessageState::TakenUp));
    let no = s.ask(Command::Set { chat, setting: Setting::Folders(vec![MORE.into()]) }).await;
    assert!(matches!(&no, Err(Problem::Failed { text }) if text.contains("is working")), "its agent is ended, and the message is lost: {no:?}");
    let Ok(Reply::Accepted { message: third }) = s.ask(send("three", When::After)).await else { panic!() };
    assert!(tokio::time::timeout(Duration::from_millis(500), r.next::<ToKeeper>()).await.is_err(), "the third one goes into the turn of the second");
    play(&mut to, [says(10, json!({ "type": "command_lifecycle", "command_uuid": second, "state": "cancelled" }))]).await;
    assert_eq!(deliver(&mut r).await.0.0, format!("message:{third}"));
    assert!(is(MessageState::Unclear));
}

/// Else who watches right after the stop finds the question still open, and leaves.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_is_done_when_its_question_is_gone() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins_with(&mut to, run, chat, 6).await;
    let [sent, FromKeeper::Record { record: Record { what, .. } }] = asks(first) else { panic!() };
    play(&mut to, [sent, says(5, json!({ "type": "command_lifecycle", "command_uuid": first, "state": "started" })), record(6, what)]).await;
    let name = chat.to_string();
    wait_for("it asks", || !w.line(&name).asks.is_empty());
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let stop = tell(&mut say, Command::Stop { chat }).await;
    let (id, line) = deliver(&mut r).await;
    // The keeper tells this at once, and what is in its log a little later.
    play(&mut to, [FromKeeper::Delivered { id: id.clone(), again: false }]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list, "the stop is answered, and the question is still open");
    play(&mut to, [record(7, Said::Out { id, line })]).await;
    assert_eq!(answered(&mut screen).await, (stop, Ok(Reply::Ok)));
    let line = w.line(&name);
    assert_eq!((line.asks.len(), line.state), (0, loaf_core::status::ChatState::Working));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_can_not_be_written_down_goes_out_once_it_can() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", false);
    let sql = |text: &str| rusqlite::Connection::open(w.db()).unwrap().execute_batch(text).unwrap();
    sql("CREATE TRIGGER no BEFORE INSERT ON settings WHEN NEW.key = 'unanswered' BEGIN SELECT RAISE(ABORT, 'not now'); END");
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins(&mut to, run, chat).await;
    deliver(&mut r).await;
    play(&mut to, one_turn(first)).await;
    wait_for("it is answered", || is_answered(&w, &chat.to_string()));
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let set = tell(&mut say, Command::Set { chat, setting: Setting::Model("a".into()) }).await;
    wait_for("it can't be written", || w.log().contains("not now"));
    assert!(tokio::time::timeout(Duration::from_millis(300), r.next::<ToKeeper>()).await.is_err(), "it went out, and an engine that ends now forgets it");
    rusqlite::Connection::open(w.db()).unwrap().execute_batch("DROP TRIGGER no").unwrap();
    let (id, line) = deliver(&mut r).await;
    assert_eq!(id.0, format!("set:{set}"));
    play(&mut to, [record(8, Said::Out { id, line })]).await;
    assert_eq!(answered(&mut screen).await, (set, Ok(Reply::Ok)));
    assert!(tokio::time::timeout(Duration::from_millis(1500), r.next::<ToKeeper>()).await.is_err(), "it went out twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_that_is_too_long_leaves_the_question_open_and_a_good_one_ends_it() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins_with(&mut to, run, chat, 5).await;
    play(&mut to, asks(first)).await;
    let name = chat.to_string();
    wait_for("it asks", || !w.line(&name).asks.is_empty());
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let no = |reason: &str| Command::Answer { chat, ask: format!("{run}:q1").as_str().into(), answer: Answer::Choice { id: "deny".into(), reason: Some(reason.into()) } };
    // Each of these becomes four in the line to the keeper.
    let long = tell(&mut say, no(&"\"".repeat(13 << 20))).await;
    let (id, result) = answered(&mut screen).await;
    assert!(id == long && matches!(&result, Err(Problem::Failed { text }) if text.contains("too long")), "{result:?}");
    let good = tell(&mut say, no("not now")).await;
    let (id, line) = deliver(&mut r).await;
    // Until the agent has it the question is still shown, so nobody is told that it is done.
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list);
    play(&mut to, [record(6, Said::Out { id, line })]).await;
    assert_eq!(answered(&mut screen).await, (good, Ok(Reply::Ok)));
    assert!(w.line(&name).asks.is_empty());
}

/// The log ends before the history does, is damaged, or ends when Claude has read a message and its turn hasn't begun yet.
#[test]
fn after_an_end_in_the_middle_of_something_the_user_decides() {
    for how in ["cut", "damaged", "read"] {
        let mut w = World::asleep(Talk::Claude, json!({}));
        let (chat, run, first) = w.half_started(&w.setup(), "one", false);
        let (saved, second) = (if how == "cut" { 9 } else { 7 }, MessageId::new());
        w.store().write(|w| {
            w.add_records(run, vec![loaf_store::FromRecord { pos: saved, at: 1, events: vec![EventBody::MessageMoved { message: first, state: MessageState::Answered }] }])?;
            let added = |message, text: &str| EventBody::MessageAdded { message, text: text.into(), attachments: vec![] };
            if how == "read" { w.add_events(chat, 1, vec![added(second, "two"), EventBody::MessageMoved { message: second, state: MessageState::Sent }])?; }
            w.add_events(chat, 1, vec![added(MessageId::new(), "three")])
        }).unwrap();
        let ready = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "init", "response": { "models": [] } } });
        let begin = [record(1, Said::Started { pid: NOBODY }), record(2, Said::Out { id: "init".into(), line: json!({ "type": "control_request", "request_id": "init", "request": { "subtype": "initialize" } }).to_string() }), says(3, ready)];
        let line = |m| { let FromKeeper::Record { record } = m else { panic!("{m:?}") }; serde_json::to_string(&record).unwrap() + "\n" };
        let mut log: String = begin.into_iter().chain(one_turn(first)).map(line).collect();
        if how == "read" {
            let two = json!({ "type": "user", "uuid": second, "message": { "role": "user", "content": "two" } });
            let mut again = two.clone();
            again["isReplay"] = json!(true);
            log.extend([record(8, Said::Out { id: format!("message:{second}").as_str().into(), line: two.to_string() }), says(9, again), record(10, Said::Ended { code: Some(1), asked: false })].map(line));
        }
        if how == "damaged" { log += "rubbish\n"; log += &line(record(9, Said::Err { line: "a word".into() })); }
        std::fs::create_dir_all(w.runs()).unwrap();
        std::fs::write(w.runs().join(format!("{run}.log")), log).unwrap();
        w.start_engine();
        let chat = chat.to_string();
        wait_for("the end is seen", || w.history(&chat).iter().any(|e| matches!(e.body, EventBody::RunEnded { .. })));
        let all = w.history(&chat);
        assert_eq!((starts(&all), still_waits(&all)), (1, 1), "{how}: {all:#?}");
        assert_eq!(w.line(&chat).state, loaf_core::status::ChatState::Stopped, "{how}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_whose_agent_turns_out_dead_is_resumed_all_the_same() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins(&mut to, run, chat).await;
    deliver(&mut r).await;
    play(&mut to, one_turn(first)).await;
    let name = chat.to_string();
    wait_for("it is answered", || is_answered(&w, &name));
    w.kill_engine();
    drop((r, to));
    w.start_engine();
    let (_r, mut to, _) = engine(&mut l).await;
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let resume = tell(&mut say, Command::Resume { chat }).await;
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list, "it is answered before the engine knows that the agent is there");
    begins_with(&mut to, run, chat, 8).await;
    play(&mut to, one_turn(first)).await;
    play(&mut to, [record(8, Said::Ended { code: Some(0), asked: false })]).await;
    assert_eq!(answered(&mut screen).await, (resume, Ok(Reply::Ok)));
    let all = w.history(&name);
    assert_eq!((starts(&all), still_waits(&all), w.line(&name).running), (2, 0, true), "{all:#?}");
    w.loaf(&["close", &name]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_without_an_answer_outlives_the_engine() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, first) = w.half_started(&w.setup(), "one", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins(&mut to, run, chat).await;
    deliver(&mut r).await;
    play(&mut to, one_turn(first)).await;
    let name = chat.to_string();
    wait_for("it is answered", || is_answered(&w, &name));
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let mut log = vec![];
    // The agent answers the first two and not the other two. One of a kind that was answered must not come back later.
    for (n, setting) in [Setting::Effort("low".into()), Setting::Model("a".into()), Setting::Model("b".into()), Setting::Permissions(Permissions::EditsOk)].into_iter().enumerate() {
        let command = tell(&mut say, Command::Set { chat, setting }).await;
        let (id, line) = deliver(&mut r).await;
        log.push(record(8 + log.len() as u64, Said::Out { id: id.clone(), line }));
        if n < 2 { log.push(says(8 + log.len() as u64, json!({ "type": "control_response", "response": { "subtype": "success", "request_id": id, "response": {} } }))); }
        play(&mut to, log[if n < 2 { n * 2 } else { n + 2 }..].to_vec()).await;
        assert_eq!(answered(&mut screen).await, (command, Ok(Reply::Ok)));
    }
    wait_for("the first two are answered", || w.line(&name).model.as_deref() == Some("a"));
    w.kill_engine();
    // Else a refused one could come back for the next agent.
    let kept = w.store().setting::<serde_json::Value>("unanswered").unwrap().unwrap();
    assert_eq!(kept[run.to_string()].as_array().unwrap().len(), 2, "{kept}");
    drop((r, to));
    w.start_engine();
    let (_r, mut to, _) = engine(&mut l).await;
    begins_with(&mut to, run, chat, 14).await;
    play(&mut to, one_turn(first)).await;
    play(&mut to, log).await;
    play(&mut to, [record(14, Said::Ended { code: Some(0), asked: false })]).await;
    wait_for("the end is saved", || !w.line(&name).running);
    let line = w.line(&name);
    assert_eq!((line.effort.as_deref(), line.model.as_deref(), line.permissions), (Some("low"), Some("b"), Permissions::EditsOk));
    assert_eq!(count(&w.history(&name), |e| matches!(e, EventBody::SettingChanged { .. })), 4);
    // Nothing of a run that is over is kept.
    w.kill_engine();
    assert_eq!(w.store().setting::<serde_json::Value>("unanswered").unwrap(), Some(json!({})));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_of_an_agent_that_could_not_sign_in_starts_the_next_one() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "hello", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let resume = tell(&mut say, Command::Resume { chat }).await;
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list);
    let init = json!({ "jsonrpc": "2.0", "id": "open-start", "method": "initialize", "params": {} }).to_string();
    let no = json!({ "jsonrpc": "2.0", "id": "open-start", "error": { "code": -32000, "message": "sign in" } });
    play(&mut to, [FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last: 3, running: true }, record(1, Said::Started { pid: NOBODY }), record(2, Said::Out { id: "open-start".into(), line: init }), says(3, no)]).await;
    assert!(matches!(next(&mut r).await, ToKeeper::End { .. }));
    let list = tell(&mut say, Command::List).await;
    assert_eq!(answered(&mut screen).await.0, list, "it is answered though the agent is being ended");
    play(&mut to, [record(4, Said::Ended { code: Some(0), asked: true })]).await;
    assert_eq!(answered(&mut screen).await, (resume, Ok(Reply::Ok)));
    let chat = chat.to_string();
    wait_for("the next one answers", || text(&w.history(&chat)) == "You said: hello");
    assert_eq!(starts(&w.history(&chat)), 2);
    w.loaf(&["close", &chat]);
}

#[tokio::test(flavor = "multi_thread")]
async fn who_watches_a_chat_that_could_not_be_deleted_does_not_wait_for_good() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "one", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    // Another program has the log open, and lets nobody delete it.
    std::fs::create_dir_all(w.runs()).unwrap();
    let held = system::hold(&w.runs().join(format!("{run}.log")));
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let delete = tell(&mut say, Command::Delete { chat }).await;
    assert!(matches!(next(&mut r).await, ToKeeper::End { .. }));
    play(&mut to, [FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last: 2, running: false }, record(1, Said::Started { pid: NOBODY }), record(2, Said::Ended { code: Some(0), asked: true })]).await;
    let (id, result) = answered(&mut screen).await;
    assert!(id == delete && result.is_err(), "{result:?}");
    let name = chat.to_string();
    let watch = tokio::task::spawn_blocking(move || { let all = w.at_rest(&name); (w, all) });
    let (_w, all) = tokio::time::timeout(SOON, watch).await.expect("it waits for good").unwrap();
    assert_eq!(still_waits(&all), 1);
    // Before the world goes, which removes it.
    drop(held);
}

/// The engine died between saving it as sent and handing it over, and the agent has ended meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_the_keeper_never_had_waits_again() {
    for talk in [Talk::Claude, Talk::Acp] {
        let mut w = World::asleep(talk, json!({}));
        let (chat, run, message) = w.half_started(&w.setup(), "one", true);
        let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
        w.start_engine();
        let (_r, mut to, _) = engine(&mut l).await;
        begins_with(&mut to, run, chat, 4).await;
        play(&mut to, [record(4, Said::Ended { code: Some(1), asked: false })]).await;
        let name = chat.to_string();
        wait_for("the end is saved", || !w.line(&name).running);
        let all = w.history(&name);
        assert!(all.iter().any(|e| e.body == EventBody::MessageMoved { message, state: MessageState::Waiting }) && still_waits(&all) == 1, "{talk:?}: {all:#?}");
        assert_eq!(w.loaf(&["resume", &name])["kind"], "ok");
        wait_for("it is answered", || is_answered(&w, &name));
        assert_eq!(w.agent_got().iter().filter(|g| matches!(g.what, loaf_fake_agent::tally::What::Message { .. })).count(), 1);
        w.loaf(&["close", &name]);
    }
}

/// Grok tells only while it opens the chat again whether it had the message. Until then it may still go out.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_may_go_out_again_is_not_at_rest_and_not_stopped() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "one", true);
    let next = RunId::new();
    let _l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{next}")).unwrap();
    let spec = loaf_core::plugin::RunSpec { run: next, ..w.store().runs(chat).unwrap().remove(0).spec };
    w.store().write(|s| {
        s.add_events(chat, 1, vec![EventBody::RunEnded { run, end: RunEnd::Lost }])?;
        s.add_run(chat, &spec, &w.runs().join(format!("{next}.log")), &format!("loaf-keeper-{next}"), 1)?;
        s.add_events(chat, 1, vec![EventBody::RunStarted { run: next, resumed: true }])
    }).unwrap();
    w.start_engine();
    let name = chat.to_string();
    let no = w.loaf(&["stop", &name]);
    assert_eq!((w.line(&name).state, no["problem"]["kind"].as_str()), (loaf_core::status::ChatState::Working, Some("failed")), "{no}");
}

/// The agent is idle and was told to end, and hasn't yet.
/// Between two turns of the log it looks idle, and what comes later in it isn't known yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_setting_that_ends_the_agent_waits_until_the_log_is_read() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    w.trust(MORE);
    let (chat, run, first) = w.half_started(&w.setup(), "one", true);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins_with(&mut to, run, chat, 8).await;
    play(&mut to, one_turn(first)).await;
    let name = chat.to_string();
    wait_for("the turn is read", || is_answered(&w, &name));
    let (mut screen, mut say) = connect(&w, vec![]).await;
    let set = tell(&mut say, Command::Set { chat, setting: Setting::Folders(vec![MORE.into()]) }).await;
    assert!(tokio::time::timeout(Duration::from_millis(500), r.next::<ToKeeper>()).await.is_err(), "it is ended before all is known");
    let always = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "q1", "response": { "behavior": "allow", "updatedPermissions": [{ "type": "addRules", "destination": "session" }] } } });
    play(&mut to, [record(8, Said::Out { id: "answer:q1".into(), line: always.to_string() })]).await;
    assert!(matches!(next(&mut r).await, ToKeeper::End { .. }));
    play(&mut to, [record(9, Said::Ended { code: Some(0), asked: true })]).await;
    assert_eq!(answered(&mut screen).await, (set, Ok(Reply::Ok)));
    // There is no job here to look into for programs.
    assert_eq!(count(&w.history(&name), |e| matches!(e, EventBody::Notice { text, .. } if text.contains("only for this session") && text.contains("may end too"))), 1);
    assert_eq!(w.line(&name).folders, [std::path::PathBuf::from(MORE)]);
}

/// It had no turn, so its end alone doesn't say that it did what it was started for.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_while_an_agent_ends_that_only_opened_its_chat_again_starts_the_next_one() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    w.env.push(("LOAF_IDLE".into(), "1".into()));
    let (chat, before, first) = w.half_started(&w.setup(), "one", true);
    let run = RunId::new();
    let mut store = w.store();
    let old = store.run(before).unwrap().unwrap();
    let spec = loaf_core::plugin::RunSpec { run, resume: Some("s1".into()), ..old.spec };
    store.write(|s| {
        s.add_events(chat, 2, vec![EventBody::SessionKnown { session: "s1".into(), agent_version: None }, EventBody::MessageMoved { message: first, state: MessageState::Answered }, EventBody::RunEnded { run: before, end: RunEnd::Asked }])?;
        s.add_run(chat, &spec, &w.runs().join(format!("{run}.log")), &format!("loaf-keeper-{run}"), 3)?;
        s.add_events(chat, 3, vec![EventBody::RunStarted { run, resumed: true }])
    }).unwrap();
    drop(store);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    let agent = system::PlayedAgent::new(run);
    w.start_engine();
    let (mut r, mut to, _) = engine(&mut l).await;
    begins_as(&mut to, run, chat, 3, agent.pid()).await;
    assert!(matches!(next(&mut r).await, ToKeeper::End { .. }));
    let name = chat.to_string();
    assert_eq!(w.loaf(&["send", &name, "two"])["kind"], "accepted");
    to.send(&record(4, Said::Ended { code: Some(0), asked: true })).await.unwrap();
    wait_for("the end is saved", || w.history(&name).iter().any(|e| matches!(e.body, EventBody::RunEnded { run: r, .. } if r == run)));
    let all = w.history(&name);
    let end = all.iter().position(|e| matches!(e.body, EventBody::RunEnded { run: r, .. } if r == run)).unwrap();
    // The next one ends soon too, because the fake agent knows no chat "s1".
    assert!(matches!(all[end + 1].body, EventBody::RunStarted { resumed: true, .. }), "{all:#?}");
    w.loaf(&["close", &name]);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_comes_while_an_idle_agent_ends_goes_to_the_next_one() {
    for resume in [false, true] {
        let mut w = World::asleep(Talk::Claude, json!({}));
        w.env.push(("LOAF_IDLE".into(), "1".into()));
        let (chat, run, first) = w.half_started(&w.setup(), "one", false);
        let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
        // The engine looks whether a program of it is left.
        let agent = system::PlayedAgent::new(run);
        w.start_engine();
        let (mut r, mut to, _) = engine(&mut l).await;
        begins_as(&mut to, run, chat, 3, agent.pid()).await;
        let (id, line) = deliver(&mut r).await;
        let moved = |state: &str| json!({ "type": "command_lifecycle", "command_uuid": first, "state": state });
        let init = json!({ "type": "system", "subtype": "init", "session_id": "s1", "claude_code_version": "1.0" });
        play(&mut to, [record(4, Said::Out { id, line }), says(5, moved("started")), says(6, init), says(7, json!({ "type": "result", "subtype": "success" })), says(8, moved("completed"))]).await;
        assert!(matches!(next(&mut r).await, ToKeeper::End { .. }));
        drop(agent);
        let (mut screen, mut say) = connect(&w, vec![]).await;
        let asked = tell(&mut say, if resume { Command::Resume { chat } } else { Command::Send { chat, text: "two".into(), attachments: vec![], when: When::Soon } }).await;
        if !resume { assert!(matches!(answered(&mut screen).await, (id, Ok(Reply::Accepted { .. })) if id == asked)); }
        assert!(tokio::time::timeout(Duration::from_millis(500), r.next::<ToKeeper>()).await.is_err(), "an agent that is ending is given more");
        to.send(&record(9, Said::Ended { code: Some(0), asked: true })).await.unwrap();
        if resume { assert_eq!(answered(&mut screen).await, (asked, Ok(Reply::Ok))); }
        let name = chat.to_string();
        wait_for("the next one is started", || starts(&w.history(&name)) == 2);
        let all = w.history(&name);
        let end = all.iter().position(|e| matches!(e.body, EventBody::RunEnded { end: RunEnd::Asked, .. })).unwrap();
        assert!(matches!(all[end + 1].body, EventBody::RunStarted { resumed: true, .. }), "{all:#?}");
        // The next one ends soon too, because the fake agent knows no chat "s1": what is told then isn't meant.
        assert_eq!(still_waits(&all[..=end + 1]), 0);
        w.loaf(&["close", &name]);
    }
}
