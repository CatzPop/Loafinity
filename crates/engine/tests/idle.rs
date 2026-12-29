//! An agent that is idle is ended to free its memory, and its chat goes on with the next message. Never one that may still have something to do.

mod world;

use loaf_core::{command::*, event::*, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
use world::*;

fn begin(talk: Talk, script: Value) -> World {
    let mut w = World::asleep(talk, script);
    w.env.push(("LOAF_IDLE".into(), "1".into()));
    w.start_engine();
    w
}
/// The keeper ends last, after all its agent started. So without it nothing of the chat is in memory.
fn nothing_runs(w: &World, chat: &str) -> bool {
    let run = w.history(chat).iter().rev().find_map(|e| match &e.body { EventBody::RunStarted { run, .. } => Some(run.to_string()), _ => None }).unwrap();
    !system::keeper_is_there(&run)
}
fn rests(w: &World, chat: &str) { wait_for("the idle agent is ended", || !w.line(chat).running && nothing_runs(w, chat)); }
fn tasks(list: Value) -> Value { json!({ "raw": { "type": "system", "subtype": "background_tasks_changed", "tasks": list } }) }

#[test]
fn an_idle_chat_takes_no_memory_and_goes_on_with_the_next_message() {
    let w = begin(Talk::Claude, json!({}));
    let chat = w.start("one");
    for (n, text_now) in [(1, "You said: one"), (2, "You said: one\nYou said: two"), (3, "You said: one\nYou said: two\nYou said: three")] {
        rests(&w, &chat);
        let all = w.history(&chat);
        assert_eq!((text(&all).as_str(), w.line(&chat).state), (text_now, ChatState::Done), "{all:#?}");
        assert!(matches!(all.last().unwrap().body, EventBody::RunEnded { end: RunEnd::Asked, .. }), "{all:#?}");
        assert_eq!(w.line(&chat).changed, all[all.len() - 2].at, "it keeps its place in the list");
        assert_eq!(count(&all, |e| matches!(e, EventBody::RunStarted { .. })), n);
        assert_eq!(count(&all, |e| matches!(e, EventBody::RunStarted { resumed: true, .. })), n - 1);
        if n < 3 { assert_eq!(w.loaf(&["send", &chat, ["two", "three"][n - 1]])["kind"], "accepted"); }
    }
    assert_eq!(w.agent_got().iter().filter(|g| matches!(g.what, What::Message { .. })).count(), 3, "nothing twice");
}

#[test]
fn one_that_may_have_something_to_do_is_left_alone() {
    let build = || tasks(json!([{ "task_id": "b1", "description": "a build" }]));
    let tool = |name: &str| json!({ "tool": { "name": name, "input": {}, "output": "ok" } });
    let mut w = begin(Talk::Claude, json!({ "turns": [
        { "when": "build", "do": [build(), { "text": "it builds" }], "after": [{ "wait_for": "built" }, tasks(json!([]))] },
        { "when": "fail", "do": [build(), { "fail": { "reason": "no more" } }] },
        { "when": "wake", "do": [tool("ScheduleWakeup"), { "text": "later" }] },
        { "when": "cron", "do": [tool("CronCreate"), { "text": "each day" }] },
        { "when": "ask", "do": [{ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } }] },
    ] }));
    let [build, fail, wake, cron, ask] = ["build", "fail", "wake", "cron", "ask"].map(|t| {
        let c = w.start(t);
        // Not `at_rest`: a chat that waits for work in the background isn't.
        wait_for("its turn is over, or it asks", || w.history(&c).iter().any(|e| matches!(e.body, EventBody::TurnEnded { .. } | EventBody::Asked { .. })));
        c
    });
    let all_run = |w: &World| for c in [&build, &fail, &wake, &cron, &ask] { assert!(w.line(c).running, "{:#?}", w.history(c)); };
    // Began after them all, so they were quiet for longer.
    let plain = w.start("hello");
    rests(&w, &plain);
    all_run(&w);
    // The next engine knows it all from the logs.
    w.kill_engine();
    w.start_engine();
    w.loaf(&["send", &plain, "hello"]);
    w.at_rest(&plain);
    rests(&w, &plain);
    all_run(&w);
    // The work in the background is done.
    w.go("built");
    rests(&w, &build);
    for c in [&fail, &wake, &cron, &ask] { w.loaf(&["close", c]); }
    // What was to come again and again is taken up when the chat goes on, also when that agent does nothing of the kind itself. A single wake-up isn't.
    for c in [&cron, &wake] { w.loaf(&["send", c, "hello"]); w.at_rest(c); }
    rests(&w, &wake);
    // Nor has one anything to do that only opened its chat again.
    w.loaf(&["resume", &wake]);
    assert_eq!(count(&w.history(&wake), |e| matches!(e, EventBody::RunStarted { .. })), 3);
    rests(&w, &wake);
    assert!(w.line(&cron).running);
    // Nothing starts the next one by itself, so who ends it for a setting is told.
    w.loaf(&["trust", w.dir.path().join("agent").to_str().unwrap()]);
    assert_eq!(w.loaf(&["set", &cron, "--add-folder", w.dir.path().join("agent").to_str().unwrap()])["kind"], "ok");
    assert_eq!(count(&w.history(&cron), |e| matches!(e, EventBody::Notice { level: NoticeLevel::Warning, text } if text.contains("what it planned for later"))), 1);
}

/// "Always" is for this agent only when Claude doesn't write it in a file: the next one would ask again.
#[test]
fn one_that_was_allowed_something_for_now_is_left_alone() {
    let mut w = begin(Talk::Claude, json!({ "turns": [{ "when": "ask", "do": [{ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } }] }] }));
    let [once, always] = ["allow", "always"].map(|answer| {
        let c = w.start("ask me");
        wait_for("it asks", || !w.line(&c).asks.is_empty());
        assert_eq!(w.loaf(&["answer", &c, &w.line(&c).asks[0].id.0, "--choice", answer])["kind"], "ok");
        c
    });
    rests(&w, &once);
    w.kill_engine();
    w.start_engine();
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(w.line(&always).running, "{:#?}", w.history(&always));
    // The user may end it all the same, and is told.
    w.loaf(&["trust", w.dir.path().join("agent").to_str().unwrap()]);
    assert_eq!(w.loaf(&["set", &always, "--add-folder", w.dir.path().join("agent").to_str().unwrap()])["kind"], "ok");
    assert_eq!(count(&w.history(&always), |e| matches!(e, EventBody::Notice { level: NoticeLevel::Warning, text } if text.contains("only for this session"))), 1);
}

/// The agent has a helper from the start, as Claude has its tool servers. That one doesn't count, but what it starts during a turn does.
#[test]
fn a_program_it_started_keeps_it() {
    let mut w = World::asleep(Talk::Claude, json!({ "turns": [{ "when": "serve", "do": [{ "tool": { "name": "Bash", "input": {}, "output": "ok", "while_running": [{ "wait_for": "serves" }] } }] }] }));
    #[cfg(windows)]
    let file = |name: &str, text: &str| { let f = w.dir.path().join(name); std::fs::write(&f, text.replace('\n', "\r\n")).unwrap(); f };
    let mut setup = w.setup();
    #[cfg(windows)]
    let agent = file("agent.cmd", &format!("@echo off\nstart \"\" /b cmd /c \"\"%~dp0helper.cmd\"\" <nul >nul 2>nul\n\"{}\" %*\n", setup.program.display()));
    #[cfg(windows)]
    file("helper.cmd", "@echo off\n:wait\nping -n 2 127.0.0.1 >nul\nif not exist \"%~dp0agent\\serve\" goto wait\nstart \"\" /b cmd /c \"\"%~dp0server.cmd\"\"\n");
    #[cfg(windows)]
    file("server.cmd", "@echo off\necho.>\"%~dp0agent\\serves\"\n:wait\nping -n 2 127.0.0.1 >nul\nif not exist \"%~dp0agent\\enough\" goto wait\n");
    #[cfg(unix)]
    let agent = {
        let file = |name: &str, text: &str| { let f = w.dir.path().join(name); system::script(&f, text); f };
        file("helper", "while [ ! -e \"$here/agent/serve\" ]; do sleep 1; done\n\"$here/server\" &\n");
        file("server", ": > \"$here/agent/serves\"\nwhile [ ! -e \"$here/agent/enough\" ]; do sleep 1; done\n");
        file("agent.sh", &format!("\"$here/helper\" </dev/null >/dev/null 2>&1 &\n\"{}\" \"$@\"\n", setup.program.display()))
    };
    setup.program = agent;
    w.store().write(|w| w.save_agent(&setup)).unwrap();
    w.env.push(("LOAF_IDLE".into(), "1".into()));
    w.start_engine();
    let chat = w.start("serve me");
    w.go("serve");
    w.at_rest(&chat);
    for _ in 0..2 {
        std::thread::sleep(std::time::Duration::from_secs(4));
        assert!(w.line(&chat).running, "{:#?}", w.history(&chat));
        w.kill_engine();
        w.start_engine();
    }
    // Who ends it for a setting is told what ends with it.
    let warned = || w.history(&chat).iter().filter_map(|e| match &e.body { EventBody::Notice { level: NoticeLevel::Warning, text } => Some(text.clone()), _ => None }).collect::<Vec<_>>();
    assert_eq!(warned(), [""; 0]);
    std::fs::remove_file(w.dir.path().join("agent/serve")).unwrap();
    w.loaf(&["trust", w.dir.path().join("agent").to_str().unwrap()]);
    assert_eq!(w.loaf(&["set", &chat, "--add-folder", w.dir.path().join("agent").to_str().unwrap()])["kind"], "ok");
    let told = warned();
    assert!(told.len() == 1 && told[0].contains("a program it started ("), "{told:?}");
    // The next one has a helper too. Without a message it never begins a turn, and still the helper is its own.
    w.loaf(&["resume", &chat]);
    assert!(w.line(&chat).running);
    rests(&w, &chat);
    assert_eq!((w.line(&chat).state, warned().len()), (ChatState::Done, 1));
}

#[test]
fn an_agent_that_does_not_tell_of_work_in_the_background_is_left_alone() {
    let w = begin(Talk::Acp, json!({}));
    let chat = w.start("hello");
    w.at_rest(&chat);
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(w.line(&chat).running);
    w.loaf(&["close", &chat]);
}
