//! What goes for any agent: the folder must be trusted, the public list, its models, and the mark on chats that cost extra.

mod world;

use loaf_core::{command::*, event::*, plugin::{Env, Model}};
use loaf_fake_agent::tally::What;
use serde_json::json;
use std::{io::{BufRead, BufReader, Write}, net::TcpListener};
use world::*;

fn started(w: &World) -> usize { w.agent_got().iter().filter(|g| matches!(g.what, What::Started { .. })).count() }

#[tokio::test(flavor = "multi_thread")]
async fn no_agent_starts_in_a_folder_before_it_is_trusted() {
    let mut w = World::new(Talk::Acp, json!({}));
    let folder = w.dir.path().join("new");
    let at = folder.to_str().unwrap().to_string();
    let mut s = Screen::new(&w, vec![]).await;
    assert_eq!(w.loaf(&["trust", &at])["problem"]["kind"], "not_there");
    std::fs::create_dir(&folder).unwrap();
    for text in [&["hello"][..], &[]] {
        let r = w.loaf(&[&["start", "fake", "--folder", &at], text].concat());
        assert_eq!(r, json!({ "kind": "problem", "problem": { "kind": "not_trusted", "folder": at } }));
    }
    assert!(w.loaf(&["list"])["chats"].as_array().unwrap().is_empty());
    assert_eq!(w.loaf(&["trust", &at])["kind"], "ok");
    s.ask(Command::List).await.unwrap();
    assert!(s.told.iter().any(|m| matches!(m, FromEngine::Project { project } if project.trusted && project.folder == folder)), "{:?}", s.told);
    let other = if cfg!(all(unix, not(target_os = "macos"))) { format!("{at}/./") } else { at.to_uppercase() };
    // Asked once: another spelling is the same folder, and the next engine knows it too.
    let chat = w.loaf(&["start", "fake", "hello", "--folder", &other])["chat"].as_str().unwrap().to_string();
    w.at_rest(&chat);
    w.loaf(&["close", &chat]);
    w.kill_engine();
    let known = |w: &World, trusted: u8| rusqlite::Connection::open(w.db()).unwrap().execute("UPDATE projects SET trusted = ? WHERE trusted != ?", [trusted, trusted]).unwrap();
    assert_eq!(known(&w, 1), 0);
    // Chats from before there was such a question.
    assert_eq!(known(&w, 0), 2);
    w.start_engine();
    let before = started(&w);
    for command in [&["send", &chat, "more"][..], &["resume", &chat]] { assert_eq!(w.loaf(command)["problem"]["kind"], "not_trusted", "{command:?}"); }
    assert_eq!((started(&w), count(&w.history(&chat), |e| matches!(e, EventBody::MessageAdded { .. }))), (before, 1));
    w.loaf(&["trust", &at]);
    assert_eq!(w.loaf(&["send", &chat, "more"])["kind"], "accepted");
    assert!(text(&w.at_rest(&chat)).ends_with("You said: more"));
    w.loaf(&["close", &chat]);
}

/// Claude loads skills, commands and plugins from these too, and with `-p` it never asks.
#[tokio::test(flavor = "multi_thread")]
async fn an_extra_folder_must_be_trusted_too() {
    let mut w = World::new(Talk::Claude, json!({}));
    let at = |p: &str| { let f = w.dir.path().join(p); std::fs::create_dir_all(&f).unwrap(); f.to_str().unwrap().to_string() };
    let (shop, one, two) = (at("shop"), at("one"), at("two"));
    let refused = |r: &serde_json::Value, folder: &str| assert_eq!(*r, json!({ "kind": "problem", "problem": { "kind": "not_trusted", "folder": folder } }));
    for text in [&["hello"][..], &[]] { refused(&w.loaf(&[&["start", "fake", "--folder", &shop, "--add-folder", &one], text].concat()), &one); }
    assert!(w.loaf(&["list"])["chats"].as_array().unwrap().is_empty());
    w.loaf(&["trust", &one]);
    let chat = w.loaf(&["start", "fake", "hello", "--folder", &shop, "--add-folder", &one])["chat"].as_str().unwrap().to_string();
    w.at_rest(&chat);
    // While its agent runs, and without one.
    for ends in [false, true] {
        if ends { w.loaf(&["close", &chat]); }
        refused(&w.loaf(&["set", &chat, "--add-folder", &two]), &two);
        assert_eq!((w.line(&chat).folders.len(), w.line(&chat).running), (1, !ends));
    }
    // Chats from before there was such a question: asked before the agent starts, and the folder can be taken out without a yes.
    w.kill_engine();
    rusqlite::Connection::open(w.db()).unwrap().execute("UPDATE projects SET trusted = 0 WHERE name = 'one'", []).unwrap();
    w.start_engine();
    refused(&w.loaf(&["send", &chat, "more"]), &one);
    assert_eq!(w.loaf(&["set", &chat, "--remove-folder", &one])["kind"], "ok");
    assert_eq!(w.loaf(&["send", &chat, "more"])["kind"], "accepted");
    w.at_rest(&chat);
    w.loaf(&["close", &chat]);
}

/// Answers every request with this, and gives its address.
fn serve(status: &'static str, body: String) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/list.json", l.local_addr().unwrap());
    std::thread::spawn(move || for c in l.incoming() {
        let Ok(mut c) = c else { return };
        let mut line = String::new();
        let mut r = BufReader::new(c.try_clone().unwrap());
        while r.read_line(&mut line).is_ok_and(|n| n > 2) { line.clear(); }
        write!(c, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).ok();
    });
    address
}

#[tokio::test(flavor = "multi_thread")]
async fn one_of_the_public_list_is_picked_added_and_runs() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let mut list: serde_json::Value = serde_json::from_str(include_str!("public-agents.json")).unwrap();
    let at = |p: &str| w.dir.path().join(p).display().to_string();
    let args = json!(["--dialect", "acp", "--dir", at("agent"), "--script", at("script.json")]);
    let here = format!("{}-{}", if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS }, std::env::consts::ARCH);
    let file = format!("loaf-fake-agent{}", std::env::consts::EXE_SUFFIX);
    list["agents"].as_array_mut().unwrap().push(json!({ "id": "made-up", "name": "Made Up", "version": "1", "description": "Fake", "distribution": { "binary": { here: { "archive": "https://example.com/x.zip", "cmd": format!("./bin\\{file}"), "args": args } } } }));
    // As if the user had installed it.
    let programs = program("loaf-fake-agent").parent().unwrap().to_path_buf();
    let path = std::env::join_paths(std::iter::once(programs).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
    w.env = vec![("LOAF_PUBLIC_LIST".into(), serve("200 OK", list.to_string())), ("PATH".into(), path.into_string().unwrap())];
    w.start_engine();

    let r = w.loaf(&["agent", "public"]);
    assert_eq!(r["agents"].as_array().map(Vec::len), Some(7), "{r}");
    let mut s = Screen::new(&w, vec![]).await;
    let Ok(Reply::PublicAgents { agents }) = s.ask(Command::PublicAgents).await else { panic!("no list") };
    let one = agents.into_iter().find(|a| a.id == "made-up").unwrap();
    assert_eq!((started(&w), w.loaf(&["agents"])["agents"].as_array().unwrap().len()), (0, 3), "looking at the list starts and adds nothing");
    let setup = one.setup.unwrap();
    assert_eq!(setup.program.to_str(), Some(file.as_str()));
    assert_eq!(s.ask(Command::AddAgent { agent: setup, change: false, keep: vec![] }).await, Ok(Reply::AgentAdded { agent: "made-up".into(), note: None }), "{}", w.log());
    let shop = w.dir.path().join("shop");
    let chat = w.loaf(&["start", "made-up", "hello", "--folder", shop.to_str().unwrap()])["chat"].as_str().unwrap().to_string();
    assert_eq!(text(&w.at_rest(&chat)), "You said: hello");
    w.loaf(&["close", &chat]);
}

#[test]
fn a_public_list_that_can_not_be_had_says_why() {
    let nobody = format!("http://{}/", TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap());
    for (address, why) in [(nobody, "can't be fetched"), (serve("404 Not Found", String::new()), "404"), (serve("200 OK", "<html>sign in to this wifi</html>".into()), "a form this app can't read")] {
        let mut w = World::asleep(Talk::Acp, json!({}));
        w.env = vec![("LOAF_PUBLIC_LIST".into(), address)];
        w.start_engine();
        let r = w.loaf(&["agent", "public"]);
        assert!(r["problem"]["text"].as_str().is_some_and(|t| t.contains("the public list of agents") && t.contains(why)), "{why}: {r}");
        assert_eq!(w.loaf(&["list"])["kind"], "chats", "the engine goes on");
    }
}

#[test]
fn the_models_of_an_agent_are_known_before_its_first_chat() {
    for talk in [Talk::Acp, Talk::Claude] {
        let w = World::new(talk, json!({ "models": ["one", "two"] }));
        let models = |r: &serde_json::Value| serde_json::from_value::<Vec<Model>>(r["agents"][0]["abilities"]["models"].clone()).unwrap_or_else(|e| panic!("{e}: {r}")).into_iter().map(|m| m.id).collect::<Vec<_>>();
        assert_eq!(models(&w.loaf(&["models", "fake"])), [""; 0]);
        let both = ["one", "two"];
        assert_eq!(models(&w.loaf(&["models", "fake", "--ask"])), both, "{}", w.log());
        assert!(!w.agent_got().iter().any(|g| matches!(g.what, What::Message { .. })), "asking it costs tokens");
        // One that doesn't answer now keeps what is known of it.
        w.script(json!({ "wont_start": "the licence has run out" }));
        let r = w.loaf(&["models", "fake", "--ask"]);
        assert!(r["problem"]["text"].as_str().is_some_and(|t| t.contains("the licence has run out")), "{r}");
        if talk == Talk::Acp {
            w.script(json!({ "signed_out": true }));
            assert!(w.loaf(&["models", "fake", "--ask"])["problem"]["text"].as_str().is_some_and(|t| t.contains("Sign in first")));
        }
        assert_eq!(models(&w.loaf(&["models", "fake"])), both);
        assert_eq!(w.loaf(&["models", "nobody", "--ask"])["problem"]["kind"], "not_there");
    }
}

#[test]
fn a_chat_is_marked_while_its_model_costs_extra() {
    let w = World::new(Talk::Acp, json!({ "grok": true, "models": ["grok-fake", "claude-fake"] }));
    let chat = w.start("hello");
    w.at_rest(&chat);
    assert!(!w.line(&chat).costs_extra);
    // While its agent runs, and without one.
    for ends in [false, true] {
        if ends { w.loaf(&["close", &chat]); }
        for (model, extra) in [("claude-fake", true), ("grok-fake", false)] {
            assert_eq!(w.loaf(&["set", &chat, "--model", model])["kind"], "ok");
            wait_for("the mark fits the model", || { let l = w.line(&chat); l.model.as_deref() == Some(model) && l.costs_extra == extra });
        }
    }
    // Models that aren't in its list go by their names, not by the mark of the one before.
    for (model, extra) in [("claude-new", true), ("claude-fake", true), ("grok-new", false), ("claude-new", true)] {
        assert_eq!(w.loaf(&["set", &chat, "--model", model])["kind"], "ok");
        assert_eq!(w.line(&chat).costs_extra, extra, "{model}");
    }
    // Also when the list is told again without it.
    w.loaf(&["models", "fake", "--ask"]);
    assert!(w.line(&chat).costs_extra);
    // Before anything is spent, once its models are known.
    let shop = w.dir.path().join("shop");
    let chat = w.loaf(&["start", "fake", "--model", "claude-fake", "--folder", shop.to_str().unwrap()])["chat"].as_str().unwrap().to_string();
    assert!(w.line(&chat).costs_extra);
    // The same when no model that costs extra is left in the list.
    w.script(json!({ "grok": true, "models": ["grok-fake"] }));
    assert_eq!(w.loaf(&["models", "fake", "--ask"])["agents"][0]["abilities"]["models"].as_array().unwrap().len(), 1);
    assert!(w.line(&chat).costs_extra);
    for (model, extra) in [("grok-new", false), ("claude-new", true)] {
        assert_eq!(w.loaf(&["set", &chat, "--model", model])["kind"], "ok");
        assert_eq!(w.line(&chat).costs_extra, extra, "{model}, none listed");
    }
}

/// Claude tells of a key only when a turn begins, and each chat may have another one.
#[test]
fn a_chat_paid_with_a_key_is_marked_by_what_its_own_agent_told() {
    let w = World::new(Talk::Claude, json!({ "key": true, "version": "7.8.9" }));
    let says = |chat: &str, text: &str| { assert_eq!(w.loaf(&["send", chat, text])["kind"], "accepted"); w.at_rest(chat); };
    let list = || { let a = w.loaf(&["models", "fake"])["agents"][0]["abilities"].clone(); (a["version"].as_str().map(String::from), a["models"].as_array().unwrap().iter().all(|m| m["costs_extra"] == true)) };
    let key = w.start("hello");
    w.at_rest(&key);
    assert!(w.line(&key).costs_extra);
    // To ask the agent takes no turn, so it doesn't tell of the key: what was known stays.
    assert_eq!(w.loaf(&["models", "fake", "--ask"])["kind"], "agents");
    assert_eq!(list(), (Some("7.8.9".into()), true), "asked again");
    says(&key, "more");
    assert!(w.line(&key).costs_extra, "the agent was asked again");
    // A second chat on a plan.
    w.script(json!({ "version": "7.8.9" }));
    let plan = w.start("hello");
    w.at_rest(&plan);
    assert!(!w.line(&plan).costs_extra);
    assert_eq!(list(), (Some("7.8.9".into()), false), "what was told last");
    says(&key, "more");
    assert!(w.line(&key).costs_extra, "the other chat is on a plan");
    // And a third with the key: the list is marked again.
    w.script(json!({ "key": true, "version": "7.8.9" }));
    let third = w.start("hello");
    w.at_rest(&third);
    assert!(w.line(&third).costs_extra && list().1);
    // Before a new chat has told: as the agent was paid last.
    let shop = w.dir.path().join("shop");
    let empty = w.loaf(&["start", "fake", "--folder", shop.to_str().unwrap()])["chat"].as_str().unwrap().to_string();
    assert!(w.line(&empty).costs_extra);
    w.loaf(&["rename", &plan, "On a plan"]);
    says(&plan, "more");
    assert!(!w.line(&plan).costs_extra, "the other chat has a key");
    // Started again with the plan now: known when its turn begins.
    w.script(json!({ "version": "7.8.9" }));
    w.loaf(&["close", &key]);
    assert!(w.line(&key).costs_extra);
    says(&key, "again");
    assert!(!w.line(&key).costs_extra);
    says(&empty, "hello");
    assert!(!w.line(&empty).costs_extra, "it was a guess");
    for c in [&key, &plan, &third, &empty] { w.loaf(&["close", c]); }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_empty_chat_is_marked_as_soon_as_the_models_of_its_agent_are_known() {
    for asked in [true, false] {
        let w = World::new(Talk::Acp, json!({ "grok": true, "models": ["grok-fake", "claude-fake"] }));
        let shop = w.dir.path().join("shop");
        let empty = w.loaf(&["start", "fake", "--model", "claude-fake", "--folder", shop.to_str().unwrap()])["chat"].as_str().unwrap().to_string();
        assert!(!w.line(&empty).costs_extra);
        let mut s = Screen::new(&w, vec![]).await;
        if asked { assert_eq!(w.loaf(&["models", "fake", "--ask"])["kind"], "agents"); } else { let other = w.start("hello"); w.at_rest(&other); w.loaf(&["close", &other]); }
        assert!(w.line(&empty).costs_extra, "asked: {asked}");
        // Screens are told too.
        s.ask(Command::List).await.unwrap();
        assert!(s.told.iter().any(|m| matches!(m, FromEngine::Chat { chat } if chat.costs_extra && chat.id.to_string() == empty)), "{:?}", s.told);
    }
}

/// An app from the Dock isn't told where Homebrew and the like put their programs, but the user's shell is. An agent and what it runs are found there.
#[cfg(unix)]
#[test]
fn an_agent_only_the_users_shell_knows_is_found_and_runs() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let bin = w.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    // It runs another one by name from there.
    system::script(&bin.join("made-up-agent"), "exec made-up-helper \"$@\"");
    system::script(&bin.join("made-up-helper"), &format!("exec '{}' \"$@\"", program("loaf-fake-agent").display()));
    let shell = w.dir.path().join("shell");
    let asked = w.dir.path().join("asked");
    let setup = AgentSetup { program: "made-up-agent".into(), ..w.setup() };
    w.store().write(|w| w.save_agent(&setup)).unwrap();
    // On a busy PC the first answer can be that they are still being looked for.
    let found = |w: &World| (0..10).find_map(|_| w.loaf(&["agents"])["agents"].as_array().map(|all| all.iter().find(|a| a["id"] == "fake").unwrap()["found"] == true)).unwrap();
    let refused = |w: &World| w.log().matches("the user's shell doesn't tell").count();
    // One that says more than it is asked for, one that hangs, and a good one that takes its time.
    for (does, good) in [("echo Good morning", false), ("sleep 600", false), ("sleep 2", true)] {
        system::script(&shell, &format!("echo asked >> '{}'\nPATH='{}':$PATH; export PATH\n{does}\neval \"$2\"", asked.display(), bin.display()));
        w.env = vec![("PATH".into(), "/usr/bin:/bin".into()), ("SHELL".into(), shell.to_str().unwrap().into())];
        std::fs::remove_file(&asked).ok();
        let before = refused(&w);
        w.start_engine();
        // Nothing else waits for it.
        assert_eq!(w.loaf(&["list"])["kind"], "chats");
        assert_eq!(found(&w), good, "{does}: {}", w.log());
        assert_eq!(refused(&w) - before, usize::from(!good), "{does}");
        if good {
            let chat = w.start("hello");
            assert_eq!(text(&w.at_rest(&chat)), "You said: hello", "{}", w.log());
            w.loaf(&["close", &chat]);
        }
        assert_eq!(std::fs::read_to_string(&asked).unwrap(), "asked\n", "once for each engine");
        w.kill_engine();
    }
}

/// By the program a chat would start, with its environment; on Mac and Linux also one that only the user's shell finds.
#[tokio::test(flavor = "multi_thread")]
async fn claude_is_asked_whether_the_user_is_signed_in() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let [bin, told, yes] = ["bin", "told", "yes"].map(|f| w.dir.path().join(f));
    std::fs::create_dir(&bin).unwrap();
    let write = |knows: bool| {
        std::fs::remove_file(&told).ok();
        let help = if knows { "  auth   Manage it" } else { "  other   Something" };
        // It ends with an error, as Claude does for somebody who isn't signed in.
        #[cfg(unix)]
        system::script(&bin.join("claude"), &format!("echo \"$* $KEY\" >> '{}'\n[ \"$1\" = --help ] && echo '{help}' && exit 0\n[ -e '{}' ] && echo '{{\"loggedIn\": true}}' && exit 0\necho '{{'; echo '\"loggedIn\": false}}'; exit 1", told.display(), yes.display()));
        #[cfg(windows)]
        std::fs::write(bin.join("claude.cmd"), format!("@echo off\r\necho %* %KEY%>>\"{}\"\r\nif \"%1\"==\"--help\" echo {help}& exit /b 0\r\nif exist \"{}\" echo {{\"loggedIn\": true}}& exit /b 0\r\necho {{\r\necho \"loggedIn\": false}}\r\nexit /b 1\r\n", told.display(), yes.display())).unwrap();
    };
    let heard = || std::fs::read_to_string(&told).unwrap_or_default().lines().map(|l| l.trim().to_string()).collect::<Vec<_>>();
    write(false);
    let claude = AgentSetup { id: "claude".into(), name: "Claude".into(), talk: Talk::Claude, program: "claude".into(), args: vec!["--more".into()], env: Env([("KEY".to_string(), "made-up".to_string())].into()) };
    w.store().write(|w| w.save_agent(&claude)).unwrap();
    #[cfg(unix)]
    {
        let shell = w.dir.path().join("shell");
        system::script(&shell, &format!("PATH='{}':$PATH; export PATH\neval \"$2\"", bin.display()));
        w.env = vec![("PATH".into(), "/usr/bin:/bin".into()), ("SHELL".into(), shell.to_str().unwrap().into())];
    }
    #[cfg(windows)]
    { w.env = vec![("PATH".into(), format!("{};{}", bin.display(), std::env::var("PATH").unwrap()))]; }
    w.start_engine();
    let mut s = Screen::new(&w, vec![]).await;
    let ask = || Command::AskSignIn { agent: "claude".into() };
    let says = |w: &World| w.loaf(&["agents"])["agents"].as_array().unwrap().iter().find(|a| a["id"] == "claude").unwrap()["signed_in"].clone();
    assert_eq!(s.ask(Command::AskSignIn { agent: "fake".into() }).await, Err(Problem::CannotDo));
    // An old one is never told words it doesn't know.
    assert_eq!(s.ask(ask()).await, Ok(Reply::Ok));
    assert_eq!((says(&w), heard()), (json!(null), vec!["--help made-up".to_string()]), "{}", w.log());
    write(true);
    assert_eq!(s.ask(ask()).await, Ok(Reply::Ok));
    assert_eq!((says(&w), heard()), (json!(false), ["--help made-up", "auth status made-up"].map(String::from).to_vec()), "{}", w.log());
    std::fs::write(&yes, "").unwrap();
    assert_eq!(s.ask(ask()).await, Ok(Reply::Ok));
    assert_eq!((says(&w), heard().len()), (json!(true), 3), "its help is known by now");
    // Every screen hears of it before the answer.
    assert!(s.told.iter().any(|m| matches!(m, FromEngine::Agent { agent } if agent.signed_in == Some(true))));
    let left = || std::fs::read_dir(w.dir.path().join("data/ask")).unwrap().flatten().filter(|f| f.path().is_file()).count();
    wait_for("nothing is left of them", || left() == 0);
}

/// By hand, on a PC with Claude Code. Costs no tokens.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "it needs the real one"]
async fn the_real_claude_says_whether_the_user_is_signed_in() {
    let w = World::new(Talk::Acp, json!({}));
    let mut s = Screen::new(&w, vec![]).await;
    for _ in 0..2 {
        let began = std::time::Instant::now();
        assert_eq!(s.ask(Command::AskSignIn { agent: "claude".into() }).await, Ok(Reply::Ok));
        let says = w.loaf(&["agents"])["agents"].as_array().unwrap().iter().find(|a| a["id"] == "claude").unwrap()["signed_in"].clone();
        println!("{says}, after {:?}", began.elapsed());
        assert!(says.is_boolean(), "{}", w.log());
    }
}

#[cfg(unix)]
#[test]
fn a_shell_that_hangs_ends_with_the_engine() {
    let mut w = World::asleep(Talk::Acp, json!({}));
    let (shell, pid) = (w.dir.path().join("shell"), w.dir.path().join("pid"));
    system::script(&shell, &format!("echo $$ > '{}'\nsleep 600", pid.display()));
    w.env = vec![("SHELL".into(), shell.to_str().unwrap().into())];
    w.start_engine();
    let mut asked = 0;
    wait_for("the shell is asked", || { asked = std::fs::read_to_string(&pid).ok().and_then(|p| p.trim().parse().ok()).unwrap_or(0); asked > 0 });
    assert_eq!(w.loaf(&["quit"])["kind"], "ok");
    assert!(w.wait_engine());
    wait_for("the shell is gone", || unsafe { libc::kill(asked, 0) } != 0);
    assert!(!w.log().contains("no answer within"), "it ended by itself before the engine did, so this proves nothing");
}

/// The engine ends while a chat waits for the shell. Started without its answer, the agent wouldn't be found.
#[cfg(unix)]
#[test]
fn a_chat_that_waits_for_the_shell_is_started_by_the_next_engine() {
    let quits_in_time = || {
        let mut w = World::asleep(Talk::Acp, json!({}));
        let (bin, shell, asked) = (w.dir.path().join("bin"), w.dir.path().join("shell"), w.dir.path().join("asked"));
        std::fs::create_dir(&bin).unwrap();
        system::script(&bin.join("made-up-agent"), &format!("exec '{}' \"$@\"", program("loaf-fake-agent").display()));
        let setup = AgentSetup { program: "made-up-agent".into(), ..w.setup() };
        w.store().write(|w| w.save_agent(&setup)).unwrap();
        w.env = vec![("PATH".into(), "/usr/bin:/bin".into()), ("SHELL".into(), shell.to_str().unwrap().into())];
        system::script(&shell, &format!("echo asked > '{}'\nsleep 600", asked.display()));
        w.start_engine();
        wait_for("the shell is asked", || asked.exists());
        let chat = w.start("hello");
        // First it looks for a keeper that is there already. Nothing shows when it has come to the shell; a quit before that would prove nothing.
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert_eq!(w.loaf(&["quit"])["kind"], "ok");
        assert!(w.wait_engine());
        // The PC was so busy that the shell's time was over first, and then the agent is rightly not found.
        if w.log().contains("no answer within") { return false; }
        system::script(&shell, &format!("PATH='{}':$PATH; export PATH\neval \"$2\"", bin.display()));
        w.start_engine();
        assert_eq!(text(&w.at_rest(&chat)), "You said: hello", "{}", w.log());
        w.loaf(&["close", &chat]);
        true
    };
    assert!((0..5).any(|_| quits_in_time()), "the engine never quit in time");
}
