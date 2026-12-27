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

#[tokio::test(flavor = "multi_thread")]
async fn claude_and_grok_are_there_and_one_that_was_removed_stays_away() {
    let mut w = World::new(Talk::Acp, json!({}));
    assert_eq!(ids(&w), ["claude", "fake", "grok"]);
    let mut s = Screen::new(&w, vec![]).await;
    let (id, remove) = (CommandId::new(), Command::RemoveAgent { agent: "grok".into() });
    for _ in 0..2 { assert_eq!(s.ask_as(id, remove.clone()).await, Ok(Reply::Ok)); }
    assert_eq!(s.told.iter().filter(|m| matches!(m, FromEngine::AgentRemoved { agent } if agent.0 == "grok")).count(), 1);
    assert!(matches!(s.ask(remove).await, Err(Problem::NotThere { .. })));
    let bad = AgentSetup { id: "a b".into(), name: "x".into(), talk: Talk::Acp, program: "x".into(), args: vec![], env: Env::default() };
    assert!(s.ask(Command::AddAgent { agent: bad }).await.is_err());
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
async fn one_that_is_being_asked_when_the_engine_dies_is_ended_by_the_next() {
    let mut w = World::new(Talk::Acp, json!({}));
    // Reads all it is given, and says nothing before its end.
    let program = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/sort.exe");
    let (_r, mut to) = loaf_pipe::connect(w.pipe(), std::time::Duration::from_secs(20)).await.unwrap();
    to.send(&ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch: vec![] }).await.unwrap();
    let agent = AgentSetup { id: "deaf".into(), name: "Deaf".into(), talk: Talk::Acp, program, args: vec![], env: Env::default() };
    to.send(&ToEngine::Do { id: CommandId::new(), command: Command::AddAgent { agent } }).await.unwrap();
    let folder = w.dir.path().join("data/ask");
    let log = || std::fs::read_dir(&folder).into_iter().flatten().flatten().map(|f| f.path()).find(|p| p.extension().is_some_and(|e| e == "log"));
    wait_for("it is asked", || log().is_some_and(|l| std::fs::read_to_string(l).is_ok_and(|t| t.contains("initialize"))));
    let run = log().unwrap().file_stem().unwrap().to_str().unwrap().to_string();
    w.kill_engine();
    assert!(std::fs::exists(format!(r"\\.\pipe\loaf-keeper-{run}")).unwrap_or(true), "it ended with the engine, so this proves nothing");
    w.start_engine();
    wait_for("it is ended", || left(&w) == 0);
    assert!(!ids(&w).contains(&"deaf".into()));
}
