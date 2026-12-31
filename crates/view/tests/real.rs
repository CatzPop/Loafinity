//! The view with a real engine, real keepers and the fake agent, each a program of its own. The engine is ended by force again and again.

mod eye;
mod world;

use eye::*;
use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use loaf_view::*;
use serde_json::{Value, json};
use std::time::Duration;
use world::World;

const BOTH: [Talk; 2] = [Talk::Claude, Talk::Acp];

/// A new chat with this message, shown as soon as the engine has it.
fn start(w: &World, eye: &Eye, text: &str) -> ChatId {
    eye.on();
    let c = Command::Start { agent: "fake".into(), folder: w.shop(), text: Some(text.into()), attachments: vec![], model: None, effort: None, permissions: Permissions::default(), folders: vec![] };
    let Ok(Reply::Started { chat, .. }) = eye.ask(c) else { panic!("it isn't started\n{}", w.log()) };
    eye.show(&[chat]);
    chat
}
fn numbers(from: u64, to: u64) -> String { (from..=to).map(|n| n.to_string()).collect::<Vec<_>>().join("\n") }
fn shows(k: &Known, chat: ChatId, text: &str) -> bool { k.open.get(&chat).is_some_and(|o| shown(o).contains(text)) }

#[test]
fn starts_the_engine_streams_answers_and_quits() {
    for talk in BOTH {
        let tool = json!({ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } });
        let w = World::new(talk, &json!({ "every_ms": 3, "turns": [{ "when": "greet", "do": [{ "text": "a greeting of a few words" }] }, { "when": "use", "do": [tool, { "text": "used it" }] }, { "when": "stay", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] }] }));
        let eye = Eye::new(&w.pipe, Some(w.engine()));
        let chat = start(&w, &eye, "greet me");
        eye.until("the greeting", |k| eye.done(k, chat));
        eye.say(chat, "use it", When::Soon);
        let k = eye.until("the question", |k| k.asked.is_empty() && k.chats.get(&chat).is_some_and(|c| !c.asks.is_empty()));
        let ask = k.chats[&chat].asks[0].clone();
        let AskWhat::Approval { options, .. } = &ask.what else { panic!("{ask:?}") };
        let yes = options.iter().find(|o| o.what == ChoiceKind::AllowOnce).unwrap().id.clone();
        eye.tell(Command::Answer { chat, ask: ask.id.clone(), answer: Answer::Choice { id: yes, reason: None } });
        let k = eye.until("used", |k| shows(k, chat, "used it") && eye.done(k, chat));
        assert_eq!(shown(&k.open[&chat]), "a greeting of a few words\nused it", "{talk:?}");
        assert!(k.open[&chat].events.iter().any(|e| matches!(e.body, EventBody::AskAnswered { .. })));
        eye.check(true);
        eye.check_said();

        // The engine quits, and nothing starts it again but the user.
        eye.tell(Command::Quit { stop_chats: false });
        eye.until("it has quit", |k| k.link == Link::Ended);
        std::thread::sleep(Duration::from_millis(1500));
        assert!(eye.known().link == Link::Ended && !w.kill_engine());
        let last = eye.known();
        assert!(last.asked.is_empty() && eye.done(&last, chat), "all of it is still shown");
        eye.again();
        eye.on();
        eye.say(chat, "stay", When::Soon);
        eye.until("it works again", |k| shows(k, chat, "here I stay"));
        eye.tell(Command::Quit { stop_chats: true });
        eye.until("all have stopped", |k| k.link == Link::Ended && k.asked.is_empty());
        assert!(!w.kill_engine());
        eye.again();
        let k = eye.until("the stopped chat", |k| matches!(k.link, Link::On { .. }) && state(k, chat) == Some(ChatState::Stopped));
        assert!(!k.chats[&chat].running);
        eye.check(true);
        eye.finish(Duration::from_secs(5));
    }
}

/// In each round the agent has begun a text and waits for the test, so every engine ends in the middle of one.
#[test]
fn an_engine_that_ends_in_the_middle_of_a_text() {
    std::thread::scope(|s| for talk in BOTH { s.spawn(move || {
        const ROUNDS: usize = 20;
        let steps: Vec<Value> = (0..ROUNDS).flat_map(|n| [json!({ "half_text": format!("begun {n} and ") }), json!({ "wait_for": format!("go-{n}") }), json!({ "text": format!("ended {n}") }), json!({ "think": "hm" })]).collect();
        let w = World::new(talk, &json!({ "turns": [{ "when": "rounds", "do": steps }] }));
        let eye = Eye::new(&w.pipe, None);
        w.engine_alone();
        let chat = start(&w, &eye, "rounds");
        for n in 0..ROUNDS {
            eye.until(&format!("round {n}"), |k| shows(k, chat, &format!("begun {n} and")));
            assert!(w.kill_engine());
            let after = eye.until("the loss is seen", |k| !matches!(k.link, Link::On { .. }));
            assert!(shows(&after, chat, &format!("begun {n} and")), "it stays on the screen");
            // Every second time the text ends while nobody can see it, and a message comes in the meantime.
            if n % 2 == 0 { w.go(&format!("go-{n}")); }
            if n % 4 == 0 { eye.say(chat, &format!("said meanwhile {n}"), When::After); }
            w.engine_alone();
            eye.on();
            w.go(&format!("go-{n}"));
        }
        let k = eye.until("the end", |k| eye.done(k, chat));
        let all = shown(&k.open[&chat]);
        for n in 0..ROUNDS { assert_eq!(all.matches(&format!("begun {n} and ended {n}")).count(), 1, "{all}"); }
        eye.check(true);
        eye.check_said();
        for n in (0..ROUNDS).step_by(4) { assert_eq!(w.taken_up(&format!("said meanwhile {n}")), 1); }
    }); });
}

/// At any moment of a text that streams, as fast as the engine comes back.
#[test]
fn an_engine_that_ends_at_any_moment() {
    let w = World::new(Talk::Claude, &json!({ "every_ms": 4, "turns": [{ "when": "count", "do": [{ "count": { "to": 3000, "per_block": 70 } }] }] }));
    let eye = Eye::new(&w.pipe, None);
    w.engine_alone();
    let chat = start(&w, &eye, "count");
    let mut kills = 0;
    while kills < 25 && !eye.done(&eye.known(), chat) {
        let before = shown_now(&eye, chat);
        eye.until("more of it", |k| eye.done(k, chat) || k.open.get(&chat).is_some_and(|o| shown(o).len() > before));
        std::thread::sleep(Duration::from_millis(kills * 7 % 60));
        if kills % 5 == 0 { eye.say(chat, &format!("beside it {kills}"), When::After); }
        assert!(w.kill_engine());
        kills += 1;
        w.engine_alone();
    }
    assert!(kills >= 10, "only {kills} times");
    let k = eye.until("the end", |k| eye.done(k, chat));
    assert!(shown(&k.open[&chat]).starts_with(&numbers(1, 3000)), "{}", shown(&k.open[&chat]));
    eye.check(true);
    eye.check_said();
}
fn shown_now(eye: &Eye, chat: ChatId) -> usize { eye.known().open.get(&chat).map_or(0, |o| shown(o).len()) }

#[test]
fn starts_the_engine_again_when_it_is_gone() {
    let w = World::new(Talk::Claude, &json!({ "turns": [{ "when": "stay", "do": [{ "half_text": "begun " }, { "wait_for": "go" }, { "text": "ended" }] }] }));
    let eye = Eye::new(&w.pipe, Some(w.engine()));
    let chat = start(&w, &eye, "stay");
    for _ in 0..2 {
        eye.until("begun", |k| matches!(k.link, Link::On { .. }) && shows(k, chat, "begun"));
        assert!(w.kill_engine());
        eye.until("the loss is seen", |k| k.link == Link::Coming);
        eye.on();
    }
    w.go("go");
    let k = eye.until("the end", |k| eye.done(k, chat));
    assert_eq!(shown(&k.open[&chat]), "begun ended");
    eye.check(true);
}

/// The window can be started by a systemd service, as with a login. A PC without systemd, as in a container, has none; on GitHub it must be there.
#[cfg(target_os = "linux")]
#[test]
fn the_engine_goes_on_when_the_service_that_started_it_ends() {
    use std::{env, process::{Command, Stdio}};
    const ME: &str = "the_engine_goes_on_when_the_service_that_started_it_ends";
    fn systemctl(args: &[&str]) -> bool { Command::new("systemctl").arg("--user").args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()) }
    struct Service(String);
    impl Drop for Service { fn drop(&mut self) { systemctl(&["stop", &self.0]); } }
    // This same test plays the window in there.
    if let (Ok(pipe), Some(program)) = (env::var("LOAF_TEST_WINDOW"), env::var_os("LOAF_TEST_ENGINE")) {
        let _eye = Eye::new(&pipe, Some(Engine { program: program.into(), env: vec![] }));
        return std::thread::sleep(Duration::from_secs(600));
    }
    if !systemctl(&["show-environment"]) { assert!(env::var_os("CI").is_none(), "no systemd for this user"); eprintln!("not tested: no systemd for this user"); return; }

    let w = World::new(Talk::Claude, &json!({ "turns": [{ "when": "stay", "do": [{ "half_text": "begun " }, { "wait_for": "go" }, { "text": "ended" }] }] }));
    let (service, engine) = (Service(format!("{}.service", w.pipe)), w.engine());
    let vars = engine.env.into_iter().chain([("LOAF_TEST_WINDOW".into(), w.pipe.clone().into()), ("LOAF_TEST_ENGINE".into(), engine.program.into())]);
    let vars = vars.map(|(n, v)| format!("--setenv={}={}", n.to_str().unwrap(), v.to_str().unwrap()));
    assert!(Command::new("systemd-run").args(["--user", "--quiet", "--collect", "--unit", &service.0]).args(vars).arg(env::current_exe().unwrap()).args(["--exact", ME, "--nocapture"]).status().unwrap().success());
    let eye = Eye::new(&w.pipe, None);
    let chat = start(&w, &eye, "stay");
    eye.until("begun", |k| shows(k, chat, "begun"));
    // It is taken out while it works already.
    let place = || std::fs::read_to_string(format!("/proc/{}/cgroup", w.engine_pid())).unwrap();
    let began = std::time::Instant::now();
    while place().contains(&service.0) { assert!(began.elapsed() < Duration::from_secs(30), "it stays in the service: {}", place()); std::thread::sleep(Duration::from_millis(20)); }
    let (pid, before) = (w.engine_pid(), eye.pictures().len());
    assert!(place().contains(&format!("/loaf-engine-{pid}-")), "{}", place());
    assert!(systemctl(&["stop", &service.0]) && !systemctl(&["is-active", &service.0]));
    w.go("go");
    let k = eye.until("the end", |k| eye.done(k, chat));
    assert_eq!((shown(&k.open[&chat]).as_str(), w.engine_pid()), ("begun ended", pid));
    assert!(eye.pictures()[before..].iter().all(|k| matches!(k.link, Link::On { .. })), "the connection was lost");
}

#[test]
fn chats_that_are_left_and_shown_again() {
    let w = World::new(Talk::Claude, &json!({ "every_ms": 3, "turns": [{ "when": "count", "do": [{ "count": { "to": 1500, "per_block": 50 } }] }] }));
    let eye = Eye::new(&w.pipe, None);
    w.engine_alone();
    let (a, b) = (start(&w, &eye, "count one"), start(&w, &eye, "count two"));
    for n in 0..60 {
        eye.show([&[a][..], &[b], &[a, b], &[], &[b, a]][n % 5]);
        std::thread::sleep(Duration::from_millis(n as u64 * 13 % 50));
        if n % 20 == 19 { assert!(w.kill_engine()); w.engine_alone(); }
    }
    eye.show(&[a, b]);
    let k = eye.until("both", |k| eye.done(k, a) && eye.done(k, b));
    for c in [a, b] { assert_eq!(shown(&k.open[&c]), numbers(1, 1500)); }
    eye.check(false);
    eye.tell(Command::Delete { chat: a });
    let k = eye.until("it is gone", |k| !k.chats.contains_key(&a) && k.asked.is_empty());
    assert!(!k.open.contains_key(&a) && k.open.contains_key(&b));
}

#[test]
fn a_long_chat_is_read_in_pages() {
    let w = World::new(Talk::Claude, &json!({}));
    let turn = |n: u64| [EventBody::TurnStarted, EventBody::Text { block: format!("b{n}").as_str().into(), text: format!("line {n}") }, EventBody::TurnEnded { end: TurnEnd::Finished, need: None }];
    let long = w.old_chat((0..1000).flat_map(turn).collect());
    // One turn of many steps: a part of it would be misleading, so all of it comes.
    let one = w.old_chat([vec![EventBody::TurnStarted], (0..700).map(|n| turn(n)[1].clone()).collect(), vec![turn(0)[2].clone()]].concat());
    w.engine_alone();
    let eye = Eye::new(&w.pipe, None);
    eye.show(&[long, one]);
    let k = eye.until("the newest", |k| [long, one].iter().all(|c| k.open.get(c).is_some_and(|o| o.ready)) && !k.open[&one].more);
    assert_eq!((k.open[&long].events.len(), k.open[&long].more, k.open[&one].events.len()), (200, true, 702));
    eye.older(long);
    let k = eye.until("older ones", |k| k.open[&long].events.len() > 200);
    assert_eq!((k.open[&long].first(), k.open[&long].last()), (2601, 3000));
    eye.reach(long, 1200);
    assert!(w.kill_engine());
    w.engine_alone();
    let k = eye.until("as far back as asked", |k| k.open[&long].first() <= 1200);
    assert!(k.open[&long].more && k.open[&long].trouble.is_none());
    eye.reach(long, 1);
    eye.until("all", |k| !k.open[&long].more && k.open[&long].events.len() == 3000);
    eye.check(true);
}
