//! Which agents there are: Claude and Grok from the start, one the user adds with a name and a command, and one that goes.

mod world;

use loaf_core::{command::*, event::*, ids::CommandId, plugin::Env, status::ChatState};
use loaf_fake_agent::tally::What;
use serde_json::{Value, json};
use world::*;

fn agents(w: &World) -> Vec<AgentLine> { serde_json::from_value(w.loaf(&["agents"])["agents"].clone()).unwrap() }
fn ids(w: &World) -> Vec<String> { agents(w).into_iter().map(|a| a.id.0).collect() }
/// What is left of agents that were asked.
fn left(w: &World) -> usize { std::fs::read_dir(w.dir.path().join("data/ask")).into_iter().flatten().flatten().filter(|f| f.path().is_file()).count() }
/// `loaf agent add` with the fake agent.
fn add(w: &World, name: &str, talk: &str, more: &[&str]) -> Value {
    let at = |p: &str| w.dir.path().join(p).display().to_string();
    let (exe, dir, script) = (program("loaf-fake-agent").display().to_string(), at("agent"), at("script.json"));
    let dialect = if talk == "acp" { "--dialect=acp" } else { "--dialect=claude" };
    let command = [exe.as_str(), dialect, "--dir", &dir, "--script", &script];
    w.loaf(&[&["agent", "add", "--talk", talk][..], more, &[name], &command].concat())
}
fn why(r: &Value) -> &str { r["problem"]["text"].as_str().unwrap_or_else(|| panic!("{r}")) }

#[test]
fn one_added_with_a_name_and_a_command_runs_a_whole_chat() {
    for talk in ["acp", "claude"] {
        let w = World::new(Talk::Acp, json!({ "version": "7.8.9", "turns": [{ "when": "greet", "do": [{ "text": "a greeting" }] }] }));
        assert_eq!(add(&w, "My  Agent", talk, &[]), json!({ "kind": "agent_added", "agent": "my-agent", "note": null }), "{}", w.log());
        let a = agents(&w).into_iter().find(|a| a.id.0 == "my-agent").unwrap();
        assert_eq!((a.name.as_str(), a.found, a.tested, a.abilities.resume, a.abilities.models.is_empty()), ("My Agent", Some(true), false, true, false));
        if talk == "acp" { assert_eq!(a.abilities.version.as_deref(), Some("7.8.9")); }
        assert!(!w.agent_got().iter().any(|g| matches!(g.what, What::Message { .. })), "asking it costs tokens");
        wait_for("nothing is left of it", || left(&w) == 0);

        let shop = w.dir.path().join("shop");
        let r = w.loaf(&["start", "my-agent", "greet me", "--folder", shop.to_str().unwrap()]);
        let chat = r["chat"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
        w.at_rest(&chat);
        w.loaf(&["send", &chat, "more"]);
        let all = w.at_rest(&chat);
        assert_eq!((text(&all).as_str(), w.line(&chat).state), ("a greeting\nYou said: more", ChatState::Done), "{all:#?}");
        // The version is known in every way of talking now.
        assert_eq!(agents(&w).into_iter().find(|a| a.id.0 == "my-agent").unwrap().abilities.version.as_deref(), Some("7.8.9"));

        // Its log is read with its way of talking after a restart.
        assert!(why(&w.loaf(&["agent", "remove", "my-agent"])).contains("is running"));
        assert!(why(&add(&w, "My Agent", if talk == "acp" { "claude" } else { "acp" }, &["--change"])).contains("is running"));
        assert_eq!(add(&w, "My Agent", talk, &["--change", "--env", "A=b"])["kind"], "agent_added");
        w.loaf(&["close", &chat]);
        assert_eq!(w.loaf(&["agent", "remove", "my-agent"])["kind"], "ok");
        assert!(!ids(&w).contains(&"my-agent".into()));
        assert_eq!(w.history(&chat).last().map(|e| matches!(e.body, EventBody::Closed)), Some(true), "its chats stay");

        // Those can go on only in their own way of talking, also after the agent was away.
        let other = if talk == "acp" { "claude" } else { "acp" };
        for there in [false, true] {
            if there { assert_eq!(add(&w, "My Agent", talk, &[])["kind"], "agent_added"); }
            assert!(why(&add(&w, "My Agent", other, &["--change"])).contains("under another name"), "there: {there}");
        }
        w.loaf(&["send", &chat, "once more"]);
        assert!(text(&w.at_rest(&chat)).ends_with("You said: once more"));
        w.loaf(&["close", &chat]);
    }
}

#[test]
fn one_that_does_not_start_is_not_saved_and_says_why() {
    let w = World::new(Talk::Acp, json!({ "wont_start": "the licence has run out" }));
    let r = add(&w, "Mine", "acp", &[]);
    assert!(why(&r).contains("wasn't saved") && why(&r).contains("the licence has run out"), "{r}");
    let r = w.loaf(&["agent", "add", "Mine", "no-such-agent-here", "acp"]);
    assert!(why(&r).contains("there is no program no-such-agent-here"), "{r}");
    w.script(json!({ "signed_out": true }));
    assert!(!ids(&w).contains(&"mine".into()));
    // This one works, and the rest is for the user.
    let r = add(&w, "Mine", "acp", &[]);
    assert!(r["note"].as_str().is_some_and(|n| n.contains("Sign in first")), "{r}");
    assert!(ids(&w).contains(&"mine".into()));
    wait_for("nothing is left of them", || left(&w) == 0);
}

#[test]
fn one_that_tells_nothing_of_itself_is_added_and_one_that_refuses_says_why() {
    let w = World::new(Talk::Acp, json!({ "bare": true }));
    assert_eq!(add(&w, "Mine", "acp", &[])["kind"], "agent_added");
    w.script(json!({ "refuses": "this version is too old" }));
    let r = add(&w, "Old", "claude", &[]);
    assert!(why(&r).contains("this version is too old"), "{r}");
    assert!(ids(&w).contains(&"mine".into()) && !ids(&w).contains(&"old".into()));
}

#[test]
fn a_changed_one_that_wants_a_sign_in_keeps_what_is_known_of_it() {
    let w = World::new(Talk::Acp, json!({ "models": ["one", "two"] }));
    let models = || agents(&w).into_iter().find(|a| a.id.0 == "mine").unwrap().abilities.models.len();
    add(&w, "Mine", "acp", &[]);
    w.script(json!({ "signed_out": true, "version": "7.8.9" }));
    assert!(add(&w, "Mine", "acp", &["--change", "--env", "A=b"])["note"].is_string());
    assert_eq!((models(), agents(&w).into_iter().find(|a| a.id.0 == "mine").unwrap().abilities.version.as_deref()), (2, Some("7.8.9")));
}

/// A screen knows only the names of its variables, and never the values.
#[test]
fn a_changed_one_keeps_the_values_that_are_named() {
    let mut w = World::new(Talk::Acp, json!({ "version": "1" }));
    // What it is started with is seen in its version: the script it plays is in one of the variables.
    let scripts = ["2", "3"].map(|v| { let f = w.dir.path().join(format!("secret-{v}.json")); std::fs::write(&f, json!({ "version": v }).to_string()).unwrap(); f });
    let (exe, dir) = (program("loaf-fake-agent").display().to_string(), w.dir.path().join("agent").display().to_string());
    let add = |w: &World, name: &str, more: &[&str]| w.loaf(&[&["agent", "add"][..], more, &[name, &exe, "--dialect=acp", "--dir", &dir]].concat());
    let mine = |w: &World| agents(w).into_iter().find(|a| a.id.0 == "mine").unwrap();
    let script = format!("LOAF_FAKE_SCRIPT={}", scripts[0].display());
    assert_eq!(add(&w, "Mine", &["--env", &script, "--env", "KEY=very secret", "--env", "GONE=x"])["kind"], "agent_added", "{}", w.log());
    assert_eq!(mine(&w).abilities.version.as_deref(), Some("2"));

    // It is tried with them, so it tells what is true now.
    std::fs::write(&scripts[0], json!({ "version": "2.1" }).to_string()).unwrap();
    assert_eq!(add(&w, "MINE", &["--change", "--keep", "KEY", "--keep", "LOAF_FAKE_SCRIPT", "--keep", "KEY", "--env", "NEW=n"])["kind"], "agent_added", "{}", w.log());
    let a = mine(&w);
    assert_eq!((a.name.as_str(), a.abilities.version.as_deref(), &a.env_names[..]), ("MINE", Some("2.1"), &["KEY", "LOAF_FAKE_SCRIPT", "NEW"].map(String::from)[..]));

    // One it doesn't have, and one that is to get another value too: nothing changes.
    for (more, says) in [(&["--change", "--keep", "GONE"][..], "no variable GONE"), (&["--change", "--keep", "KEY", "--env", "KEY=other"], "can't both keep"), (&["--change", "--keep", "KEY=very secret"], "named without")] {
        let r = add(&w, "Mine", more);
        assert!(why(&r).contains(says) && !r.to_string().contains("very secret"), "{r}");
    }
    // One variable on Windows, and two elsewhere.
    let r = add(&w, "MINE", &["--change", "--keep", "KEY", "--keep", "LOAF_FAKE_SCRIPT", "--env", "Key=other"]);
    assert_eq!(r["kind"] == "agent_added", !cfg!(windows), "{r}");
    let other = format!("LOAF_FAKE_SCRIPT={}", scripts[1].display());
    assert_eq!(add(&w, "Mine", &["--change", "--keep", "KEY", "--env", &other])["kind"], "agent_added", "{}", w.log());
    assert_eq!(mine(&w).abilities.version.as_deref(), Some("3"));

    let told = w.loaf(&["agents"]).to_string() + &w.log();
    assert!(!told.contains("very secret") && !told.contains("secret-"), "{told}");
    w.kill_engine();
    let env = w.store().agent(&"mine".into()).unwrap().unwrap().setup.env.0;
    assert_eq!(env, [("KEY".to_string(), "very secret".to_string()), ("LOAF_FAKE_SCRIPT".into(), scripts[1].display().to_string())].into());
}

/// One that isn't there has nothing to keep.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_one_can_keep_nothing() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let agent = AgentSetup { id: "mine".into(), ..w.setup() };
    w.start_engine();
    let mut s = Screen::new(&w, vec![]).await;
    for change in [false, true] {
        let r = s.ask(Command::AddAgent { agent: agent.clone(), change, keep: vec!["KEY".into()] }).await;
        assert!(matches!(&r, Err(Problem::Failed { text }) if text.contains("no variable KEY")), "{r:?}");
    }
    assert!(!ids(&w).contains(&"mine".into()));
}

/// Grok tells of one way of working by itself, and of the others only in an open chat.
#[test]
fn a_changed_grok_that_wants_a_sign_in_keeps_its_ways_of_working() {
    let w = World::new(Talk::Acp, json!({ "grok": true, "models": ["grok-fake", "claude-fake"] }));
    let known = || { let a = agents(&w).into_iter().find(|a| a.id.0 == "mine").unwrap().abilities; (a.models, a.permissions, a.in_plan) };
    add(&w, "Mine", "acp", &[]);
    let before = known();
    assert!(before.0.len() == 2 && before.1.len() > 1, "{before:?}");
    w.script(json!({ "grok": true, "signed_out": true }));
    assert!(add(&w, "Mine", "acp", &["--change", "--env", "A=b"])["note"].is_string());
    assert_eq!(known(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_added_at_once_with_one_name_the_second_is_refused() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let setup = w.setup();
    w.start_engine();
    let (mut a, mut b) = (Screen::new(&w, vec![]).await, Screen::new(&w, vec![]).await);
    let one = |name: &str| Command::AddAgent { agent: AgentSetup { id: "mine".into(), name: name.into(), ..setup.clone() }, change: false, keep: vec![] };
    let (a, b) = tokio::join!(a.ask(one("A")), b.ask(one("B")));
    let (name, no) = match (a, b) { (Ok(_), Err(no)) => ("A", no), (Err(no), Ok(_)) => ("B", no), both => panic!("{both:?}") };
    assert!(matches!(&no, Problem::Failed { text } if text.contains("already")), "{no:?}");
    assert_eq!(agents(&w).into_iter().find(|a| a.id.0 == "mine").unwrap().name, name);
}

/// Its log goes on, and tells of the program as it was.
#[test]
fn a_chat_that_runs_the_old_program_says_nothing_of_the_new_one() {
    let w = World::new(Talk::Claude, json!({ "models": ["old"], "turns": [{ "when": "key", "do": [{ "raw": { "type": "system", "subtype": "init", "apiKeySource": "made-up" } }, { "text": "told" }] }] }));
    let models = || agents(&w).into_iter().find(|a| a.id.0 == "mine").unwrap().abilities.models.into_iter().map(|m| m.id).collect::<Vec<_>>();
    add(&w, "Mine", "claude", &[]);
    let shop = w.dir.path().join("shop");
    let chat = w.loaf(&["start", "mine", "hello", "--folder", shop.to_str().unwrap()])["chat"].as_str().unwrap().to_string();
    w.at_rest(&chat);
    w.script(json!({ "models": ["new"] }));
    assert_eq!(add(&w, "Mine", "claude", &["--change", "--env", "A=b"])["kind"], "agent_added");
    w.loaf(&["send", &chat, "key"]);
    assert!(text(&w.at_rest(&chat)).ends_with("told"));
    // The chat itself is paid as its own agent says.
    assert!(w.line(&chat).costs_extra);
    assert_eq!(models(), ["new"]);
    w.loaf(&["close", &chat]);
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_and_grok_are_there_and_one_that_was_removed_stays_away() {
    let mut w = World::new(Talk::Acp, json!({}));
    assert_eq!(ids(&w), ["claude", "fake", "grok"]);
    let mut s = Screen::new(&w, vec![]).await;
    let (id, remove) = (CommandId::new(), Command::RemoveAgent { agent: "grok".into() });
    for _ in 0..2 { assert_eq!(s.ask_as(id, remove.clone()).await, Ok(Reply::Ok)); }
    assert_eq!(s.told.iter().filter(|m| matches!(m, FromEngine::AgentRemoved { agent, was: Some(_) } if agent.0 == "grok")).count(), 1);
    assert!(matches!(s.ask(remove).await, Err(Problem::NotThere { .. })));
    let bad = AgentSetup { id: "a b".into(), name: "x".into(), talk: Talk::Acp, program: "x".into(), args: vec![], env: Env::default() };
    assert!(s.ask(Command::AddAgent { agent: bad, change: false, keep: vec![] }).await.is_err());
    w.kill_engine();
    // What can't be read is not written over, but can be removed.
    assert_eq!(rusqlite::Connection::open(w.db()).unwrap().execute("UPDATE agents SET setup = '{}' WHERE id = 'claude'", []).unwrap(), 1);
    w.start_engine();
    assert_eq!(ids(&w), ["fake"]);
    let r = add(&w, "Claude", "acp", &[]);
    assert!(why(&r).contains("can't be read"), "{r}");
    assert_eq!(w.loaf(&["agent", "remove", "claude"])["kind"], "ok");
    assert_eq!(add(&w, "Claude", "acp", &[])["kind"], "agent_added");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_is_being_asked_when_the_engine_ends_is_ended_too() {
    for quits in [true, false] {
        let mut w = World::new(Talk::Acp, json!({}));
        let program = system::deaf();
        let (_r, mut to) = hello(w.pipe(), vec![]).await;
        let agent = AgentSetup { id: "deaf".into(), name: "Deaf".into(), talk: Talk::Acp, program, args: vec![], env: Env::default() };
        to.send(&ToEngine::Do { id: CommandId::new(), command: Command::AddAgent { agent, change: false, keep: vec![] } }).await.unwrap();
        let folder = w.dir.path().join("data/ask");
        let log = || std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()).find(|p| p.extension().is_some_and(|e| e == "log"));
        wait_for("it is asked", || log().is_some_and(|l| std::fs::read_to_string(l).is_ok_and(|t| t.contains("initialize"))));
        let run = log().unwrap().file_stem().unwrap().to_str().unwrap().to_string();
        if quits {
            // The chats go on without an engine, but nobody would ever see this one.
            assert_eq!(w.loaf(&["quit"])["kind"], "ok");
            assert!(w.wait_engine());
            assert_eq!(left(&w), 0);
            continue;
        }
        w.kill_engine();
        assert!(system::keeper_is_there(&run), "it ended with the engine, so this proves nothing");
        w.start_engine();
        wait_for("it is ended", || left(&w) == 0);
        assert!(!ids(&w).contains(&"deaf".into()));
    }
}

/// `loaf check`: a whole small chat, and only then the agent counts as tried.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_tells_whether_an_agent_works() {
    let command = "echo pineapple > loaf-check.txt";
    let turn = |ask: bool| json!({ "when": "Run exactly", "do": [{ "tool": { "name": "Bash", "input": { "command": command }, "output": "", "ask": ask } }, { "text": "Done." }] });
    let script = |talk, ask| json!({ "grok": talk == Talk::Acp, "limits": { "week": 5.0 }, "turns": [turn(ask), { "when": "Count from", "do": [{ "text": "one" }, { "hang": "quiet" }] }, { "when": "Which word", "do": [{ "text": "Pineapple." }] }] });
    for talk in [Talk::Acp, Talk::Claude] {
        let w = World::new(talk, script(talk, true));
        let at = w.dir.path().join("check");
        let check = || w.loaf(&["check", "fake", "--folder", at.to_str().unwrap()]);
        std::fs::create_dir(&at).unwrap();
        assert_eq!(check()["problem"]["kind"], "not_trusted", "a folder the user names is theirs to trust");
        w.loaf(&["trust", at.to_str().unwrap()]);
        let tested = || agents(&w).into_iter().find(|a| a.id.0 == "fake").unwrap().tested;
        let r = check();
        assert_eq!(r["kind"], "checked", "{talk:?}: {r}");
        let steps = r["steps"].to_string();
        assert!(["asks before", "tokens", "can be stopped", "still knows"].iter().all(|s| steps.contains(s)) && steps.contains("tells the limits") && !steps.contains("doesn't know yet"), "{talk:?}: {steps}");
        assert!(tested() && w.loaf(&["list"])["chats"].as_array().unwrap().is_empty());
        // One that asks nobody any more. Its chat stays, to be looked at.
        w.script(script(talk, false));
        let r = check();
        assert!(r["text"].as_str().is_some_and(|t| t.contains("didn't ask before")) && !tested(), "{talk:?}: {r}");
        let chats = w.loaf(&["list"])["chats"].clone();
        assert_eq!((chats.as_array().unwrap().len(), &chats[0]["state"]), (1, &json!("closed")));
    }
}
