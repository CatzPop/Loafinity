//! The line to one keeper: starts it if it was never there, reads its log through its pipe, or from the file when it is gone.

use crate::{heart::Msg, search::{is_path, search_path, stopping}};
use loaf_core::{ids::RunId, keeper::*};
use loaf_keeper::{Program, log::{LogError, Reader}};
use loaf_pipe::ReadError;
use std::{io, path::PathBuf, time::Duration};
use tokio::{sync::mpsc::{Sender, UnboundedSender, unbounded_channel}, time::{Instant, sleep}};

/// How long a new keeper may take until it listens. Long: the PC may be very busy.
const PATIENCE: Duration = Duration::from_secs(60);

pub(crate) enum Says {
    /// Connected; what goes in here goes to the keeper. The connection ends when it is dropped.
    Up(UnboundedSender<ToKeeper>),
    Said(FromKeeper),
    /// The connection is lost, or there was none. The keeper may still be there.
    Down,
    /// There is no keeper any more, and every record in its log was given.
    Gone(Option<String>),
}

/// How a keeper is started. `file`: where its `spec` is put for it. `fresh`: nothing was ever read of its log, so there may be none yet.
#[derive(Clone)]
pub(crate) struct Start { pub program: Result<Program, String>, pub spec: KeeperSpec, pub file: PathBuf, pub fresh: bool }

/// `link` comes back in every message, so the heart can tell an old line from a new one.
pub(crate) async fn follow(start: Start, from: u64, link: u64, wait: Duration, tx: Sender<Msg>) {
    sleep(wait).await;
    let run = start.spec.run;
    let last = talk(&start, from, link, &tx).await;
    tx.send(Msg::Keeper { run, link, says: last }).await.ok();
}

async fn talk(start: &Start, from: u64, link: u64, tx: &Sender<Msg>) -> Says {
    let run = start.spec.run;
    let until = Instant::now() + PATIENCE;
    let mut tried = false;
    let (mut r, mut w) = loop {
        // A keeper listens before it makes its log. So the log was there before, and nobody listens: it is gone. Asked in the other order, one
        // that is just starting would be taken for dead.
        let had_log = match start.spec.log.try_exists() { Ok(there) => there, Err(e) => { tracing::error!(%run, "the log can't be looked at: {e}"); return Says::Down } };
        match loaf_pipe::connect(&start.spec.pipe, Duration::from_millis(50)).await {
            Ok(c) => break c,
            Err(e) if e.kind() != io::ErrorKind::NotFound => { tracing::warn!(%run, "the keeper can't be reached: {e}"); return Says::Down }
            Err(_) if had_log => return match read_file(start, from, link, tx).await {
                Ok(()) => Says::Gone(None),
                // Not the same as "there is nothing": it may work later.
                Err(LogError::Io(e)) => { tracing::error!(%run, "the log can't be read: {e}"); Says::Down }
                Err(e) => Says::Gone(Some(e.to_string())),
            },
            // Started now, its agent would do everything a second time.
            Err(_) if !start.fresh => return Says::Gone(Some("its log is gone".into())),
            // Also when an engine before us died while it started one. Two of them do no harm: only one gets the pipe.
            Err(_) if !tried => {
                tried = true;
                let s = start.clone();
                let done = tokio::task::spawn_blocking(move || launch(&s)).await;
                if let Err(e) = done.unwrap_or_else(|e| Err(e.to_string())) { return Says::Gone(Some(e)); }
            }
            Err(_) => {
                if let Some(why) = loaf_keeper::why_not_started(&start.file) { return Says::Gone(Some(why)); }
                if Instant::now() > until {
                    // Without it a late keeper can't start any more.
                    std::fs::remove_file(&start.file).ok();
                    return Says::Gone(Some("the program that holds the agent didn't start".into()));
                }
            }
        }
    };
    let (to, mut told) = unbounded_channel();
    for m in [ToKeeper::Hello { protocol: PROTOCOL }, ToKeeper::ReadFrom { pos: from }] { to.send(m).ok(); }
    if tx.send(Msg::Keeper { run, link, says: Says::Up(to) }).await.is_err() { return Says::Down; }
    // Its own task: a line must be written to its end.
    let mut writing = tokio::spawn(async move { while let Some(m) = told.recv().await { if w.send(&m).await.is_err() { return; } } });
    loop {
        // An agent may say nothing for long, so that nobody listens any more is not only seen when there is something to tell.
        let m = tokio::select! { m = r.next::<FromKeeper>() => m, _ = &mut writing => return Says::Down, () = tx.closed() => return Says::Down };
        match m {
            Ok(Some(m)) => if tx.send(Msg::Keeper { run, link, says: Says::Said(m) }).await.is_err() { return Says::Down },
            Err(ReadError::NotUnderstood { why, .. }) => tracing::error!(%run, "a line of the keeper can't be read: {why}"),
            Ok(None) | Err(_) => { writing.abort(); return Says::Down }
        }
    }
}

fn launch(s: &Start) -> Result<(), String> {
    let program = s.program.clone()?;
    let mut spec = s.spec.clone();
    // Not kept anywhere: the next one may be started by an engine that knows better.
    if !spec.launch.env.0.keys().any(|k| is_path(k)) && let Some(p) = search_path() { spec.launch.env.0.insert("PATH".into(), p.into()); }
    // The heart is gone, so nobody hears this. The next engine finds a run without a log, and starts it with the right path.
    if stopping() { return Err("the engine ends".into()); }
    if let Some(f) = s.file.parent() { loaf_keeper::make_folder(f).map_err(|e| e.to_string())?; }
    // What an earlier try left behind would be taken for the end of this one (`loaf_keeper::why_not_started`).
    if let Err(e) = std::fs::remove_file(s.file.with_extension("failed")) && e.kind() != io::ErrorKind::NotFound { return Err(e.to_string()); }
    loaf_keeper::write_spec(&s.file, &spec).map_err(|e| e.to_string())?;
    let started = program.start(&s.file).map_err(|e| { std::fs::remove_file(&s.file).ok(); format!("{}: {e}", program.path.display()) })?;
    if !started.free { tracing::warn!(run = %s.spec.run, "the system may end this chat together with the program that started the engine"); }
    Ok(())
}

async fn read_file(start: &Start, from: u64, link: u64, tx: &Sender<Msg>) -> Result<(), LogError> {
    let (log, run, tx): (_, RunId, _) = (start.spec.log.clone(), start.spec.run, tx.clone());
    tokio::task::spawn_blocking(move || {
        let mut r = Reader::open(&log, from)?;
        while let Some(record) = r.next()? { if tx.blocking_send(Msg::Keeper { run, link, says: Says::Said(FromKeeper::Record { record }) }).is_err() { break; } }
        Ok(())
    }).await.unwrap_or_else(|e| Err(io::Error::other(e).into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use loaf_core::ids::ChatId;

    #[test]
    fn why_an_earlier_try_failed_says_nothing_about_the_next() {
        let dir = tempfile::tempdir().unwrap();
        let (run, file) = (RunId::new(), dir.path().join("run.spec"));
        std::fs::write(dir.path().join("run.failed"), "the disk was full").unwrap();
        assert!(loaf_keeper::why_not_started(&file).is_some());
        // Any program that ends by itself: whether it is a keeper is not asked here.
        let program = if cfg!(windows) { PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/where.exe") } else { "/usr/bin/true".into() };
        let spec = KeeperSpec { run, chat: ChatId::new(), launch: Default::default(), log: dir.path().join("run.log"), pipe: "none".into() };
        launch(&Start { program: Ok(Program { path: program, together: None }), spec, file: file.clone(), fresh: true }).unwrap();
        assert_eq!(loaf_keeper::why_not_started(&file), None);
    }
}
