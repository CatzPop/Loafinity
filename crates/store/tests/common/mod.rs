//! What the tests share. All names in here are made up.
#![allow(dead_code)]

use loaf_core::{event::*, ids::*, plugin::*};
use loaf_store::*;
use std::path::PathBuf;

pub const FILE: &str = "loafinity.db";
/// Two folders that need not be there.
pub const DEMO: &str = if cfg!(windows) { r"C:\Work\Demo" } else { "/Work/Demo" };
pub const OTHER: &str = if cfg!(windows) { r"C:\Work\Other" } else { "/Work/Other" };

/// No window of its own; only Windows would open one.
pub fn no_window(c: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000);
    c
}

pub fn spec(run: RunId) -> RunSpec {
    let agent = Launch { program: "agent.exe".into(), cwd: r"C:\work\demo".into(), ..Default::default() };
    RunSpec { run, agent, resume: None, new_session: "s1".into(), folders: vec![], model: None, effort: None, permissions: Permissions::AskFirst, note: None, home: r"C:\home".into() }
}

pub fn chat_in(w: &Writer, folder: &str, agent: &str) -> Result<ChatId> {
    let chat = NewChat { id: ChatId::new(), project: w.project_for(&PathBuf::from(folder))?.id, agent: agent.into(), at: 1000 };
    w.add_chat(&chat)?;
    Ok(chat.id)
}
pub fn chat(s: &mut Store) -> ChatId { s.write(|w| chat_in(w, r"C:\work\demo", "fake")).unwrap() }
pub fn run(s: &mut Store, chat: ChatId) -> RunId {
    let run = RunId::new();
    s.write(|w| w.add_run(chat, &spec(run), &PathBuf::from(r"C:\logs\1.jsonl"), "pipe-1", 1000)).unwrap();
    run
}

pub fn text(t: impl Into<String>) -> EventBody { EventBody::Text { block: "b".into(), text: t.into() } }
pub fn message(id: MessageId, t: &str) -> EventBody { EventBody::MessageAdded { message: id, text: t.into(), attachments: vec![] } }
pub fn record(pos: u64, events: Vec<EventBody>) -> FromRecord { FromRecord { pos, at: 2000 + pos, events } }
pub fn all(s: &Store, chat: ChatId) -> Vec<Event> { let (e, more) = s.events_after(chat, After::Seq(0), u32::MAX).unwrap(); assert!(!more); e }
pub fn texts(s: &Store, chat: ChatId) -> Vec<String> { all(s, chat).into_iter().filter_map(|e| if let EventBody::Text { text, .. } = e.body { Some(text) } else { None }).collect() }
