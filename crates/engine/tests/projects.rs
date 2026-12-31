//! The list of projects, what the user has looked at, and the settings of a screen, also when the engine is ended right behind it.

mod world;

use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use serde_json::{Value, json};
use world::*;

fn script() -> Value {
    json!({ "turns": [
        { "when": "hang", "do": [{ "text": "here I stay" }, { "hang": "quiet" }] },
        { "when": "run", "do": [{ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } }] },
    ] })
}
/// The same command three times: at once again, and again after the engine was killed. It is answered the same, and `between` stays as it is.
async fn once(w: &mut World, command: Command, between: &[Command]) -> Result<Reply, Problem> {
    let (id, mut s) = (CommandId::new(), Screen::new(w, vec![]).await);
    let first = s.ask_as(id, command.clone()).await;
    assert_eq!(s.ask_as(id, command.clone()).await, first, "{command:?}");
    w.kill_engine();
    w.start_engine();
    let mut s = Screen::new(w, vec![]).await;
    for c in between { s.ask(c.clone()).await.unwrap(); }
    assert_eq!(s.ask_as(id, command.clone()).await, first, "{command:?}");
    first
}
fn ok(r: Result<Reply, Problem>) { assert_eq!(r, Ok(Reply::Ok)); }
fn refused(r: Result<Reply, Problem>, why: &str) { assert!(matches!(&r, Err(Problem::Failed { text }) if text.contains(why)), "{r:?}"); }
/// What a screen is told that connects now.
async fn projects(w: &World) -> Vec<Project> {
    let mut s = Screen::new(w, vec![]).await;
    s.ask(Command::List).await.unwrap();
    s.told.into_iter().find_map(|m| match m { FromEngine::Hello { picture, .. } => Some(picture.projects), _ => None }).unwrap()
}
async fn shop(w: &World) -> Project { projects(w).await.into_iter().find(|p| p.name == "shop").unwrap() }
/// The news of this project that a screen got since the last look, as (name, removed). Its own question comes behind them.
async fn news(s: &mut Screen, of: ProjectId) -> Vec<(String, bool)> {
    s.ask(Command::List).await.unwrap();
    std::mem::take(&mut s.told).into_iter().filter_map(|m| match m { FromEngine::Project { project: p } if p.id == of => Some((p.name, p.removed)), _ => None }).collect()
}
fn works(w: &World, chat: &str) { wait_for("the turn begins", || w.line(chat).state == ChatState::Working && count(&w.history(chat), |e| matches!(e, EventBody::Text { .. })) > 0); }
fn id(chat: &str) -> ChatId { chat.parse().unwrap() }

#[tokio::test(flavor = "multi_thread")]
async fn a_project_is_added_renamed_ordered_and_taken_out_once() {
    let mut w = World::new(Talk::Claude, script());
    let folder = |w: &World, name: &str| { let f = w.dir.path().join(name); std::fs::create_dir_all(&f).unwrap(); f };
    let garden = folder(&w, "garden");
    assert_eq!(Screen::new(&w, vec![]).await.ask(Command::AddProject { folder: w.dir.path().join("nowhere") }).await, Err(Problem::NotThere { what: "folder".into() }));

    let Ok(Reply::ProjectAdded { project }) = once(&mut w, Command::AddProject { folder: garden.clone() }, &[]).await else { panic!() };
    let of_shop = shop(&w).await.id;
    let all = projects(&w).await;
    assert_eq!(all.iter().map(|p| (p.name.as_str(), p.trusted, p.removed)).collect::<Vec<_>>(), [("shop", true, false), ("garden", false, false)], "a new one is the last, and isn't trusted with that");
    // The same folder is the same project.
    assert_eq!(Screen::new(&w, vec![]).await.ask(Command::AddProject { folder: garden.clone() }).await, Ok(Reply::ProjectAdded { project }));

    let rename = |name: &str| Command::RenameProject { project, name: name.into() };
    ok(once(&mut w, rename("  Green \n house "), &[]).await);
    assert_eq!(projects(&w).await[1].name, "Green house");
    ok(once(&mut w, rename("Old"), &[rename("New")]).await);
    assert_eq!(projects(&w).await[1].name, "New", "the first command isn't done again");
    refused(once(&mut w, rename("  "), &[]).await, "empty");

    let order = |all: &[ProjectId]| Command::OrderProjects { projects: all.to_vec() };
    ok(once(&mut w, order(&[project]), &[]).await);
    assert_eq!(projects(&w).await.iter().map(|p| p.id).collect::<Vec<_>>(), [project, of_shop]);
    ok(once(&mut w, order(&[project, of_shop]), &[order(&[of_shop])]).await);
    assert_eq!(projects(&w).await.iter().map(|p| p.id).collect::<Vec<_>>(), [of_shop, project], "the first command isn't done again");

    let nobody = ProjectId::new();
    for c in [Command::RenameProject { project: nobody, name: "x".into() }, Command::RemoveProject { project: nobody }, order(&[of_shop, nobody])] {
        assert_eq!(once(&mut w, c, &[]).await, Err(Problem::NotThere { what: "project".into() }));
    }
    assert_eq!(projects(&w).await.iter().map(|p| p.id).collect::<Vec<_>>(), [of_shop, project], "nothing of a refused order is done");

    // Only marked, and its folder brings it back as it was.
    let mut other = Screen::new(&w, vec![]).await;
    // It is only connected when it is answered.
    news(&mut other, project).await;
    ok(Screen::new(&w, vec![]).await.ask(Command::RemoveProject { project }).await);
    assert_eq!(news(&mut other, project).await, [("New".into(), true)]);
    ok(Screen::new(&w, vec![]).await.ask(rename("Hidden")).await);
    Screen::new(&w, vec![]).await.ask(Command::AddProject { folder: garden.clone() }).await.unwrap();
    assert_eq!(news(&mut other, project).await, [("Hidden".into(), true), ("Hidden".into(), false)]);
    ok(once(&mut w, Command::RemoveProject { project }, &[Command::AddProject { folder: garden }]).await);
    assert!(projects(&w).await.iter().all(|p| !p.removed), "the first command isn't done again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_in_which_something_goes_on_stays_in_the_list() {
    let mut w = World::new(Talk::Claude, script());
    let project = shop(&w).await.id;
    let mut s = Screen::new(&w, vec![]).await;
    let remove = Command::RemoveProject { project };
    // Its agent has to start first, so its message still waits.
    let Ok(Reply::Started { chat, .. }) = s.ask(Command::Start { agent: "fake".into(), folder: w.dir.path().join("shop"), text: Some("hello".into()), attachments: vec![], model: None, effort: None, permissions: Permissions::default(), folders: vec![] }).await else { panic!() };
    refused(s.ask(remove.clone()).await, "hello");
    w.at_rest(&chat.to_string());

    let hangs = w.start("hang on");
    works(&w, &hangs);
    refused(once(&mut w, remove.clone(), &[]).await, "hang on");
    let mut s = Screen::new(&w, vec![]).await;
    s.ask(Command::PauseAll).await.unwrap();
    wait_for("the turn is stopped", || w.line(&hangs).state == ChatState::Stopped);
    refused(s.ask(remove.clone()).await, "hang on");
    w.loaf(&["close", &hangs]);
    let asks = w.start("run it");
    w.at_rest(&asks);
    refused(s.ask(remove.clone()).await, "run it");
    assert!(!shop(&w).await.removed);
    w.loaf(&["close", &asks]);
    ok(s.ask(remove).await);
    assert!(shop(&w).await.removed);
    w.loaf(&["close", &chat.to_string()]);
    assert!(shop(&w).await.removed, "closing a chat in it doesn't bring it back");
}

/// A removed project keeps its chats, and every screen hears that it is back.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_is_back_when_a_chat_in_it_goes_on() {
    let mut w = World::new(Talk::Claude, script());
    let (chat, project) = (w.start("hello"), shop(&w).await.id);
    w.at_rest(&chat);
    w.loaf(&["close", &chat]);
    let back = [("shop".to_string(), false)];
    for go_on in [Command::Send { chat: id(&chat), text: "again".into(), attachments: vec![], when: When::Soon }, Command::Resume { chat: id(&chat) }] {
        ok(once(&mut w, Command::RemoveProject { project }, &[]).await);
        assert!(shop(&w).await.removed && w.line(&chat).state == ChatState::Closed);
        // To look at it is not to go on with it.
        ok(Screen::new(&w, vec![]).await.ask(Command::Looked { chat: id(&chat), seq: None }).await);
        ok(Screen::new(&w, vec![]).await.ask(Command::Rename { chat: id(&chat), title: "Greeting".into() }).await);
        assert!(shop(&w).await.removed);
        let (mut one, mut other) = (Screen::new(&w, vec![]).await, Screen::new(&w, vec![]).await);
        for s in [&mut one, &mut other] { news(s, project).await; }
        one.ask(go_on.clone()).await.unwrap();
        assert_eq!((news(&mut one, project).await, news(&mut other, project).await), (back.to_vec(), back.to_vec()), "{go_on:?}");
        w.kill_engine();
        w.start_engine();
        assert!(!shop(&w).await.removed);
        w.at_rest(&chat);
        w.loaf(&["close", &chat]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_ended_is_new_until_the_user_has_looked() {
    let mut w = World::new(Talk::Claude, script());
    let chat = w.start("hello");
    w.at_rest(&chat);
    let (mut other, looked) = (Screen::new(&w, vec![]).await, |seq| Command::Looked { chat: id(&chat), seq });
    assert!(w.line(&chat).unseen);
    // Seen up to where the answer hadn't ended yet.
    ok(once(&mut w, looked(Some(1)), &[]).await);
    assert!(w.line(&chat).unseen);
    drop(other);
    other = Screen::new(&w, vec![]).await;
    other.ask(Command::List).await.unwrap();
    ok(Screen::new(&w, vec![]).await.ask(looked(None)).await);
    other.ask(Command::List).await.unwrap();
    assert!(other.told.iter().any(|m| matches!(m, FromEngine::Chat { chat: c } if c.id == id(&chat) && !c.unseen)), "every screen hears of it");
    w.kill_engine();
    w.start_engine();
    assert!(!w.line(&chat).unseen);
    // The next answer is new again, also when the same command comes once more.
    let (command, mut s) = (CommandId::new(), Screen::new(&w, vec![]).await);
    ok(s.ask_as(command, looked(None)).await);
    w.loaf(&["send", &chat, "again"]);
    wait_for("it is answered", || text(&w.history(&chat)).ends_with("You said: again") && w.line(&chat).state == ChatState::Done);
    ok(s.ask_as(command, looked(None)).await);
    assert!(w.line(&chat).unseen);
    // More than there is counts as all there is, not as what comes later.
    ok(s.ask(looked(Some(u64::MAX))).await);
    assert!(!w.line(&chat).unseen);
    w.loaf(&["send", &chat, "and again"]);
    wait_for("it is answered", || w.line(&chat).unseen);
    assert_eq!(s.ask(Command::Looked { chat: ChatId::new(), seq: None }).await, Err(Problem::NotThere { what: "chat".into() }));
    w.loaf(&["close", &chat]);
    assert!(!w.line(&chat).unseen, "the user is done with it");
}

#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_did_and_an_idle_agent_that_is_gone_are_nothing_new() {
    let w = World::new(Talk::Claude, script());
    let run = |chat: &str| w.history(chat).into_iter().rev().find_map(|e| match e.body { EventBody::RunStarted { run, .. } => Some(run.to_string()), _ => None }).unwrap();
    let (stopped, closed, idle, dies) = (w.start("hang on"), w.start("hang on"), w.start("hello"), w.start("hang on"));
    for c in [&stopped, &closed, &dies] { works(&w, c); }
    w.loaf(&["stop", &stopped]);
    wait_for("the turn is stopped", || w.line(&stopped).state == ChatState::Stopped);
    assert!(!w.line(&stopped).unseen);
    w.loaf(&["close", &closed]);
    assert_eq!((w.line(&closed).state, w.line(&closed).unseen), (ChatState::Closed, false));

    // As all of them are after the PC was started again.
    w.at_rest(&idle);
    w.loaf(&["looked", &idle]);
    kill_keeper(&run(&idle));
    wait_for("its agent is gone", || !w.line(&idle).running);
    assert_eq!((w.line(&idle).state, w.line(&idle).unseen), (ChatState::Done, false));
    kill_keeper(&run(&dies));
    wait_for("its agent is gone", || !w.line(&dies).running);
    assert_eq!((w.line(&dies).state, w.line(&dies).unseen), (ChatState::Stopped, true));
    w.loaf(&["close", &stopped]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_screen_keeps_its_settings() {
    let mut w = World::new(Talk::Claude, script());
    let keep = |screen: &str, name: &str, value| Command::KeepSetting { screen: screen.into(), name: name.into(), value };
    async fn kept(w: &World, screen: &str) -> Value { match Screen::new(w, vec![]).await.ask(Command::ScreenSettings { screen: screen.into() }).await { Ok(Reply::ScreenSettings { settings }) => json!(settings), r => panic!("{r:?}") } }
    assert_eq!(kept(&w, "window").await, json!({}));
    ok(once(&mut w, keep("window", "width", Some(json!(280.5))), &[]).await);
    ok(once(&mut w, keep("window", "open", Some(json!({ "a": [1, "two"] }))), &[]).await);
    ok(once(&mut w, keep("phone", "width", Some(json!(1))), &[keep("phone", "width", Some(json!(2)))]).await);
    assert_eq!((kept(&w, "window").await, kept(&w, "phone").await), (json!({ "width": 280.5, "open": { "a": [1, "two"] } }), json!({ "width": 2 })), "each kind of screen has its own, and the first command isn't done again");
    for gone in [None, Some(Value::Null)] {
        ok(once(&mut w, keep("phone", "width", gone), &[]).await);
        assert_eq!(kept(&w, "phone").await, json!({}));
        ok(Screen::new(&w, vec![]).await.ask(keep("phone", "width", Some(json!(3)))).await);
    }
    let long = "x".repeat(101);
    for (screen, name) in [("window", long.as_str()), ("window", ""), (long.as_str(), "width"), ("", "width")] { refused(once(&mut w, keep(screen, name, Some(json!(1))), &[]).await, "short name"); }
    refused(Screen::new(&w, vec![]).await.ask(Command::ScreenSettings { screen: long }).await, "short name");
    refused(once(&mut w, keep("window", "much", Some(json!("x".repeat(256 << 10)))), &[]).await, "too much");
    assert_eq!(kept(&w, "window").await, json!({ "width": 280.5, "open": { "a": [1, "two"] } }), "nothing of what was refused is kept");
}
