//! The one place that decides. One message at a time, and the only one that uses the database.
//!
//! So far it greets screens and answers what only needs a look at the history. Chats are not run yet: see the top of `lib.rs`.

use crate::{link::Says, screens::{self, Screen}};
use loaf_core::{command::*, ids::*};
use loaf_pipe::Listener;
use loaf_store::Store;
use std::{collections::HashMap, path::PathBuf};
use tokio::sync::mpsc::channel;

pub(crate) enum Msg {
    Screen { id: u64, screen: Screen },
    /// `folder_there`: the folder of a `Start` is one.
    Do { screen: u64, id: CommandId, command: Command, #[allow(dead_code)] folder_there: bool },
    /// Everything it was told is on its way: there is room for older events.
    Drained(#[allow(dead_code)] u64),
    Left(u64),
    #[allow(dead_code)]
    Keeper { run: RunId, link: u64, says: Says },
}

pub(crate) async fn run(store: Store, _runs: PathBuf, _keeper: Result<PathBuf, String>, listener: Listener) -> loaf_store::Result<()> {
    let (tx, mut rx) = channel(256);
    tokio::spawn(screens::listen(listener, tx));
    let mut screens: HashMap<u64, Screen> = HashMap::new();
    while let Some(m) = rx.recv().await {
        match m {
            Msg::Screen { id, screen } => {
                let hello = FromEngine::Hello { protocol: PROTOCOL, engine: concat!("loaf-engine ", env!("CARGO_PKG_VERSION")).into(), picture: Box::new(picture(&store)?) };
                if screen.tell(hello) { screens.insert(id, screen); }
            }
            Msg::Do { screen, id, command: Command::Quit { stop_chats: false }, .. } => {
                if let Some(s) = screens.get(&screen) { s.tell(FromEngine::Answer { id, result: Ok(Reply::Ok) }); }
                for s in screens.values() { s.tell(FromEngine::Bye { reason: "the engine was told to quit".into() }); }
                return Ok(());
            }
            Msg::Do { screen, id, command, .. } => if let Some(s) = screens.get(&screen) && !s.tell(FromEngine::Answer { id, result: look(&store, command) }) { screens.remove(&screen); },
            Msg::Left(id) => { screens.remove(&id); }
            Msg::Drained(_) | Msg::Keeper { .. } => {}
        }
    }
    Ok(())
}

fn picture(s: &Store) -> loaf_store::Result<Picture> { Ok(Picture { pos: s.last_pos()?, projects: s.projects()?, areas: s.areas()?, chats: s.chats()?, agents: vec![] }) }

fn look(s: &Store, command: Command) -> Result<Reply, Problem> {
    Ok(match command {
        Command::List => Reply::Chats { chats: s.chats()? },
        Command::History { chat, before_seq, limit } => {
            if s.chat(chat)?.is_none() { return Err(Problem::NotThere { what: "chat".into() }); }
            let (events, more) = s.history(chat, before_seq, limit)?;
            Reply::Events { events, more }
        }
        Command::Search { text, chat, limit } => Reply::Found { hits: s.search(&text, chat, limit)? },
        Command::Usage { chat } => { let (total, by_agent) = s.usage(chat)?; Reply::Usage { total, by_agent } }
        _ => return Err(Problem::Failed { text: "the engine can't do this yet".into() }),
    })
}
