//! What a screen can do with a chat besides talking: areas, pictures, a name, settings, and deleting it.

mod world;

use loaf_core::{command::*, event::*, ids::*, plugin::{Abilities, ImageData}};
use loaf_fake_agent::tally::What;
use serde_json::json;
use world::*;

const BOTH: [Talk; 2] = [Talk::Claude, Talk::Acp];
fn asked_ends(all: &[Event]) -> usize { count(all, |e| matches!(e, EventBody::RunEnded { end: RunEnd::Asked, .. })) }

#[tokio::test(flavor = "multi_thread")]
async fn areas_are_made_renamed_filled_and_removed() {
    let w = World::new(Talk::Acp, json!({}));
    let chat = w.start("hello");
    let (id, project) = (chat.parse().unwrap(), w.line(&chat).project);
    let mut s = Screen::new(&w, vec![]).await;
    let mut areas = vec![];
    for (name, parent) in [("  Till ", None), ("Coins", Some(0))] {
        let (command, add) = (CommandId::new(), Command::AddArea { project, name: name.into(), parent: parent.map(|p: usize| areas[p]) });
        let Ok(Reply::AreaAdded { area }) = s.ask_as(command, add.clone()).await else { panic!("no area") };
        assert_eq!(s.ask_as(command, add).await, Ok(Reply::AreaAdded { area }), "the same command makes a second one");
        areas.push(area);
    }
    assert!(s.ask(Command::AddArea { project, name: " ".into(), parent: None }).await.is_err());
    assert_eq!(s.ask(Command::File { chat: id, area: Some(areas[1]) }).await, Ok(Reply::Ok));
    assert_eq!(w.line(&chat).area, Some(areas[1]));
    assert_eq!(s.ask(Command::RenameArea { area: areas[1], name: "Notes".into() }).await, Ok(Reply::Ok));
    assert!(s.told.iter().any(|m| matches!(m, FromEngine::Area { area } if area.id == areas[1] && area.name == "Notes" && area.parent == Some(areas[0]))));
    // What is in it moves up, and everybody hears of that before it is gone.
    s.ask(Command::File { chat: id, area: Some(areas[0]) }).await.unwrap();
    s.told.clear();
    assert_eq!(s.ask(Command::RemoveArea { area: areas[0] }).await, Ok(Reply::Ok));
    let at = |f: &dyn Fn(&FromEngine) -> bool| s.told.iter().position(f).unwrap_or_else(|| panic!("{:?}", s.told));
    let gone = at(&|m| matches!(m, FromEngine::AreaRemoved { area } if *area == areas[0]));
    assert!(at(&|m| matches!(m, FromEngine::Area { area } if area.id == areas[1] && area.parent.is_none())) < gone);
    assert!(at(&|m| matches!(m, FromEngine::Chat { chat } if chat.id == id && chat.area.is_none())) < gone);
    assert!(matches!(s.ask(Command::RemoveArea { area: areas[0] }).await, Err(Problem::NotThere { .. })));
    w.loaf(&["close", &chat]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_goes_with_a_message() {
    for talk in BOTH {
        let mut w = World::asleep(talk, json!({}));
        // Its first message goes; the second has a picture that is gone, and holds up nobody.
        let chat = w.half_started(&w.setup(), "hello", false).0;
        let lost = EventBody::MessageAdded { message: MessageId::new(), text: "lost".into(), attachments: vec![Attachment::Image { name: "gone.png".into(), mime: "image/png".into() }] };
        w.store().write(|w| w.add_events(chat, 2, vec![lost])).unwrap();
        w.start_engine();
        let mut s = Screen::new(&w, vec![]).await;
        let picture = |base64: &str| Command::AddImage { image: ImageData { mime: "image/png".into(), base64: base64.into() } };
        for bad in ["no base64!", "iVBORw0KGgo===", "R0lGODlh"] { assert!(s.ask(picture(bad)).await.is_err(), "{bad}"); }
        let Ok(Reply::Image { name }) = s.ask(picture("iVBORw0KGgo=")).await else { panic!("no picture") };
        let send = |name: &str| Command::Send { chat, text: "look".into(), attachments: vec![Attachment::Image { name: name.into(), mime: "image/png".into() }], when: When::Soon };
        assert_eq!(s.ask(send("other.png")).await, Err(Problem::NotThere { what: "picture".into() }));
        assert!(matches!(s.ask(send(&name)).await, Ok(Reply::Accepted { .. })));
        let all = w.at_rest(&chat.to_string());
        assert_eq!((count(&all, |e| matches!(e, EventBody::Notice { text, .. } if text.contains("gone.png"))), count(&all, |e| matches!(e, EventBody::MessageMoved { state: MessageState::TakenBack, .. }))), (1, 1), "{all:#?}");
        let got: Vec<_> = w.agent_got().into_iter().filter_map(|g| match g.what { What::Message { text, images, .. } => Some((text, images)), _ => None }).collect();
        assert_eq!(got, [("hello".into(), 0), ("look".into(), 1)]);
        w.loaf(&["close", &chat.to_string()]);
        // An agent that is known to take none.
        w.kill_engine();
        w.store().write(|w| w.set_abilities(&"fake".into(), &Abilities { version: Some("1".into()), ..Abilities::default() })).unwrap();
        w.start_engine();
        assert_eq!(Screen::new(&w, vec![]).await.ask(send(&name)).await, Err(Problem::CannotDo));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_and_settings() {
    for talk in BOTH {
        let w = World::new(talk, json!({ "turns": [{ "when": "count", "do": [{ "count": { "to": 20 } }, { "hang": "quiet" }] }] }));
        let chat = w.start("hello");
        w.at_rest(&chat);
        assert_eq!(w.loaf(&["rename", &chat, " The  shop "])["kind"], "ok");
        // While it runs, the agent itself says what it works with now. (The fake one has no permissions in ACP.)
        assert_eq!(w.loaf(&["set", &chat, "--model", "fake-small"])["kind"], "ok");
        wait_for("the model is changed", || w.line(&chat).model.as_deref() == Some("fake-small"));
        assert_eq!(count(&w.history(&chat), |e| matches!(e, EventBody::RunEnded { .. })), 0);
        // Folders need a new start: not in a turn, and else with the next message.
        let folder = w.dir.path().join("agent");
        w.loaf(&["trust", folder.to_str().unwrap()]);
        let set = || w.loaf(&["set", &chat, "--add-folder", folder.to_str().unwrap()]);
        w.loaf(&["send", &chat, "count"]);
        assert!(set().to_string().contains("between two turns"));
        w.loaf(&["stop", &chat]);
        w.at_rest(&chat);
        wait_for("it is idle again", || set()["kind"] == "ok");
        let line = w.line(&chat);
        assert_eq!((line.title.as_str(), line.running, line.folders.as_slice(), asked_ends(&w.history(&chat))), ("The shop", false, &[folder.clone()][..], 1));
        // Nothing runs: only saved.
        assert_eq!(w.loaf(&["set", &chat, "--effort", "low"])["kind"], "ok");
        w.loaf(&["send", &chat, "again"]);
        let all = w.at_rest(&chat);
        assert!(text(&all).ends_with("You said: again") && w.line(&chat).folders == [folder.clone()], "{all:#?}");
        assert_eq!(count(&all, |e| matches!(e, EventBody::RunStarted { resumed: true, .. })), 1);
        if talk == Talk::Claude {
            let started: Vec<_> = w.agent_got().into_iter().filter_map(|g| match g.what { What::Started { args } => Some(args.join(" ")), _ => None }).collect();
            assert!(started.len() == 2 && started[1].contains(&format!("--add-dir {}", folder.display())) && started[1].contains("--effort low") && started[1].contains("--model fake-small"), "{started:#?}");
        }
        w.loaf(&["close", &chat]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_chat_leaves_nothing_behind() {
    let mut w = World::new(Talk::Claude, json!({ "every_ms": 10, "turns": [{ "when": "count", "do": [{ "count": { "to": 1000 } }] }] }));
    let (busy, other) = (w.start("count"), w.start("hello"));
    w.at_rest(&other);
    w.loaf(&["close", &other]);
    let files = || std::fs::read_dir(w.runs()).unwrap().count();
    assert_eq!(files(), 2);
    let mut s = Screen::new(&w, vec![busy.parse().unwrap()]).await;
    for (chat, left) in [(&busy, 1), (&other, 0)] {
        let (command, delete) = (CommandId::new(), Command::Delete { chat: chat.parse().unwrap() });
        assert_eq!(s.ask_as(command, delete.clone()).await, Ok(Reply::Ok));
        assert!(matches!(s.told.last(), Some(FromEngine::ChatDeleted { chat: c }) if c.to_string() == *chat), "{:?}", s.told.last());
        assert_eq!(files(), left);
        assert_eq!(s.ask_as(command, delete).await, Ok(Reply::Ok));
    }
    // Its agent had ended before the chat went.
    assert_eq!(count(&events(&s.told), |e| matches!(e, EventBody::RunEnded { end: RunEnd::Asked, .. })), 1);
    assert_eq!(s.ask(Command::List).await, Ok(Reply::Chats { chats: vec![] }));
    w.kill_engine();
    w.start_engine();
    assert_eq!(w.loaf(&["list"])["chats"], json!([]));
}

#[test]
fn a_setting_given_while_the_engine_still_reads_the_log_starts_the_agent_again() {
    let mut w = World::new(Talk::Acp, json!({ "grok": true }));
    let chat = w.start("hello");
    w.at_rest(&chat);
    wait_for("it is answered", || count(&w.history(&chat), |e| matches!(e, EventBody::MessageMoved { state: MessageState::Answered, .. })) == 1);
    w.kill_engine();
    w.start_engine();
    // Grok takes this one only at its start.
    let said = w.loaf(&["set", &chat, "--permissions", "auto"]);
    assert_eq!(said["kind"], "ok", "{said}");
    let line = w.line(&chat);
    assert_eq!((line.permissions, line.running, asked_ends(&w.history(&chat))), (Permissions::Auto, false, 1));
}
