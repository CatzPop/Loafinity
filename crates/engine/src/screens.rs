//! The connections of screens. Each has a queue; one that falls far behind is hung up on, and catches up when it connects again.

use crate::{before, heart::Msg};
use loaf_core::{command::*, ids::*};
use loaf_pipe::{Listener, ReadError, Reader, Writer};
use loaf_store::After;
use std::{collections::HashMap, sync::{Arc, atomic::{AtomicUsize, Ordering::SeqCst}}, time::Duration};
use tokio::{sync::mpsc::{Sender, UnboundedReceiver, UnboundedSender, unbounded_channel}, task::AbortHandle, time::timeout};

/// So many messages may wait for a screen.
const MAX_BEHIND: usize = 20_000;

pub(crate) struct Screen {
    to: UnboundedSender<FromEngine>,
    behind: Arc<AtomicUsize>,
    task: AbortHandle,
    /// It is another engine, that wants to run in place of this one.
    pub engine: bool,
    pub watching: HashMap<ChatId, Seen>,
}

/// How far a screen is with a chat it watches.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Seen {
    /// It still gets older events, from there on. New ones aren't sent before it has those.
    Older(After),
    /// All events. Live pieces only once it is known what is being written: the plug-in still reads the log again.
    Events,
    All,
}

impl Screen {
    /// `false`: it is too slow, and gone.
    pub fn tell(&self, m: FromEngine) -> bool {
        if self.behind.fetch_add(1, SeqCst) > MAX_BEHIND { self.task.abort(); return false; }
        self.to.send(m).is_ok()
    }
}

pub(crate) async fn listen(mut l: Listener, tx: Sender<Msg>) {
    for id in 0..=u64::MAX {
        match l.accept().await {
            Ok((r, w)) => { tokio::spawn(serve(id, r, w, tx.clone())); }
            Err(e) => { tracing::warn!("a screen couldn't connect: {e}"); tokio::time::sleep(Duration::from_millis(50)).await; }
        }
    }
}

async fn serve(id: u64, mut r: Reader, w: Writer, tx: Sender<Msg>) {
    let Ok(Ok(Some(ToEngine::Hello { screen, have_pos, watch, .. }))) = timeout(Duration::from_secs(10), r.next()).await else { return };
    tracing::debug!(id, screen, "connected");
    let engine = before::is_engine(&screen);
    let (to, told) = unbounded_channel();
    let behind = Arc::new(AtomicUsize::new(0));
    let (b, t) = (behind.clone(), tx.clone());
    // Nothing it asks may get to the heart before the heart knows it: the answer would go nowhere.
    let (known, is_known) = tokio::sync::oneshot::channel::<()>();
    let both = tokio::spawn(async move { is_known.await.ok(); tokio::select! { () = write(id, w, told, b, &t) => {} () = read(id, r, &t) => {} } });
    let screen = Screen { to, behind, task: both.abort_handle(), engine, watching: watch.iter().map(|c| (*c, Seen::Older(After::Pos(have_pos.unwrap_or(0))))).collect() };
    tx.send(Msg::Screen { id, screen }).await.ok();
    known.send(()).ok();
    both.await.ok();
    tx.send(Msg::Left(id)).await.ok();
}

async fn write(id: u64, mut w: Writer, mut told: UnboundedReceiver<FromEngine>, behind: Arc<AtomicUsize>, tx: &Sender<Msg>) {
    while let Some(m) = told.recv().await {
        if w.send(&m).await.is_err() || matches!(m, FromEngine::Bye { .. }) { return; }
        if behind.fetch_sub(1, SeqCst) == 1 { tx.send(Msg::Drained(id)).await.ok(); }
    }
}

async fn read(id: u64, mut r: Reader, tx: &Sender<Msg>) {
    loop {
        match r.next::<ToEngine>().await {
            Ok(Some(ToEngine::Do { id: command_id, command })) => {
                // Looked at here and not in the heart: a folder on a sleeping network drive may take long.
                let folder_there = match &command { Command::Start { folder, .. } | Command::TrustFolder { folder } | Command::AddProject { folder } => folder.is_absolute() && tokio::fs::metadata(folder).await.is_ok_and(|m| m.is_dir()), _ => true };
                if tx.send(Msg::Do { screen: id, id: command_id, command, folder_there }).await.is_err() { return; }
            }
            Ok(Some(ToEngine::Hello { .. })) => {}
            Err(ReadError::NotUnderstood { why, .. }) => tracing::warn!(id, "a screen said something unknown: {why}"),
            Ok(None) | Err(_) => return,
        }
    }
}
