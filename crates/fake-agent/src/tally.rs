//! What the agent got, one JSON line each, written before the agent does anything with it. Kept in one file per folder over all runs, so
//! a test can count over crashes.

use crate::out;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{fs::File, io::Write, path::{Path, PathBuf}};

pub fn file(dir: &Path) -> PathBuf { dir.join("got.jsonl") }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Got {
    /// Which process, and of which chat.
    pub pid: u32,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(flatten)]
    pub what: What,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum What {
    Started { args: Vec<String> },
    /// A message came in. `id` is empty where the way of talking has none (plain ACP).
    Message { #[serde(default)] id: Option<String>, text: String, #[serde(default)] images: usize },
    /// It is in the agent's own history, and the agent starts on it. One that came in but was never taken up was lost in a crash, and
    /// sending it again is right; one taken up twice never is.
    ///
    /// Written just after the history. Ended by force between the two, the message is in the history only.
    TakenUp { #[serde(default)] id: Option<String>, text: String },
    /// Not taken, because a turn was running.
    Refused { #[serde(default)] id: Option<String>, text: String },
    /// An answer to something the agent asked, as it came. `open`: the agent was still waiting for it.
    Answer { to: String, open: bool, said: Value },
    Stop,
    /// A line that is no JSON, or that no real agent would understand.
    Bad { line: String },
}

/// Everything in the file so far. A half last line (of a test that ended the agent) is left out; any other bad line is an error.
pub fn read(dir: &Path) -> Result<Vec<Got>> {
    let path = file(dir);
    let text = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        r => r.with_context(|| format!("{} can't be read", path.display()))?,
    };
    let whole = text.rfind('\n').map_or("", |i| &text[..i]);
    whole.lines().map(|l| serde_json::from_str(l).with_context(|| format!("not a line of the tally: {l}"))).collect()
}

/// How often a message with this id came in, and how often the agent started on it.
pub fn count(got: &[Got], message: &str) -> (usize, usize) {
    let is = |id: &Option<String>| id.as_deref() == Some(message);
    (got.iter().filter(|g| matches!(&g.what, What::Message { id, .. } if is(id))).count(), got.iter().filter(|g| matches!(&g.what, What::TakenUp { id, .. } if is(id))).count())
}

pub(crate) struct Tally(File);
impl Tally {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = file(dir);
        // Half a line of an agent that was ended while it wrote. It counted nothing yet, and would make the file unreadable.
        if let Ok(b) = std::fs::read(&path) && !b.is_empty() && !b.ends_with(b"\n") {
            let whole = b.iter().rposition(|c| *c == b'\n').map_or(0, |i| i + 1);
            File::options().write(true).open(&path)?.set_len(whole as u64)?;
        }
        Ok(Self(out::open_to_add(&path)?))
    }
    /// One write per line, so several agents can share a file.
    pub fn add(&mut self, session: Option<&str>, what: What) {
        let line = serde_json::to_string(&Got { pid: std::process::id(), session: session.map(str::to_owned), what }).expect("a tally line is plain JSON") + "\n";
        // A count that can't be trusted is worse than none.
        if let Err(e) = self.0.write_all(line.as_bytes()) { eprintln!("loaf-fake-agent: the tally can't be written: {e}"); std::process::exit(4) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_a_line_is_dropped_by_the_next_run() {
        let dir = tempfile::tempdir().unwrap();
        Tally::open(dir.path()).unwrap().add(None, What::Stop);
        std::fs::OpenOptions::new().append(true).open(file(dir.path())).unwrap().write_all(b"{\"pid\":12,\"wh").unwrap();
        assert_eq!(read(dir.path()).unwrap().len(), 1);
        Tally::open(dir.path()).unwrap().add(Some("s"), What::Stop);
        assert_eq!(read(dir.path()).unwrap().len(), 2);
    }
}
