//! The engine and somebody who plays the keeper, so that a test decides what it says and when.

mod world;

use loaf_core::{command::{self, *}, event::*, ids::*, keeper::{self, *}, plugin::Env};
use serde_json::json;
use std::time::Duration;
use world::*;

const SOON: Duration = Duration::from_secs(20);

async fn next<T: serde::de::DeserializeOwned>(r: &mut loaf_pipe::Reader) -> T { tokio::time::timeout(SOON, r.next()).await.expect("nothing comes").unwrap().expect("hung up") }

/// An engine that connects, and from where on it wants to read.
async fn engine(l: &mut loaf_pipe::Listener) -> (loaf_pipe::Reader, loaf_pipe::Writer, u64) {
    let (mut r, w) = tokio::time::timeout(SOON, l.accept()).await.expect("no engine comes").unwrap();
    assert!(matches!(next(&mut r).await, ToKeeper::Hello { .. }));
    let ToKeeper::ReadFrom { pos } = next(&mut r).await else { panic!("no `ReadFrom`") };
    (r, w, pos)
}
async fn deliver(r: &mut loaf_pipe::Reader) -> (LineId, String) { match next(r).await { ToKeeper::Deliver { id, line } => (id, line), m => panic!("{m:?}") } }

async fn connect(w: &World, watch: Vec<ChatId>) -> (loaf_pipe::Reader, loaf_pipe::Writer) {
    let (r, mut say) = loaf_pipe::connect(w.pipe(), SOON).await.unwrap();
    say.send(&ToEngine::Hello { protocol: command::PROTOCOL, screen: "test".into(), have_pos: None, watch }).await.unwrap();
    (r, say)
}
fn record(pos: u64, what: Said) -> FromKeeper { FromKeeper::Record { record: Record { pos, at: 1, what } } }
fn says(pos: u64, line: serde_json::Value) -> FromKeeper { record(pos, Said::In { line: line.to_string(), cut: false }) }
/// Claude is ready after three records.
async fn begins(to: &mut loaf_pipe::Writer, run: RunId, chat: ChatId) { begins_with(to, run, chat, 3).await }
/// `last`: how far the log goes already. The rest comes from the test.
async fn begins_with(to: &mut loaf_pipe::Writer, run: RunId, chat: ChatId, last: u64) {
    let init = json!({ "type": "control_request", "request_id": "init", "request": { "subtype": "initialize" } }).to_string();
    let ready = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "init", "response": { "models": [] } } });
    to.send(&FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last, running: true }).await.unwrap();
    for m in [record(1, Said::Started { pid: 1 }), record(2, Said::Out { id: "init".into(), line: init }), says(3, ready)] { to.send(&m).await.unwrap(); }
}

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
    let mut lines = vec![];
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
            assert_eq!(s.ask(choice("allow")).await, Ok(Reply::Ok));
            assert_eq!(s.ask(choice("deny")).await, Err(Problem::AlreadyAnswered));
            lines.push(deliver(&mut r).await);
            w.kill_engine();
            w.start_engine();
        } else {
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
    let mut path: Vec<_> = (0..50_000).map(|n| std::path::PathBuf::from(format!("C:/no such folder/{n}"))).collect();
    path.push(setup.program.parent().unwrap().into());
    setup.program = setup.program.file_stem().unwrap().into();
    setup.env = Env([("PATH".into(), std::env::join_paths(path).unwrap().into_string().unwrap())].into());
    w.store().write(|w| w.save_agent(&setup)).unwrap();
    w.start_engine();
    let (mut screen, mut say) = connect(&w, vec![]).await;
    say.send(&ToEngine::Do { id: CommandId::new(), command: Command::Agents }).await.unwrap();
    let FromEngine::Hello { picture, .. } = next(&mut screen).await else { panic!("no hello") };
    assert!(!picture.agents[0].found, "it was looked for first");
    loop { if let FromEngine::Agent { agent } = next(&mut screen).await { assert!(agent.found); break; } }
    // Who asks only once gets no wrong answer.
    loop { if let FromEngine::Answer { result, .. } = next(&mut screen).await { assert!(matches!(result, Ok(Reply::Agents { agents }) if agents[0].found)); break; } }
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
    for m in [record(1, Said::Started { pid: 1 }), record(2, Said::Out { id: "open-start".into(), line: init }), says(3, json!({ "jsonrpc": "2.0", "id": "open-start", "error": { "code": -32000, "message": "sign in" } }))] { to.send(&m).await.unwrap(); }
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
