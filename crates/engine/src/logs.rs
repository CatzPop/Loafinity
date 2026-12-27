//! When the log of a keeper can go. While its run is open it is all there is of what the agent did last. Once the end of the run is in the
//! history nothing reads it any more: what became of a message is settled together with that end, or told by the next agent. It stays a while
//! after that (`Options::keep_logs`), for whoever looks into a fault. One that is damaged stays until its chat is deleted: what is behind the bad
//! place isn't in the history, and nowhere else.

use crate::heart::{Heart, Msg};
use loaf_core::ids::RunId;
use loaf_keeper::log::Reader;
use std::{path::{Path, PathBuf}, time::Duration};
use tokio::{sync::mpsc::Sender, task::spawn_blocking, time::sleep};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Files of runs in which nothing was written for so long. By their endings: nothing else in the folder is ours to remove.
fn old(folder: &Path, keep: Duration) -> Vec<(RunId, PathBuf)> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().filter_map(|f| {
        let path = f.path();
        if !matches!(path.extension()?.to_str()?, "log" | "spec" | "failed") { return None; }
        let run = path.file_stem()?.to_str()?.parse().ok()?;
        // Asked of the file itself: the folder may still show an older time.
        let idle = std::fs::metadata(&path).ok()?.modified().ok()?.elapsed().ok()?;
        (idle >= keep).then_some((run, path))
    }).collect()
}

/// Any error is a reason to keep it.
fn whole(log: &Path) -> Result<(), loaf_keeper::log::LogError> {
    let mut r = Reader::open(log, 1)?;
    while r.next()?.is_some() {}
    Ok(())
}

/// Looks at the start and then once a day. Beside the heart, because there may be many.
pub(crate) async fn look(folder: PathBuf, keep: Duration, tx: Sender<Msg>) {
    loop {
        let f = folder.clone();
        let found = spawn_blocking(move || old(&f, keep)).await.unwrap_or_default();
        if !found.is_empty() && tx.send(Msg::OldLogs(found)).await.is_err() { return; }
        sleep(keep.clamp(Duration::from_millis(200), DAY)).await;
    }
}

impl Heart {
    /// Only those of runs whose end is saved. One the history doesn't know stays: it may be an older copy of the history that was put back.
    pub(crate) fn remove_logs(&self, found: Vec<(RunId, PathBuf)>) {
        let over: Vec<_> = found.into_iter().filter(|(run, _)| !self.runs.contains_key(run) && matches!(self.store.run(*run), Ok(Some(r)) if r.ended)).map(|f| f.1).collect();
        if over.is_empty() { return; }
        spawn_blocking(move || for f in over {
            if f.extension().is_some_and(|e| e == "log") && let Err(e) = whole(&f) { tracing::debug!("the old log {} stays: {e}", f.display()); continue; }
            if let Err(e) = std::fs::remove_file(&f) && e.kind() != std::io::ErrorKind::NotFound { tracing::warn!("the old log {} can't be removed: {e}", f.display()); }
        });
    }
}
