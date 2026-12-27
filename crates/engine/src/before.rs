//! Two engines at once: one that starts asks the one that is there how old it is, and an older one makes room. Also an engine that can't run:
//! it has no window, so it says why to whoever connects.

use loaf_core::{command::*, ids::CommandId};
use loaf_pipe::{Listener, Reader, Writer};
use serde_json::Value;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout, timeout_at};

/// How an engine calls itself, to screens and to other engines.
const NAME: &str = "loaf-engine ";
pub(crate) fn called(version: &str) -> String { format!("{NAME}{version}") }
pub(crate) fn is_engine(screen: &str) -> bool { screen.starts_with(NAME) }

/// How long to try for the pipe before giving up.
pub(crate) const GET_PIPE: Duration = Duration::from_secs(10);

/// What the engine that listens there does now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Other {
    /// Nobody listens, or it is no engine that goes on: it can't run, or is just ending.
    None,
    /// It is as new as this one, or newer.
    Stays(String),
    /// It was told to quit. Its chats go on.
    Leaves(String),
}

/// `1.2.3` as numbers. What isn't a version is never taken for an older one.
fn numbers(version: &str) -> Option<Vec<u32>> { version.split(['-', '+']).next()?.split('.').map(|n| n.parse().ok()).collect() }
fn older(than: &str, engine: &str) -> bool { engine.strip_prefix(NAME).and_then(numbers).zip(numbers(than)).is_some_and(|(it, we)| it < we) }

/// Says hello to the engine that listens there, and gives what that one is called. `None`: as in `Other`. One that only tells why it can't run
/// lets go of the pipe with that. Read as plain JSON: the picture of another version may look different.
pub(crate) async fn greet(pipe: &str, version: &str, patience: Duration) -> Option<(String, Reader, Writer)> {
    let (mut r, mut w) = loaf_pipe::connect(pipe, patience).await.ok()?;
    let hello = ToEngine::Hello { protocol: PROTOCOL, screen: called(version), have_pos: None, watch: vec![] };
    let said = timeout(Duration::from_secs(10), async { w.send(&hello).await.ok()?; r.next::<Value>().await.ok()? }).await.ok()??;
    Some((said["engine"].as_str().filter(|_| said["kind"] == "hello")?.into(), r, w))
}

/// Only for one that holds our history. With another history it is no engine before this one, and must not be told to quit. That can't be told
/// here when both the folder and the pipe were set by hand, each to that of another engine; then the wrong one quits, and its chats go on.
pub(crate) async fn ask(pipe: &str, version: &str, patience: Duration) -> Other {
    let Some((engine, mut r, mut w)) = greet(pipe, version, patience).await else { return Other::None };
    if !older(version, &engine) { return Other::Stays(engine); }
    if w.send(&ToEngine::Do { id: CommandId::new(), command: Command::Quit { stop_chats: false } }).await.is_err() { return Other::None; }
    // It hangs up when it is done.
    timeout(Duration::from_secs(10), async { while let Ok(Some(_)) = r.next::<Value>().await {} }).await.ok();
    Other::Leaves(engine)
}

/// Tells everybody who connects within this time why the engine can't run. Another engine that starts gets the pipe at once.
pub(crate) async fn tell(pipe: &str, version: &str, reason: &str, within: Duration) {
    let until = Instant::now() + within;
    // One that just ended may hold the name for a moment, and one that tells an older reason lets go of it.
    let give_up = Instant::now() + GET_PIPE;
    let mut l = loop {
        match Listener::bind(pipe) {
            Ok(l) => break l,
            Err(_) if Instant::now() > give_up => return,
            // The screens talk with that one.
            Err(_) => if greet(pipe, version, Duration::ZERO).await.is_some() { return } else { sleep(Duration::from_millis(20)).await },
        }
    };
    let (end, mut ended) = tokio::sync::mpsc::channel::<()>(1);
    loop {
        let (mut r, mut w) = tokio::select! {
            c = timeout_at(until, l.accept()) => match c { Ok(Ok(c)) => c, Ok(Err(_)) => { sleep(Duration::from_millis(50)).await; continue } Err(_) => return },
            _ = ended.recv() => return,
        };
        let (bye, end) = (FromEngine::Bye { reason: reason.into() }, end.clone());
        tokio::spawn(async move {
            let Ok(Ok(Some(ToEngine::Hello { screen, .. }))) = timeout(Duration::from_secs(10), r.next()).await else { return };
            w.send(&bye).await.ok();
            if is_engine(&screen) { end.send(()).await.ok(); }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_older_engine_makes_room() {
        for (it, we, makes) in [("0.1.0", "0.1.1", true), ("0.9.0", "0.10.0", true), ("0.1.0", "0.1.0", false), ("0.2.0", "0.1.9", false), ("0.1.0-dev", "0.1.0", false), ("strange", "9.0.0", false), ("0.1.0", "strange", false)] {
            assert_eq!(older(we, &called(it)), makes, "{it} {we}");
        }
        assert!(!older("9.0.0", "something 0.1.0"));
    }
}
