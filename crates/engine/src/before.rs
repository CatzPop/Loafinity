//! Two engines at once: one that starts asks the one that is there how old it is, and an older one makes room. Also an engine that can't run:
//! it has no window, so it says why to whoever connects.

use loaf_core::{command::*, ids::CommandId};
use loaf_pipe::Listener;
use serde_json::Value;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout, timeout_at};

/// How an engine calls itself, to screens and to other engines.
const NAME: &str = "loaf-engine ";
pub(crate) fn called(version: &str) -> String { format!("{NAME}{version}") }

/// What the engine that listens there does now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Other {
    /// Nobody listens, or it is no engine that runs.
    None,
    /// It is as new as this one, or newer.
    Stays(String),
    /// It was told to quit. Its chats go on.
    Leaves(String),
}

/// `1.2.3` as numbers. What isn't a version is never taken for an older one.
fn numbers(version: &str) -> Option<Vec<u32>> { version.split(['-', '+']).next()?.split('.').map(|n| n.parse().ok()).collect() }
fn older(than: &str, engine: &str) -> bool { engine.strip_prefix(NAME).and_then(numbers).zip(numbers(than)).is_some_and(|(it, we)| it < we) }

/// Read as plain JSON: the picture of another version may look different.
pub(crate) async fn ask(pipe: &str, version: &str, patience: Duration) -> Other {
    let Ok((mut r, mut w)) = loaf_pipe::connect(pipe, patience).await else { return Other::None };
    let hello = ToEngine::Hello { protocol: PROTOCOL, screen: called(version), have_pos: None, watch: vec![] };
    let said = timeout(Duration::from_secs(10), async { w.send(&hello).await.ok()?; r.next::<Value>().await.ok()? }).await.ok().flatten();
    let Some(engine) = said.as_ref().filter(|m| m["kind"] == "hello").and_then(|m| m["engine"].as_str()) else { return Other::None };
    if !older(version, engine) { return Other::Stays(engine.into()); }
    if w.send(&ToEngine::Do { id: CommandId::new(), command: Command::Quit { stop_chats: false } }).await.is_err() { return Other::None; }
    // It hangs up when it is done.
    timeout(Duration::from_secs(10), async { while let Ok(Some(_)) = r.next::<Value>().await {} }).await.ok();
    Other::Leaves(engine.into())
}

/// Tells everybody who connects within this time why the engine can't run. Another engine that starts gets the pipe at once.
pub(crate) async fn tell(pipe: &str, reason: &str, within: Duration) {
    let until = Instant::now() + within;
    // Somebody else listens there: then the screens talk with that one.
    let Ok(mut l) = Listener::bind(pipe) else { return };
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
            if screen.starts_with(NAME) { end.send(()).await.ok(); }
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
