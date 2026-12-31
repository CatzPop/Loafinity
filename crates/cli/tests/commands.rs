//! Every command against the stand-in.

mod stand_in;

use loaf_core::{command::*, event::*, ids::*, plugin::Env};
use serde_json::json;
use stand_in::*;
use std::path::PathBuf;

/// A whole path, as this system writes it.
macro_rules! at { ($name:literal) => { if cfg!(windows) { concat!(r"C:\made-up\", $name) } else { concat!("/made-up/", $name) } } }
const FOLDER: &str = at!("shop");

fn approval(id: &str) -> Ask {
    let options = [("yes", ChoiceKind::AllowOnce, "Yes"), ("rule", ChoiceKind::AllowAlways, "Always"), ("no", ChoiceKind::DenyOnce, "No")].map(|(id, what, label)| Choice { id: id.into(), what, label: label.into() }).to_vec();
    Ask { id: id.into(), tool: None, title: "Run a command".into(), details: "echo hello\necho second line".into(), what: AskWhat::Approval { options, deny_with_reason: true } }
}

#[tokio::test(flavor = "multi_thread")]
async fn start() {
    let e = Engine::start();
    let did = e.does(&["start", "fake", "hello there", "--folder", FOLDER, "--model", "small", "--effort", "low", "--permissions", "edits-ok", "--add-folder", at!("other"), "--path", at!("a b.txt")]).await;
    assert_eq!(did, Command::Start { agent: "fake".into(), folder: FOLDER.into(), text: Some("hello there".into()), attachments: vec![Attachment::Path { path: at!("a b.txt").into() }], model: Some("small".into()), effort: Some("low".into()), permissions: Permissions::EditsOk, folders: vec![at!("other").into()] });
    // Without anything: an empty chat in the folder it was started from, as a whole path.
    let Command::Start { folder, text: None, permissions: Permissions::AskFirst, .. } = e.does(&["start", "fake"]).await else { panic!() };
    assert_eq!(folder, std::env::current_dir().unwrap());
    // Something to look at but no words: still a first message, or it would get lost.
    assert!(matches!(e.does(&["start", "fake", "--folder", FOLDER, "--path", FOLDER]).await, Command::Start { text: Some(t), attachments, .. } if t.is_empty() && attachments.len() == 1));
    let r = e.json(&["start", "fake", "x", "--folder", FOLDER]).await;
    assert_eq!((r.len(), &r[0]["kind"]), (1, &json!("started")));
    let id: ChatId = r[0]["chat"].as_str().unwrap().parse().unwrap();
    assert!(e.state().picture.chats.iter().any(|c| c.id == id));
}

#[tokio::test(flavor = "multi_thread")]
async fn send() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let (whole, short) = (chat.to_string(), chat.to_string()[28..].to_string());
    let sent = |when| Command::Send { chat, text: "hi".into(), attachments: vec![], when };
    assert_eq!(e.does(&["send", &whole, "hi"]).await, sent(When::Soon));
    assert_eq!(e.does(&["send", &short, "hi", "--after-turn"]).await, sent(When::After));
    assert_eq!(e.does(&["send", &short, "hi", "--now"]).await, sent(When::Now));
    let r = e.json(&["send", &short, "hi"]).await;
    let message = r[0]["message"].as_str().unwrap();
    assert_eq!(e.does(&["take-back", &short, message]).await, Command::TakeBack { chat, message: message.parse().unwrap() });
    assert_eq!(e.does(&["settle", &short, message, "--send-again"]).await, Command::Settle { chat, message: message.parse().unwrap(), send_again: true });
    assert_eq!(e.does(&["settle", &short, message, "--leave"]).await, Command::Settle { chat, message: message.parse().unwrap(), send_again: false });

    // From the input, more than one line and not only English.
    let mut p = e.program(&["send", &short, "-"]);
    p.stdin(std::process::Stdio::piped());
    let r = tokio::task::spawn_blocking(move || {
        let mut child = p.spawn().unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), "één\n\"two\"\r\n".as_bytes()).unwrap();
        Ran::of(child.wait_with_output().unwrap())
    }).await.unwrap();
    assert_eq!(r.code, 0, "{}", r.err);
    assert!(matches!(e.state().done.last().unwrap(), Command::Send { text, .. } if text == "één\n\"two\""));

    let before = e.state().done.len();
    for wrong in [&["send", &short][..], &["send", &short, " "], &["send", "ffffffff", "hi"], &["send", &short, "hi", "--now", "--after-turn"]] { assert_eq!(e.loaf(wrong).await.code, 2, "{wrong:?}"); }
    assert_eq!(e.state().done.len(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn send_a_picture() {
    let e = Engine::start();
    let chat = e.chat(FOLDER).to_string();
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, bytes: &[u8]| { let p = dir.path().join(name); std::fs::write(&p, bytes).unwrap(); p.to_str().unwrap().to_string() };
    // Bigger than a pipe holds, and with the wrong name.
    let big = file("a.txt", &[&b"\x89PNG"[..], &vec![7; 3_000_000]].concat());
    e.does(&["send", &chat, "look", "--image", &big]).await;
    {
        let s = e.state();
        let [Command::AddImage { image }, Command::Send { text, attachments, .. }] = &s.done[..] else { panic!("{:?}", s.done.len()) };
        assert_eq!((image.mime.as_str(), image.base64.len(), &image.base64[..8]), ("image/png", 4_000_008, "iVBORwcH"));
        assert_eq!((text.as_str(), &attachments[..]), ("look", &[Attachment::Image { name: "picture-1.png".into(), mime: "image/png".into() }][..]));
    }
    // One of them is no picture: nothing is sent at all.
    let r = e.loaf(&["send", &chat, "look", "--image", &big, "--image", &file("b.png", b"no")]).await;
    assert!(r.code == 2 && r.err.contains("b.png"), "{r:?}");
    assert_eq!(e.state().done.len(), 2);
    // A picture without words is fine.
    e.does(&["send", &chat, "--image", &big]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn answer() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let id = chat.to_string();
    let choice = |ask: &str, id: &str, reason: Option<&str>| Command::Answer { chat, ask: ask.into(), answer: Answer::Choice { id: id.into(), reason: reason.map(Into::into) } };
    for ask in ["r:1", "r:2", "r:3", "r:4"] { e.state().add(chat, EventBody::Asked { ask: approval(ask) }); }
    assert_eq!(e.does(&["answer", &id, "r:1", "--allow"]).await, choice("r:1", "yes", None));
    assert_eq!(e.does(&["answer", &id, "r:2", "--always"]).await, choice("r:2", "rule", None));
    assert_eq!(e.does(&["answer", &id, "r:3", "--deny", "--reason", "too risky"]).await, choice("r:3", "no", Some("too risky")));
    assert_eq!(e.does(&["answer", &id, "r:4", "--choice", "yes"]).await, choice("r:4", "yes", None));
    // Too late: never lands on another one.
    e.state().add(chat, EventBody::Asked { ask: approval("r:5") });
    assert_eq!(e.loaf(&["answer", &id, "r:1", "--allow"]).await.code, 2);
    let r = e.json(&["answer", &id, "r:1", "--choice", "yes"]).await;
    assert_eq!(r, [json!({ "kind": "problem", "problem": { "kind": "already_answered" } })]);
    assert_eq!(e.state().line(chat).asks.len(), 1);

    let q = |id: &str, own_text| Question { id: id.into(), text: "Which?".into(), options: vec![QuestionOption { id: "o1".into(), label: "Red".into(), about: String::new() }], several: false, own_text };
    for ask in ["r:6", "r:7"] { e.state().add(chat, EventBody::Asked { ask: Ask { id: ask.into(), tool: None, title: "Q".into(), details: String::new(), what: AskWhat::Questions { questions: vec![q("a", false), q("b", true)] } } }); }
    let answers = vec![QuestionAnswer { question: "a".into(), options: vec!["o1".into()], text: None }, QuestionAnswer { question: "b".into(), options: vec![], text: Some("my own".into()) }];
    assert_eq!(e.does(&["answer", &id, "r:6", "--pick", "1=red", "--text", "2=my own"]).await, Command::Answer { chat, ask: "r:6".into(), answer: Answer::Questions { answers } });
    assert_eq!(e.does(&["answer", &id, "r:7", "--skip"]).await, Command::Answer { chat, ask: "r:7".into(), answer: Answer::Skipped });
    // An id with quotes in it, as the shell leaves it of the command that was shown.
    e.state().add(chat, EventBody::Asked { ask: approval("r:\"abc\"") });
    assert!(e.loaf(&["list"]).await.out.contains("\"r:abc\" --allow"));
    assert_eq!(e.does(&["answer", &id, "r:abc", "--allow"]).await, choice("r:\"abc\"", "yes", None));
    for wrong in [&["answer", &id, "r:5"][..], &["answer", &id, "r:5", "--allow", "--deny"], &["answer", &id, "r:5", "--allow", "--pick", "x"], &["answer", &id, "r:5", "--pick", "x"]] { assert_eq!(e.loaf(wrong).await.code, 2, "{wrong:?}"); }
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_resume_close_rename_delete() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let id = chat.to_string();
    assert_eq!(e.does(&["stop", &id]).await, Command::Stop { chat });
    assert_eq!(e.does(&["resume", &id]).await, Command::Resume { chat });
    assert_eq!(e.does(&["rename", &id, "New name"]).await, Command::Rename { chat, title: "New name".into() });
    assert_eq!(e.does(&["close", &id]).await, Command::Close { chat });
    assert_eq!(e.does(&["delete", &id]).await, Command::Delete { chat });
    let r = e.loaf(&["stop", &id]).await;
    assert_eq!((r.code, r.err.as_str()), (1, "loaf: there is no such chat\n"));
}

#[tokio::test(flavor = "multi_thread")]
async fn set() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let id = chat.to_string();
    e.does(&["set", &id, "--model", "small", "--effort", "low", "--permissions", "plan-only", "--add-folder", at!("a"), "--add-folder", at!("b")]).await;
    let folders = |f: &[&str]| Setting::Folders(f.iter().map(PathBuf::from).collect());
    let set = |setting| Command::Set { chat, setting };
    assert_eq!(e.state().done, [set(Setting::Model("small".into())), set(Setting::Effort("low".into())), set(Setting::Permissions(Permissions::PlanOnly)), set(folders(&[at!("a"), at!("b")]))]);
    // The engine wants the whole list; the user names only what changes.
    assert_eq!(e.does(&["set", &id, "--remove-folder", if cfg!(windows) { r"c:\MADE-UP\a\" } else { "/made-up//a/" }, "--add-folder", at!("c")]).await, set(folders(&[at!("b"), at!("c")])));
    assert_eq!(e.loaf(&["set", &id, "--remove-folder", at!("never")]).await.code, 2);
    assert_eq!(e.loaf(&["set", &id]).await.code, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn areas() {
    let e = Engine::start();
    let (chat, other) = (e.chat(FOLDER), e.chat(at!("garden")));
    let (project, garden) = { let mut s = e.state(); (s.line(chat).project, s.line(other).project) };
    let area = |name: &str, p: ProjectId| e.state().picture.areas.iter().find(|a| a.name == name && a.project == p).unwrap().id;
    assert_eq!(e.does(&["area", "add", "Till", "--project", FOLDER]).await, Command::AddArea { project, name: "Till".into(), parent: None });
    let till = area("Till", project);
    assert_eq!(e.does(&["area", "add", "Paying", "--project", "Shop", "--parent", "till"]).await, Command::AddArea { project, name: "Paying".into(), parent: Some(till) });
    // The same name in another project: the chat's own project counts.
    e.does(&["area", "add", "Till", "--project", "garden"]).await;
    assert_eq!(e.does(&["file", &chat.to_string(), "Till"]).await, Command::File { chat, area: Some(till) });
    assert_eq!(e.does(&["file", &other.to_string(), "Till"]).await, Command::File { chat: other, area: Some(area("Till", garden)) });
    let r = e.loaf(&["areas"]).await;
    assert!(r.out.contains("  Till  (") && r.out.contains("  Till > Paying  ("), "{}", r.out);
    let r = e.loaf(&["area", "rename", "Till", "Desk"]).await;
    assert!(r.code == 2 && r.err.contains("2 areas"), "{r:?}");
    assert_eq!(e.does(&["area", "rename", &till.to_string()[28..], "Desk"]).await, Command::RenameArea { area: till, name: "Desk".into() });
    assert_eq!(e.does(&["file", &chat.to_string(), "--none"]).await, Command::File { chat, area: None });
    assert_eq!(e.does(&["area", "remove", "desk"]).await, Command::RemoveArea { area: till });
    let j = e.json(&["areas"]).await;
    assert_eq!((j[0]["projects"].as_array().unwrap().len(), j[0]["areas"].as_array().unwrap().len()), (2, 2));
    assert_eq!(e.loaf(&["area", "add", "X"]).await.code, 2, "this folder is no project");
}

#[tokio::test(flavor = "multi_thread")]
async fn projects() {
    let e = Engine::start();
    let (chat, garden) = (e.chat(FOLDER), at!("garden"));
    let project = e.state().line(chat).project;
    assert_eq!(e.does(&["project", "add", garden]).await, Command::AddProject { folder: garden.into() });
    let added = e.state().picture.projects[1].id;
    assert_eq!(e.does(&["project", "rename", garden, "Green"]).await, Command::RenameProject { project: added, name: "Green".into() });
    assert_eq!(e.does(&["project", "order", "green", FOLDER]).await, Command::OrderProjects { projects: vec![added, project] });
    let (areas, short) = (e.loaf(&["areas"]).await.out, chat.to_string()[28..].to_string());
    assert!(areas.find("Green") < areas.find("shop"), "{areas}");
    assert_eq!(e.does(&["project", "remove", "shop"]).await, Command::RemoveProject { project });
    let hidden = e.loaf(&["list"]).await.out;
    assert!(!hidden.contains(&short) && hidden.contains("1 in projects that were taken out of the list"), "{hidden}");
    let all = e.loaf(&["list", "--all"]).await.out;
    assert!(all.contains(&short) && all.contains("(taken out of the list)") && e.loaf(&["areas"]).await.out.contains("(taken out of the list)"), "{all}");
    // What wants the user is never hidden.
    e.state().add(chat, EventBody::Asked { ask: approval("r:1") });
    assert!(e.loaf(&["list"]).await.out.contains("--allow"));
    for wrong in [&["project", "order"][..], &["project", "remove", "nowhere"]] { assert_eq!(e.loaf(wrong).await.code, 2, "{wrong:?}"); }
}

#[tokio::test(flavor = "multi_thread")]
async fn looked_pause_and_settings() {
    let e = Engine::start();
    let (chat, asks) = (e.chat(FOLDER), e.chat(FOLDER));
    let (id, short) = (chat.to_string(), |c: ChatId| c.to_string()[28..].to_string());
    e.state().line(chat).unseen = true;
    e.state().add(asks, EventBody::Asked { ask: approval("r:1") });
    assert!(e.loaf(&["list"]).await.out.contains("NOT LOOKED AT"));
    assert_eq!(e.does(&["looked", &id, "--up-to", "3"]).await, Command::Looked { chat, seq: Some(3) });
    assert_eq!(e.does(&["looked", &id]).await, Command::Looked { chat, seq: None });
    assert!(!e.loaf(&["list"]).await.out.contains("NOT LOOKED AT"));

    assert_eq!(e.loaf(&["pause"]).await.out, format!("done: {}\nleft as it is: {}\n", short(chat), short(asks)));
    assert!(e.loaf(&["list"]).await.out.contains("PAUSED"));
    // A message that is held until the user goes on is nothing to wait for.
    e.state().add(chat, EventBody::MessageAdded { message: MessageId::new(), text: "later".into(), attachments: vec![] });
    assert_eq!(e.loaf(&["watch", &id, "--until-rest"]).await.out, "you: later\n");
    assert_eq!(e.loaf(&["go-on"]).await.out, format!("done: {}\nleft as it is: none\n", short(chat)));

    let keep = |name: &str, value| Command::KeepSetting { screen: "window".into(), name: name.into(), value };
    assert_eq!(e.does(&["settings", "window", "width", "280.5"]).await, keep("width", Some(json!(280.5))));
    assert_eq!(e.does(&["settings", "window", "text", "large"]).await, keep("text", Some(json!("large"))));
    assert_eq!(e.loaf(&["settings", "window"]).await.out, "text = \"large\"\nwidth = 280.5\n");
    assert_eq!(e.does(&["settings", "window", "text", "--forget"]).await, keep("text", None));
    assert_eq!(e.json(&["settings", "window"]).await, [json!({ "kind": "screen_settings", "settings": { "width": 280.5 } })]);
    for wrong in [&["settings", "window", "text"][..], &["settings", "window", "--forget"], &["settings", "window", "text", "1", "--forget"]] { assert_eq!(e.loaf(wrong).await.code, 2, "{wrong:?}"); }
}

#[tokio::test(flavor = "multi_thread")]
async fn list_history_and_search() {
    let e = Engine::start();
    let (chat, closed) = (e.chat(FOLDER), e.chat(FOLDER));
    {
        let mut s = e.state();
        s.add(chat, EventBody::MessageAdded { message: MessageId::new(), text: "find the needle".into(), attachments: vec![] });
        s.add(chat, EventBody::Text { block: "b".into(), text: "no luck".into() });
        s.add(chat, EventBody::Asked { ask: approval("r:1") });
        s.add(closed, EventBody::Closed);
    }
    let short = &chat.to_string()[28..];
    let r = e.loaf(&["list"]).await;
    // The question is there whole, with the command that answers it.
    for part in [short, "YOUR TURN", "Run a command", "echo hello", "echo second line", &format!("loaf answer {short} \"r:1\" --allow"), "1 closed", FOLDER] { assert!(r.out.contains(part), "{part}: {}", r.out); }
    assert!(!r.out.contains(&closed.to_string()[28..]));
    assert!(e.loaf(&["list", "--all"]).await.out.contains(&closed.to_string()[28..]));
    assert_eq!(e.json(&["list"]).await[0]["chats"].as_array().unwrap().len(), 2);

    let r = e.loaf(&["history", short, "--limit", "2"]).await;
    assert!(r.out.starts_with("(older ones: --before 2)\nagent: no luck\n"), "{}", r.out);
    assert_eq!(e.loaf(&["history", short, "--before", "2"]).await.out, "you: find the needle\n");

    let r = e.loaf(&["search", "needle"]).await;
    assert!(r.out.contains(short) && r.out.contains("find the needle"), "{}", r.out);
    assert_eq!(e.loaf(&["search", "needle", "--chat", &closed.to_string()]).await.out, "nothing found\n");
    assert_eq!(e.json(&["search", "needle", "--limit", "3"]).await[0]["hits"][0]["seq"], 1);
    assert!(matches!(e.state().done.last().unwrap(), Command::Search { limit: 3, .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn models_and_what_they_cost() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let mut dear = e.state().picture.agents[0].clone();
    dear.id = "dear".into();
    (dear.abilities.models[0].id, dear.abilities.models[0].costs_extra) = ("big".into(), true);
    dear.abilities.in_plan = vec!["own".into()];
    let mut key = e.state().picture.agents[0].clone();
    (key.id, key.abilities.by_key) = ("key".into(), Some(true));
    let silent = AgentLine { id: "silent".into(), abilities: Default::default(), ..dear.clone() };
    e.state().picture.agents.extend([dear, silent, key]);
    let r = e.loaf(&["models"]).await;
    for part in ["fake  Fake\n  small  Small  effort: low\n", "big  Small  effort: low  COSTS EXTRA\n", "loaf models silent --ask"] { assert!(r.out.contains(part), "{part}: {}", r.out); }
    assert_eq!(e.loaf(&["models", "fake", "--ask"]).await.out, "fake  Fake\n  small  Small  effort: low\n");
    assert!(e.state().done.contains(&Command::AskAgent { agent: "fake".into() }));
    let r = e.json(&["models", "dear"]).await;
    assert_eq!((r[0]["agents"].as_array().unwrap().len(), &r[0]["agents"][0]["id"]), (1, &json!("dear")));
    assert_eq!(e.loaf(&["models", "nobody"]).await.code, 1);
    assert_eq!(e.loaf(&["models", "--ask"]).await.code, 2);
    // Said before it is used.
    for (agent, model, warns) in [("dear", "big", true), ("dear", "own-new", false), ("dear", "new", true), ("fake", "small", false), ("fake", "big", false)] {
        let r = e.loaf(&["start", agent, "--folder", FOLDER, "--model", model]).await;
        assert_eq!((r.code, r.err.contains("costs extra money")), (0, warns), "{agent} {model}: {}", r.err);
    }
    // Also without a model, when the agent is paid with a key.
    for (agent, warns) in [("key", true), ("dear", false)] { assert_eq!(e.loaf(&["start", agent, "--folder", FOLDER]).await.err.contains("API key"), warns, "{agent}"); }
    e.state().line(chat).agent = "dear".into();
    assert!(e.loaf(&["set", &chat.to_string(), "--model", "big"]).await.err.contains("costs extra money"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_public_list_only_shows_how_to_add_one() {
    let e = Engine::start();
    let agent = |id: &str, name: &str, args: &[&str], env: &[(&str, &str)]| {
        let setup = AgentSetup { id: id.into(), name: name.into(), talk: Talk::Acp, program: "npx".into(), args: args.iter().map(|a| a.to_string()).collect(), env: Env(env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()) };
        PublicAgent { id: id.into(), name: name.into(), about: "Writes code".into(), version: "1.2".into(), page: Some("https://example.com/x".into()), setup: Some(setup), gets: Gets::AtStart { with: "npx".into() } }
    };
    let tool = agent("made-up", "Made Up", &["-y", "@made-up/tool@1.2", "--acp", "-model=a.b"], &[("MADE_UP", "1")]);
    let mut by_hand = agent("made-up-too", "Made Up Too", &[], &[]);
    by_hand.gets = Gets::ByHand;
    let nowhere = PublicAgent { setup: None, ..agent("nowhere", "Nowhere", &[], &[]) };
    let bad = [("bad-1", "Bad", "$(calc)"), ("bad-2", "Bad", "a\"; calc; \""), ("bad-3", "Bad", "`calc`"), ("bad-4", "Bad", "%PATH%"), ("bad-5", "--change", "x"), ("bad-6", "Bad", "a\nb"), ("bad-7", "Bad", "a\\")].map(|(id, name, arg)| agent(id, name, &[arg], &[]));
    e.state().public = [vec![tool.clone(), by_hand, nowhere], bad.to_vec()].concat();
    let r = e.loaf(&["agent", "public"]).await;
    assert!(r.out.contains("made-up  Made Up: Writes code\nmade-up-too  Made Up Too: Writes code\n"), "{}", r.out);
    // A whole name goes before those that only have it in them.
    let r = e.loaf(&["agent", "public", "Made-Up"]).await;
    let line = r#"loaf agent add --env MADE_UP=1 "Made Up" npx -y "@made-up/tool@1.2" --acp "-model=a.b""#;
    for part in ["version 1.2", "https://example.com/x", "npx downloads it", line] { assert!(r.out.contains(part), "{part}: {}", r.out); }
    // And that line does add it. (Without the quotes PowerShell 5.1 makes two words of the last one, `-model=a` and `.b`.)
    let Command::AddAgent { agent: added, change: false, .. } = e.does(&["agent", "add", "--env", "MADE_UP=1", "Made Up", "npx", "-y", "@made-up/tool@1.2", "--acp", "-model=a.b"]).await else { panic!() };
    assert_eq!(Some(added), tool.setup);
    assert!(e.loaf(&["agent", "public", "too"]).await.out.contains("install it first"));
    assert!(e.loaf(&["agent", "public", "nowhere"]).await.out.contains("none for this system"));
    assert_eq!(e.loaf(&["agent", "public", "zzz"]).await.out, "nothing found\n");
    assert_eq!(e.json(&["agent", "public", "made"]).await[0]["agents"].as_array().unwrap().len(), 2);
    // Written by strangers: what a shell could run is never in a line to copy.
    for b in bad { let out = e.loaf(&["agent", "public", &b.id]).await.out; assert!(!out.contains("loaf agent add") && out.contains("look at it well"), "{out}"); }
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_agents_trust_quit() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    assert_eq!(e.loaf(&["usage"]).await.out, "tokens: 40.4k in, 116 out\nfake: 40.4k in, 116 out\n  limit: five hour 42% used\n");
    assert_eq!(e.does(&["usage", &chat.to_string()]).await, Command::Usage { chat: Some(chat) });
    assert_eq!(e.loaf(&["agents"]).await.out, "fake  Fake\n  small  Small  effort: low\n");
    let add = |change, id: &str, name: &str, talk, program: &str, args: &[&str], env: &[(&str, &str)]| Command::AddAgent { change, keep: vec![], agent: AgentSetup { id: id.into(), name: name.into(), talk, program: program.into(), args: args.iter().map(|a| a.to_string()).collect(), env: Env(env.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()) } };
    assert_eq!(e.does(&["agent", "add", "Open Code", "opencode", "acp", "--port", "1"]).await, add(false, "open-code", "Open Code", Talk::Acp, "opencode", &["acp", "--port", "1"], &[]));
    assert_eq!(e.does(&["agent", "add", "--talk", "claude", "--env", "KEY=a=b", "--change", "Fake", at!("fake.exe")]).await, add(true, "fake", "Fake", Talk::Claude, at!("fake.exe"), &[], &[("KEY", "a=b")]));
    let did = e.does(&["agent", "add", "--change", "--keep", "KEY", "--keep", "OTHER", "Fake", "fake"]).await;
    assert!(matches!(&did, Command::AddAgent { change: true, keep, agent } if *keep == ["KEY", "OTHER"] && agent.env.0.is_empty()), "{did:?}");
    for wrong in [&["agent", "add", "--keep", "KEY", "New", "x"][..], &["agent", "add", "Fake", "x"], &["agent", "add", "New"], &["agent", "add", "!", "x"], &["agent", "add", "--env", "KEY", "New", "x"]] { assert_eq!(e.loaf(wrong).await.code, 2, "{wrong:?}"); }
    assert_eq!(e.does(&["agent", "remove", "fake"]).await, Command::RemoveAgent { agent: "fake".into() });
    assert_eq!(e.does(&["trust", FOLDER]).await, Command::TrustFolder { folder: FOLDER.into() });
    e.state().refuse = Some(Problem::NotTrusted { folder: FOLDER.into() });
    let r = e.loaf(&["start", "fake", "--folder", FOLDER]).await;
    assert!(r.code == 1 && r.err.contains(&format!("loaf trust \"{FOLDER}\"")), "{r:?}");
    assert_eq!(e.does(&["quit"]).await, Command::Quit { stop_chats: false });
    assert_eq!(e.does(&["quit", "--stop-chats"]).await, Command::Quit { stop_chats: true });
    // Gone before it could answer.
    e.state().hang_up_before_answer = true;
    assert_eq!(e.loaf(&["quit"]).await.code, 0);
    e.state().hang_up_before_answer = true;
    assert_eq!(e.loaf(&["quit", "--stop-chats"]).await.code, 3);
}
