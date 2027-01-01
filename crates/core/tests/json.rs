//! Everything that is saved or sent must survive being written as JSON and read back.

use loaf_core::{command::*, event::*, ids::*, keeper::*, plugin::*, status::*};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;
use std::{collections::BTreeMap, fmt::Debug, path::PathBuf};

#[track_caller]
fn same<T: Serialize + DeserializeOwned + PartialEq + Debug>(v: T) {
    let text = serde_json::to_string(&v).unwrap_or_else(|e| panic!("{v:?} can't be written: {e}"));
    assert!(!text.contains('\n'));
    let back: T = serde_json::from_str(&text).unwrap_or_else(|e| panic!("{text} can't be read: {e}"));
    assert_eq!(back, v);
}

fn tokens() -> Tokens { Tokens { model: Some("m".into()), input: Some(40415), output: Some(116), cache_read: Some(22656), cache_write: None, thinking: Some(79), context: Some(20282), context_size: Some(256_000) } }
fn asks() -> Vec<Ask> {
    let q = Question { id: "q".into(), text: "Which?".into(), options: vec![QuestionOption { id: "a".into(), label: "A".into(), about: "first".into() }], several: true, own_text: true };
    vec![
        Ask { id: "1".into(), tool: Some("t".into()), title: "Run a command".into(), details: "echo \"hé\"\nline 2".into(), what: AskWhat::Approval { options: vec![Choice { id: "once".into(), what: ChoiceKind::AllowOnce, label: "Yes".into() }], deny_with_reason: true } },
        Ask { id: "2".into(), tool: None, title: "A question".into(), details: String::new(), what: AskWhat::Questions { questions: vec![q] } },
    ]
}
fn answers() -> Vec<Answer> {
    vec![Answer::Choice { id: "once".into(), reason: Some("no".into()) }, Answer::Questions { answers: vec![QuestionAnswer { question: "q".into(), options: vec!["a".into()], text: Some("t".into()) }] }, Answer::Skipped]
}
fn settings() -> Vec<Setting> { vec![Setting::Folders(vec![r"C:\q".into()]), Setting::Model("m".into()), Setting::Effort("low".into()), Setting::Permissions(Permissions::PlanOnly)] }
fn attachments() -> Vec<Attachment> { vec![Attachment::Image { name: "a.png".into(), mime: "image/png".into() }, Attachment::Path { path: r"C:\p\a b.rs".into() }] }
fn limits() -> Vec<Limit> { vec![Limit { window: "week".into(), used_percent: 1.6684723726977249, resets_at: Some(1_798_771_317_208) }] }

fn bodies() -> Vec<EventBody> {
    use EventBody as E;
    let (run, message) = (RunId::new(), MessageId::new());
    let mut all = vec![
        E::RunStarted { run, resumed: true }, E::SessionKnown { session: "s".into(), agent_version: Some("2.0.25".into()) }, E::TurnStarted,
        E::MessageAdded { message, text: "hi".into(), attachments: attachments() }, E::Text { block: "b".into(), text: "t".into() }, E::Thinking { block: "b".into(), text: "t".into() },
        E::ToolStarted { tool: "t".into(), name: "Bash".into(), what: ToolKind::Command, title: "echo".into(), input: json!({ "command": "echo" }) },
        E::ToolEnded { tool: "t".into(), ok: true, output: "hello".into(), files: vec![FileChange { path: "a.rs".into(), diff: Some("+1".into()) }] },
        E::AskGone { ask: "1".into() }, E::TokensUsed { tokens: tokens() }, E::LimitsSeen { limits: limits() }, E::TitleChanged { title: "T".into(), by: TitleBy::User },
        E::Closed, E::Reopened, E::Notice { level: NoticeLevel::Warning, text: "n".into() }, E::Unknown { line: "{\"type\":\"new\"}".into() },
    ];
    all.extend([RunEnd::Asked, RunEnd::Died { code: Some(-1) }, RunEnd::Lost, RunEnd::CouldNotStart { reason: "r".into() }].map(|end| E::RunEnded { run, end }));
    all.extend([TurnEnd::Finished, TurnEnd::Stopped, TurnEnd::Failed { reason: "r".into(), why: FailWhy::Limit }, TurnEnd::CutOff].map(|end| E::TurnEnded { end, need: None }));
    all.extend([Need::Reply("r".into()), Need::Decision("d".into()), Need::Waiting("w".into()), Need::Nothing].map(|n| E::TurnEnded { end: TurnEnd::Finished, need: Some(n) }));
    use MessageState::*;
    all.extend([Waiting, Sent, TakenUp, Answered, Unclear, TakenBack].map(|state| E::MessageMoved { message, state }));
    all.extend(asks().into_iter().map(|ask| E::Asked { ask }));
    all.extend(answers().into_iter().map(|answer| E::AskAnswered { ask: "1".into(), answer }));
    all.extend(settings().into_iter().map(|setting| E::SettingChanged { setting }));
    all
}

#[test]
fn events() {
    for (i, body) in bodies().into_iter().enumerate() {
        same(Event { pos: i as u64 + 1, chat: ChatId::new(), seq: 1, at: 1_798_342_463_000, origin: (i % 2 == 0).then(|| Origin { run: RunId::new(), pos: 3, part: 1 }), body });
    }
    for l in [Live::Text { block: "b".into(), piece: "p".into() }, Live::Thinking { block: "b".into(), piece: "p".into() }, Live::Tool { tool: "t".into(), piece: "p".into() }] { same(l); }
    same(Status::of(&bodies()));
}

fn launch() -> Launch { Launch { program: "claude.exe".into(), args: vec!["-p".into()], env: Env(BTreeMap::from([("A_KEY".into(), "very secret".into())])), cwd: r"C:\p".into() } }

#[test]
fn keeper_language() {
    same(KeeperSpec { run: RunId::new(), chat: ChatId::new(), launch: launch(), log: "a.log".into(), pipe: "p".into() });
    let said = [Said::Started { pid: 1 }, Said::In { line: "{}".into(), cut: false }, Said::In { line: "{".into(), cut: true }, Said::Out { id: "o".into(), line: "{}".into() }, Said::Err { line: "e".into() }, Said::Ended { code: Some(0), asked: true }, Said::CouldNotStart { reason: "r".into() }];
    for what in said { same(Record { pos: 1, at: 2, what: what.clone() }); same(FromKeeper::Record { record: Record { pos: 1, at: 2, what } }); }
    for m in [ToKeeper::Hello { protocol: PROTOCOL_KEEPER }, ToKeeper::ReadFrom { pos: 7 }, ToKeeper::Deliver { id: "i".into(), line: "l".into() }, ToKeeper::End { wait_ms: 5 }] { same(m); }
    for m in [FromKeeper::Hello { protocol: 1, run: RunId::new(), chat: ChatId::new(), last: 9, running: true }, FromKeeper::Delivered { id: "i".into(), again: true }, FromKeeper::NotDelivered { id: "i".into(), reason: "r".into() }, FromKeeper::Replaced] { same(m); }
    // A newer engine may say something this keeper doesn't know, and add a field to what it does.
    assert_eq!(serde_json::from_value::<ToKeeper>(json!({ "kind": "sing", "song": 1 })).unwrap(), ToKeeper::Other);
    assert_eq!(serde_json::from_value::<ToKeeper>(json!({ "kind": "read_from", "pos": 1, "new": 2 })).unwrap(), ToKeeper::ReadFrom { pos: 1 });
}
const PROTOCOL_KEEPER: u32 = loaf_core::keeper::PROTOCOL;

/// Keepers of older versions go on running, so what version 1 looks like on the wire may never change.
#[test]
fn keeper_language_1_stays_as_it_is() {
    let wire = |v: &dyn Fn() -> serde_json::Value| v();
    assert_eq!(wire(&|| serde_json::to_value(ToKeeper::Deliver { id: "m-1".into(), line: "x".into() }).unwrap()), json!({ "kind": "deliver", "id": "m-1", "line": "x" }));
    assert_eq!(wire(&|| serde_json::to_value(ToKeeper::End { wait_ms: 5 }).unwrap()), json!({ "kind": "end", "wait_ms": 5 }));
    assert_eq!(wire(&|| serde_json::to_value(Record { pos: 1, at: 2, what: Said::Out { id: "m-1".into(), line: "x".into() } }).unwrap()), json!({ "pos": 1, "at": 2, "what": { "kind": "out", "id": "m-1", "line": "x" } }));
    assert_eq!(wire(&|| serde_json::to_value(Said::In { line: "x".into(), cut: false }).unwrap()), json!({ "kind": "in", "line": "x" }));
    assert_eq!(wire(&|| serde_json::to_value(FromKeeper::Delivered { id: "m-1".into(), again: false }).unwrap()), json!({ "kind": "delivered", "id": "m-1", "again": false }));
}

fn abilities() -> Abilities {
    Abilities { version: Some("1".into()), models: vec![Model { id: "m".into(), real: Some("m-1".into()), name: "M".into(), about: "a".into(), efforts: vec!["low".into()], costs_extra: true }], permissions: vec![Permissions::AskFirst, Permissions::EditsOk, Permissions::Auto], resume: true, joins_turn: true, send_now: true, images: true, ask_limits: true, folders_live: true, tells_background: true, by_key: Some(true), in_plan: vec!["m".into()] }
}

/// Keys go in no log.
#[test]
fn printing_shows_no_keys() {
    let setup = AgentSetup { id: "x".into(), name: "X".into(), talk: Talk::Acp, program: "x".into(), args: vec![], env: launch().env };
    for text in [format!("{:?}", launch()), format!("{:#?}", Command::AddAgent { agent: setup, change: false, keep: vec![] })] {
        assert!(text.contains("A_KEY") && !text.contains("secret"), "{text}");
    }
}

/// From a screen that is older than the engine.
#[test]
fn an_agent_added_without_the_newer_fields_is_understood() {
    let agent = json!({ "id": "x", "name": "X", "talk": "acp", "program": "x" });
    let Command::AddAgent { change: false, keep, .. } = serde_json::from_value(json!({ "do": "add_agent", "agent": agent })).unwrap() else { panic!() };
    assert!(keep.is_empty());
}

#[test]
fn plugin_types() {
    same(RunSpec { run: RunId::new(), agent: launch(), resume: Some("s".into()), new_session: "n".into(), folders: vec!["f".into()], model: Some("m".into()), effort: None, permissions: Permissions::Auto, note: Some("n".into()), home: "h".into() });
    same(abilities());
    same(SendLine { id: "i".into(), line: "l".into() });
    let command = CommandId::new();
    same(ToAgent::Message { message: MessageId::new(), text: "t".into(), images: vec![ImageData { mime: "image/png".into(), base64: "AA==".into() }], paths: vec!["p".into()], now: true });
    for answer in answers() { same(ToAgent::Answer { ask: "1".into(), answer }); }
    for setting in settings() { same(ToAgent::Set { command, setting }); }
    same(ToAgent::Stop { command });
    same(ToAgent::AskLimits { command });
}

#[test]
fn screen_language() {
    let (chat, message) = (ChatId::new(), MessageId::new());
    let folder = PathBuf::from(r"C:\p");
    let area = Area { id: AreaId::new(), project: ProjectId::new(), parent: Some(AreaId::new()), name: "A".into() };
    let setup = AgentSetup { id: "x".into(), name: "X".into(), talk: Talk::Acp, program: "x.exe".into(), args: vec!["acp".into()], env: Env(BTreeMap::from([("KEY".into(), "very secret".into())])) };
    let mut commands = vec![
        Command::Start { agent: "claude".into(), folder: folder.clone(), text: Some("hi".into()), attachments: attachments(), model: None, effort: Some("low".into()), permissions: Permissions::EditsOk, folders: vec![folder.clone()] },
        Command::TakeBack { chat, message }, Command::Settle { chat, message, send_again: true }, Command::Stop { chat }, Command::Resume { chat }, Command::Close { chat }, Command::Delete { chat },
        Command::Rename { chat, title: "t".into() }, Command::File { chat, area: Some(area.id) }, Command::AddArea { project: area.project, name: "A".into(), parent: None }, Command::RenameArea { area: area.id, name: "B".into() }, Command::RemoveArea { area: area.id },
        Command::AddImage { image: ImageData { mime: "image/png".into(), base64: "AA==".into() } }, Command::Watch { chat, after_seq: 5 }, Command::Unwatch { chat }, Command::List, Command::History { chat, before_seq: Some(9), limit: 50 },
        Command::Search { text: "t".into(), chat: Some(chat), limit: 5 }, Command::Usage { chat: None }, Command::Agents, Command::AddAgent { agent: setup.clone(), change: true, keep: vec!["OTHER".into()] }, Command::RemoveAgent { agent: "x".into() }, Command::SetTested { agent: "x".into(), tested: true }, Command::AskAgent { agent: "x".into() }, Command::AskSignIn { agent: "x".into() }, Command::PublicAgents, Command::TrustFolder { folder: folder.clone() },
        Command::AddProject { folder: folder.clone() }, Command::RenameProject { project: area.project, name: "N".into() }, Command::OrderProjects { projects: vec![area.project] }, Command::RemoveProject { project: area.project }, Command::Looked { chat, seq: Some(3) }, Command::PauseAll, Command::GoOn,
        Command::KeepSetting { screen: "window".into(), name: "width".into(), value: Some(json!(280.5)) }, Command::KeepSetting { screen: "window".into(), name: "width".into(), value: None }, Command::ScreenSettings { screen: "window".into() }, Command::Quit { stop_chats: true },
    ];
    commands.extend([When::Soon, When::After, When::Now].map(|when| Command::Send { chat, text: "t".into(), attachments: attachments(), when }));
    commands.extend(answers().into_iter().map(|answer| Command::Answer { chat, ask: "1".into(), answer }));
    commands.extend(settings().into_iter().map(|setting| Command::Set { chat, setting }));
    for command in commands { same(ToEngine::Do { id: CommandId::new(), command }); }
    same(ToEngine::Hello { protocol: 1, screen: "loaf".into(), have_pos: Some(5120), watch: vec![chat] });

    let agent = AgentLine { id: "x".into(), name: "X".into(), talk: Talk::Claude, program: "x".into(), args: vec![], env_names: vec!["KEY".into()], found: Some(true), signed_in: Some(false), tested: false, abilities: abilities(), limits: limits() };
    let project = Project { id: ProjectId::new(), name: "P".into(), folder: folder.clone(), trusted: true, place: 2, removed: true };
    let states = [ChatState::New, ChatState::YourTurn, ChatState::Working, ChatState::Waiting, ChatState::Done, ChatState::Stopped, ChatState::Closed];
    let line = |state| ChatLine { id: chat, project: project.id, area: Some(AreaId::new()), agent: "x".into(), title: "T".into(), state, need: Some(Need::Reply("r".into())), asks: asks(), running: true, model: Some("m".into()), effort: None, permissions: Permissions::AskFirst, folders: vec![folder.clone()], tokens: tokens(), costs_extra: false, unseen: true, paused: true, made: 1, changed: 2 };
    let event = Event { pos: 1, chat, seq: 1, at: 1, origin: None, body: EventBody::TurnStarted };
    let replies = [Reply::Ok, Reply::ProjectAdded { project: project.id }, Reply::Did { chats: vec![chat], left: vec![chat] }, Reply::ScreenSettings { settings: BTreeMap::from([("sound".into(), json!(true))]) }, Reply::AgentAdded { agent: "x".into(), note: Some("Sign in first.".into()) }, Reply::Started { chat, message: None }, Reply::Accepted { message }, Reply::Image { name: "a.png".into() }, Reply::AreaAdded { area: area.id }, Reply::Chats { chats: states.map(line).to_vec() }, Reply::Events { events: vec![event.clone()], more: true }, Reply::Found { hits: vec![Hit { chat, seq: 1, at: 1, text: "t".into() }] }, Reply::Usage { total: tokens(), by_agent: vec![AgentUsage { agent: "x".into(), tokens: tokens(), limits: limits() }] }, Reply::Agents { agents: vec![agent.clone()] },
        Reply::PublicAgents { agents: [(Some(setup), Gets::AtStart { with: "npx".into() }), (None, Gets::ByHand)].map(|(setup, gets)| PublicAgent { id: "x".into(), name: "X".into(), about: "a".into(), version: "1".into(), page: Some("https://example.com".into()), setup, gets }).to_vec() }];
    let problems = [Problem::NotThere { what: "chat".into() }, Problem::AlreadyAnswered, Problem::AskGone, Problem::CannotDo, Problem::NotTrusted { folder: folder.clone() }, Problem::NotAllowed, Problem::Failed { text: "t".into() }];
    for result in replies.into_iter().map(Ok).chain(problems.into_iter().map(Err)) { same(FromEngine::Answer { id: CommandId::new(), result }); }
    let picture = Picture { pos: 7, projects: vec![project.clone()], areas: vec![area.clone()], chats: vec![line(ChatState::Done)], agents: vec![agent.clone()], removed: vec![agent.clone()] };
    for m in [FromEngine::AgentRemoved { agent: "x".into(), was: Some(Box::new(agent.clone())) }, FromEngine::Hello { protocol: 1, engine: "0.1.0".into(), picture: Box::new(picture) }, FromEngine::Event { event }, FromEngine::Live { chat, live: Live::Text { block: "b".into(), piece: "p".into() } }, FromEngine::Chat { chat: Box::new(line(ChatState::New)) }, FromEngine::ChatDeleted { chat }, FromEngine::Project { project }, FromEngine::AreaRemoved { area: area.id }, FromEngine::Area { area }, FromEngine::Agent { agent: Box::new(agent) }, FromEngine::Bye { reason: "r".into() }] { same(m); }
}

/// What an engine from before these fields said.
#[test]
fn a_project_and_a_chat_as_they_were_before() {
    let id = ProjectId::new();
    let old: Project = serde_json::from_value(json!({ "id": id, "name": "P", "folder": "p", "trusted": true })).unwrap();
    assert_eq!((old.place, old.removed), (0, false));
    let chat: ChatLine = serde_json::from_value(json!({ "id": ChatId::new(), "project": id, "agent": "x", "title": "T", "state": "done", "running": false, "made": 1, "changed": 2 })).unwrap();
    assert_eq!((chat.unseen, chat.paused), (false, false));
}

/// The other way round: a program from before these fields reads what an engine says now, and one of now what a later one says.
#[test]
fn a_field_that_is_new_doesnt_bother_an_older_program() {
    /// A project and a chat as they were, those fields that were always there.
    #[derive(serde::Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case")]
    enum Before { Project { project: OldProject }, Chat { chat: Box<OldChat> } }
    #[derive(serde::Deserialize)]
    struct OldProject { name: String, trusted: bool }
    #[derive(serde::Deserialize)]
    struct OldChat { title: String, state: ChatState, running: bool }
    let id = ProjectId::new();
    let project = Project { id, name: "P".into(), folder: "p".into(), trusted: true, place: 2, removed: true };
    let chat = ChatLine { id: ChatId::new(), project: id, area: None, agent: "x".into(), title: "T".into(), state: ChatState::Done, need: None, asks: vec![], running: true, model: None, effort: None, permissions: Permissions::AskFirst, folders: vec![], tokens: tokens(), costs_extra: false, unseen: true, paused: true, made: 1, changed: 2 };
    for now in [FromEngine::Project { project }, FromEngine::Chat { chat: Box::new(chat) }] {
        let mut said = serde_json::to_value(&now).unwrap();
        match serde_json::from_value(said.clone()).unwrap() {
            Before::Project { project: p } => assert_eq!((p.name.as_str(), p.trusted), ("P", true)),
            Before::Chat { chat: c } => assert_eq!((c.title.as_str(), c.state, c.running), ("T", ChatState::Done, true)),
        }
        let what = said["kind"].as_str().unwrap().to_string();
        said[what]["from_later"] = json!({ "a": 1 });
        assert_eq!(serde_json::from_value::<FromEngine>(said).unwrap(), now);
    }
}
