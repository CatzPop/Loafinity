//! A good guest on the PC: a newer engine takes over from an older one, quitting with and without the chats, old logs go, and an engine that
//! can't run says why. All agents share one memory limit, and what the user does goes first.

mod world;

use loaf_core::{command::*, event::*, ids::*, keeper::{self, FromKeeper, Record, Said, ToKeeper}, plugin::Env, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
#[cfg(windows)]
use loaf_keeper::Together;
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
        // Copied, because on Mac and Linux a file must be allowed to run.
        std::fs::copy(program("loaf-keeper"), &newer).unwrap();
        std::io::Write::write_all(&mut std::fs::File::options().append(true).open(&newer).unwrap(), b"newer").unwrap();
        w.env.clear();
        let mut before = w.replace_engine(&newer);
        assert!(before.wait().unwrap().success(), "{}", w.log());
        wait_for("the new one answers", || w.loaf(&["list"])["kind"] == "chats");
        // Elsewhere it runs on without its file.
        assert_eq!(copies(&w).len(), if cfg!(windows) { 2 } else { 1 }, "the old keeper still runs");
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

/// The agents of all runs, from their keepers' logs.
fn agents(w: &World) -> Vec<u32> {
    logs(w).iter().filter(|l| l.ends_with(".log")).map(|l| {
        let mut log = loaf_keeper::log::Reader::open(&w.runs().join(l), 1).unwrap();
        match log.next().unwrap() { Some(Record { what: Said::Started { pid }, .. }) => pid, other => panic!("{other:?}") }
    }).collect()
}

#[cfg(windows)]
#[test]
fn agents_from_before_and_after_a_restart_share_one_limit() {
    use windows_sys::Win32::{Foundation::CloseHandle, System::{JobObjects::*, Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION}}};
    if system::again_outside_of_cargo("agents_from_before_and_after_a_restart_share_one_limit") { return; }
    for talk in BOTH {
        let mut w = World::asleep(talk, json!({}));
        w.env.push(("LOAF_MEMORY".into(), "4000".into()));
        w.start_engine();
        let first = w.start("hello");
        w.at_rest(&first);
        w.kill_engine();
        w.start_engine();
        let second = w.start("hello");
        w.at_rest(&second);
        let pids = agents(&w);
        assert_eq!(pids.len(), 2);
        // The size isn't part of the name.
        let name: Vec<u16> = Together::new(&w.dir.path().join("data"), 0).job(false).encode_utf16().chain([0]).collect();
        unsafe {
            let job = OpenJobObjectW(4, 0, name.as_ptr());
            assert!(!job.is_null(), "there is no such job");
            for pid in pids {
                let agent = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                let mut is_in = 0;
                assert!(!agent.is_null() && IsProcessInJob(agent, job, &mut is_in) != 0);
                assert_eq!((is_in, GetPriorityClass(agent)), (1, BELOW_NORMAL_PRIORITY_CLASS));
                CloseHandle(agent);
            }
            let mut is: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            assert!(QueryInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw mut is).cast(), size_of_val(&is) as u32, std::ptr::null_mut()) != 0);
            assert_eq!((is.JobMemoryLimit, is.BasicLimitInformation.LimitFlags & JOB_OBJECT_LIMIT_JOB_MEMORY), (4000 << 20, JOB_OBJECT_LIMIT_JOB_MEMORY));
            assert_eq!(is.BasicLimitInformation.LimitFlags & (JOB_OBJECT_LIMIT_PRIORITY_CLASS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE), JOB_OBJECT_LIMIT_PRIORITY_CLASS);
            CloseHandle(job);
        }
        for c in [&first, &second] { assert_eq!(w.loaf(&["close", c]), ok()); }
    }
}

/// There is no common limit here yet.
#[cfg(unix)]
#[test]
fn what_the_user_does_goes_before_every_agent() {
    let w = World::new(Talk::Claude, json!({}));
    let chat = w.start("hello");
    w.at_rest(&chat);
    let nice = |pid: u32| { let out = std::process::Command::new("ps").args(["-o", "nice=", "-p", &pid.to_string()]).output().unwrap(); String::from_utf8(out.stdout).unwrap().trim().parse::<i32>().unwrap() };
    assert_eq!(nice(agents(&w)[0]), (nice(std::process::id()) + 5).min(if cfg!(target_os = "linux") { 19 } else { 20 }));
    w.loaf(&["close", &chat]);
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
    // It is still there, and what is sent to the chat now goes to its next agent.
    assert!(matches!(s.ask(Command::Send { chat, text: "more".into(), attachments: vec![], when: When::Soon }).await, Ok(Reply::Accepted { .. })));
    // Quit alone works, and the same command again doesn't end the next engine.
    let quit = CommandId::new();
    assert_eq!(s.ask_as(quit, Command::Quit { stop_chats: false }).await, Ok(Reply::Ok));
    assert!(w.wait_engine());
    w.start_engine();
    let mut s = Screen::new(&w, vec![]).await;
    assert_eq!(s.ask_as(quit, Command::Quit { stop_chats: false }).await, Ok(Reply::Ok));
    assert!(matches!(s.ask(Command::List).await, Ok(Reply::Chats { .. })));
}

/// A keeper played by the test, once the engine has found it. It has told these records.
async fn keeper(l: &mut loaf_pipe::Listener, chat: ChatId, run: RunId, said: Vec<Said>) -> (loaf_pipe::Reader, loaf_pipe::Writer, u64) {
    let (r, mut to) = tokio::time::timeout(Duration::from_secs(60), l.accept()).await.unwrap().unwrap();
    let last = said.len() as u64;
    to.send(&FromKeeper::Hello { protocol: keeper::PROTOCOL, run, chat, last, running: true }).await.unwrap();
    for (i, what) in said.into_iter().enumerate() { to.send(&FromKeeper::Record { record: Record { pos: i as u64 + 1, at: 1, what } }).await.unwrap(); }
    (r, to, last)
}
/// Its agent ends as it was told, and it was told.
async fn ends((r, to, last): &mut (loaf_pipe::Reader, loaf_pipe::Writer, u64)) {
    while !matches!(tokio::time::timeout(Duration::from_secs(60), r.next::<ToKeeper>()).await.unwrap().unwrap().unwrap(), ToKeeper::End { .. }) {}
    to.send(&FromKeeper::Record { record: Record { pos: *last + 1, at: 1, what: Said::Ended { code: Some(0), asked: true } } }).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_starts_while_all_chats_are_being_stopped_waits_for_that() {
    for newer in [true, false] {
        let mut w = World::asleep(Talk::Claude, json!({}));
        let (chat, run, _) = w.half_started(&w.setup(), "hello", false);
        if newer { w.env.push(("LOAF_VERSION".into(), "0.0.9".into())); }
        let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
        w.start_engine();
        let mut k = keeper(&mut l, chat, run, vec![Said::Started { pid: NOBODY }]).await;
        let mut s = Screen::new(&w, vec![]).await;
        let all = tokio::spawn(async move { s.ask(Command::Quit { stop_chats: true }).await });
        tokio::time::sleep(Duration::from_millis(500)).await;
        w.env.clear();
        let mut before = w.replace_engine(&program("loaf-keeper"));
        // It has asked the old one by then.
        tokio::time::sleep(Duration::from_secs(4)).await;
        assert!(before.try_wait().unwrap().is_none(), "newer: {newer}: it left its agent alone");
        ends(&mut k).await;
        assert_eq!(all.await.unwrap(), Ok(Reply::Ok));
        assert!(before.wait().unwrap().success());
        assert!(!w.line(&chat.to_string()).running, "newer: {newer}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_quit_does_not_wait_for_the_chats_and_whoever_does_is_told() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let (chat, run, _) = w.half_started(&w.setup(), "hello", false);
    let mut l = loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap();
    w.start_engine();
    let _k = keeper(&mut l, chat, run, vec![Said::Started { pid: NOBODY }]).await;
    let (mut s, mut other) = (Screen::new(&w, vec![]).await, Screen::new(&w, vec![]).await);
    let (all, plain) = tokio::join!(s.ask(Command::Quit { stop_chats: true }), async { tokio::time::sleep(Duration::from_secs(1)).await; other.ask(Command::Quit { stop_chats: false }).await });
    assert_eq!(plain, Ok(Reply::Ok));
    assert!(matches!(&all, Err(Problem::Failed { text }) if text.contains("may still run")), "{all:?}");
    assert!(w.wait_engine());
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_asked_of_chats_that_are_being_stopped_is_done_with_their_end() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    let setup = w.setup();
    let mut all = vec![];
    for text in ["set", "close", "delete", "answer"] {
        let (chat, run, message) = w.half_started(&setup, text, true);
        let line = |v: Value| v.to_string();
        // Ready, and it has its message.
        let mut said = vec![Said::Started { pid: NOBODY }, Said::Out { id: "init".into(), line: line(json!({ "type": "control_request", "request_id": "init", "request": { "subtype": "initialize" } })) },
            Said::In { line: line(json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "init", "response": { "models": [] } } })), cut: false },
            Said::Out { id: format!("message:{message}").as_str().into(), line: line(json!({ "type": "user", "uuid": message })) }];
        if text == "answer" { said.push(Said::In { line: line(json!({ "type": "control_request", "request_id": "q1", "request": { "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": "echo hi" }, "tool_use_id": "t1" } })), cut: false }); }
        all.push((chat, run, said, loaf_pipe::Listener::bind(&format!("loaf-keeper-{run}")).unwrap()));
    }
    w.start_engine();
    let mut keepers = vec![];
    for (chat, run, said, l) in &mut all { keepers.push(keeper(l, *chat, *run, std::mem::take(said)).await); }
    let [set, close, delete, answer] = [0, 1, 2, 3].map(|i| all[i].0);
    wait_for("it asks", || !w.line(&answer.to_string()).asks.is_empty());
    let mut screens = vec![];
    for _ in 0..5 { screens.push(Screen::new(&w, vec![]).await); }
    let commands = [Command::Quit { stop_chats: true }, Command::Set { chat: set, setting: Setting::Model("small".into()) }, Command::Close { chat: close }, Command::Delete { chat: delete },
        Command::Answer { chat: answer, ask: format!("{}:q1", all[3].1).as_str().into(), answer: Answer::Choice { id: "allow".into(), reason: None } }];
    let mut asked = vec![];
    for (mut s, c) in screens.into_iter().zip(commands) { asked.push(tokio::spawn(async move { s.ask(c).await })); tokio::time::sleep(Duration::from_millis(300)).await; }
    assert!(asked.iter().all(|a| !a.is_finished()), "one was answered before the end");
    for k in &mut keepers { ends(k).await; }
    let mut results = vec![];
    for a in asked { results.push(a.await.unwrap()); }
    assert_eq!(results, [Ok(Reply::Ok), Ok(Reply::Ok), Ok(Reply::Ok), Ok(Reply::Ok), Err(Problem::AskGone)]);
    assert!(w.wait_engine());
    w.start_engine();
    assert_eq!(w.line(&set.to_string()).model.as_deref(), Some("small"));
    // Its state is "your turn": nobody knows whether its message arrived.
    assert_eq!(count(&w.history(&close.to_string()), |e| matches!(e, EventBody::Closed)), 1);
    let list: Vec<ChatLine> = serde_json::from_value(w.loaf(&["list"])["chats"].clone()).unwrap();
    assert!(list.len() == 3 && list.iter().all(|c| c.id != delete && !c.running), "{list:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_that_is_only_asked_what_it_can_do_is_stopped_with_the_chats() {
    // Also one whose keeper isn't even there yet.
    for at_once in [false, true] {
        let mut w = World::new(Talk::Acp, json!({}));
        let folder = w.dir.path().join("data/ask");
        let files = || std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.is_file() && p.extension().is_none_or(|e| e != "ini")).collect::<Vec<_>>();
        std::fs::create_dir_all(&folder).unwrap();
        // Nothing of ours, and no reason to wait.
        std::fs::write(folder.join("desktop.ini"), "").unwrap();
        let program = system::deaf();
        let agent = AgentSetup { id: "deaf".into(), name: "Deaf".into(), talk: Talk::Acp, program, args: vec![], env: Env::default() };
        let (mut s, mut other) = (Screen::new(&w, vec![]).await, Screen::new(&w, vec![]).await);
        let added = tokio::spawn(async move { s.ask(Command::AddAgent { agent }).await });
        if at_once { wait_for("it is being asked", || !files().is_empty()); }
        else { wait_for("it is asked", || files().iter().any(|l| std::fs::read_to_string(l).is_ok_and(|t| t.contains("initialize")))); }
        let began = std::time::Instant::now();
        assert_eq!(other.ask(Command::Quit { stop_chats: true }).await, Ok(Reply::Ok), "{}", w.log());
        assert!(began.elapsed() < Duration::from_secs(25), "it waited to the end");
        let added = added.await.unwrap();
        assert!(matches!(&added, Err(Problem::Failed { text }) if text.contains("being stopped")), "{added:?}");
        assert!(w.wait_engine());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(files().is_empty(), "at once: {at_once}: {:?}", files());
    }
}

#[test]
fn an_engine_with_another_history_leaves_an_older_one_alone() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    w.env.push(("LOAF_VERSION".into(), "0.0.9".into()));
    w.start_engine();
    assert_eq!(w.loaf(&["list"])["kind"], "chats");
    let other = tempfile::tempdir().unwrap();
    w.env = vec![("LOAF_DATA".into(), other.path().to_str().unwrap().into())];
    let first = w.replace_engine(&program("loaf-keeper"));
    let mut second = w.put_engine(first);
    assert_eq!(second.wait().unwrap().code(), Some(1));
    assert!(std::fs::read_to_string(other.path().join("engine.log")).unwrap().contains("another engine listens"));
    assert!(!w.log().contains("makes room") && w.loaf(&["list"])["kind"] == "chats");
}

#[test]
fn a_damaged_log_stays_as_long_as_its_chat() {
    let mut w = World::new(Talk::Claude, json!({}));
    let chats = ["one", "two"].map(|t| { let c = w.start(t); w.at_rest(&c); w.loaf(&["close", &c]); c });
    w.kill_engine();
    let of = |w: &World, chat: &str| { let r = w.store().runs(chat.parse().unwrap()).unwrap(); r[0].log.clone() };
    let (damaged, whole) = (of(&w, &chats[0]), of(&w, &chats[1]));
    let mut lines: Vec<String> = std::fs::read_to_string(&damaged).unwrap().lines().map(|l| format!("{l}\n")).collect();
    lines[1] = "rubbish\n".into();
    std::fs::write(&damaged, lines.concat()).unwrap();
    w.env.push(("LOAF_KEEP_LOGS".into(), "1".into()));
    w.start_engine();
    wait_for("the whole one goes", || !whole.exists());
    std::thread::sleep(Duration::from_secs(2));
    assert!(damaged.exists());
    assert_eq!(w.loaf(&["delete", &chats[0]]), ok());
    assert!(!damaged.exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_cannot_run_waits_for_the_pipe_to_say_why() {
    let mut w = World::asleep(Talk::Claude, json!({}));
    std::fs::write(w.db(), "no history at all, but long enough to be looked at").unwrap();
    let holds = loaf_pipe::Listener::bind(w.pipe()).unwrap();
    w.start_engine();
    wait_for("it can't run", || w.log().contains("the engine can't run"));
    tokio::time::sleep(Duration::from_millis(500)).await;
    drop(holds);
    // Not before it listens: `loaf` gives up after two seconds.
    drop(loaf_pipe::connect(w.pipe(), Duration::from_secs(20)).await.unwrap());
    assert!(w.loaf_says(&["list"]).contains("the engine can't run: "));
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
