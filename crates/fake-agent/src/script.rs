//! The script: which message gets which turn, and what happens in it.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect { Claude, Acp }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Script {
    /// The first one whose `when` is in the message plays. None fits: the agent says `You said: <the message>`.
    pub turns: Vec<Turn>,
    /// A pause before each piece of text.
    pub every_ms: u64,
    /// A message during a turn. Left out: what the real one does (Claude joins, Grok lines up, other ACP agents refuse).
    pub busy: Option<Busy>,
    /// ACP: with Grok's extras, such as message ids and limits.
    pub grok: bool,
    /// The user has to sign in first.
    pub signed_out: bool,
    /// It ends at once with this text as its error.
    pub wont_start: Option<String>,
    /// ACP: tells nothing of itself but what it must.
    pub bare: bool,
    /// Claude: refuses the first request with this text.
    pub refuses: Option<String>,
    pub version: Option<String>,
    /// Claude: it is paid with an API key, not with a plan. Told when a turn begins.
    pub key: bool,
    /// The first one is the one in use.
    pub models: Vec<String>,
    /// Percent used, by window: `five_hour`, `week`.
    pub limits: BTreeMap<String, f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Busy {
    /// Read in the running turn, after the tool that runs. Claude only.
    Join,
    /// Waits, and gets its own turn.
    Line,
    /// An error. ACP only.
    Refuse,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Turn {
    /// Empty: every message.
    pub when: String,
    /// A crash while the message comes in.
    pub crash_at: Option<Arrival>,
    #[serde(rename = "do")]
    pub steps: Vec<Step>,
    pub tokens: Tokens,
    /// When the turn has ended, whichever way. Not played for a message that joined another one's turn.
    pub after: Vec<Step>,
    #[serde(skip)]
    pub(crate) nr: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arrival {
    /// It came in, and is nowhere in the agent's own history.
    Got,
    /// In the middle of writing it to the history.
    HalfHistory,
    /// It is in the history, and the turn hasn't begun.
    History,
}

/// The texts may hold `{text}` (the message) and `{id}` (its id).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// A block of text, word by word.
    Text(String),
    /// The beginning of a block that the next `text` finishes. For a crash in the middle of one.
    HalfText(String),
    Think(String),
    Count(Count),
    Tool(Tool),
    /// Claude only: ACP version 1 has no question, use `request` with what the agent in mind sends.
    Question(Question),
    /// Any other question to the client, also one it can't know. Waits for the answer, whatever it is.
    Request { method: String, #[serde(default)] params: Value },
    /// New limits, percent used by window. Claude tells them, Grok only when asked.
    Limits(BTreeMap<String, f64>),
    /// Any line: a text goes out as it is, anything else as JSON.
    Raw(Value),
    Stderr(String),
    WaitMs(u64),
    /// Until this file is in the agent's folder: so the test says when it goes on, and no clock does. Ends by itself after ten minutes.
    WaitFor(String),
    Hang(Hang),
    Crash(Crash),
    /// The turn ends with an error.
    Fail(Fail),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Count {
    #[serde(default = "one")]
    pub from: u64,
    pub to: u64,
    /// So many numbers in one block of text, one per line. Left out: all.
    #[serde(default)]
    pub per_block: Option<u64>,
}
fn one() -> u64 { 1 }

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Tool {
    /// Claude's names in both dialects: `Bash`, `Read`, `Edit`, ...
    pub name: String,
    pub input: Value,
    pub output: String,
    pub failed: bool,
    /// The file it changes.
    pub change: Option<Change>,
    /// Ask first, unless the answer to an earlier one of this name was "always".
    pub ask: bool,
    /// While the approval is open.
    pub while_asked: Vec<Step>,
    /// The approval was a no: these, and then the turn ends. Left out: the turn goes on. (Grok's turn ends at a no by itself.)
    pub if_denied: Vec<Step>,
    pub while_running: Vec<Step>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change { pub path: String, #[serde(default)] pub old: String, pub new: String }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question { pub text: String, pub options: Vec<String>, #[serde(default)] pub several: bool }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hang {
    /// Says nothing more, but still hears a stop.
    Quiet,
    /// Hears nothing at all from the end of the step before it, not even that its input is closed. Ends by itself after ten minutes, so a failed test leaves nothing behind.
    Deaf,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Crash {
    pub code: i32,
    /// Leaves half a line behind.
    pub half_line: bool,
    /// Left out: once per chat, so that the chat can go on when it is resumed.
    pub every_time: bool,
    #[serde(skip)]
    pub(crate) nr: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fail { pub reason: String, #[serde(default)] pub why: Why }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why { Limit, SignIn, #[default] Other }

/// `input` is all that each answer of the model reads, the cached parts included; a turn has one more answer after each tool, and its
/// total counts them all, as with the real ones. `output` and `thinking` are of the whole turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Tokens { pub input: u64, pub output: u64, pub cache_read: u64, pub cache_write: u64, pub thinking: u64 }
impl Default for Tokens { fn default() -> Self { Self { input: 1000, output: 50, cache_read: 700, cache_write: 200, thinking: 10 } } }

impl Script {
    pub fn load(path: Option<&Path>, dialect: Dialect) -> Result<Self> {
        let Some(path) = path else { return Self::parse("{}", dialect) };
        let text = std::fs::read_to_string(path).with_context(|| format!("the script {} can't be read", path.display()))?;
        Self::parse(&text, dialect).with_context(|| format!("the script {}", path.display()))
    }

    pub fn parse(text: &str, dialect: Dialect) -> Result<Self> {
        let mut s: Self = serde_json::from_str(text)?;
        match (dialect, s.busy) {
            (Dialect::Claude, Some(Busy::Refuse)) => bail!("Claude never refuses a message during a turn"),
            (Dialect::Acp, Some(Busy::Join)) => bail!("ACP version 1 can't take a message into a running turn"),
            _ => {}
        }
        if dialect == Dialect::Claude && s.grok { bail!("`grok` is for ACP") }
        if s.models.is_empty() { s.models = vec!["fake-large".into(), "fake-small".into()]; }
        let mut nr = 0;
        for t in &mut s.turns {
            nr += 1;
            t.nr = nr;
            let k = t.tokens;
            if k.cache_read + k.cache_write > k.input || k.thinking > k.output { bail!("the tokens of {:?}: a part is more than the whole", t.when) }
            check(&mut t.steps, dialect, Place::Turn, &mut nr)?;
            check(&mut t.after, dialect, Place::After, &mut nr)?;
        }
        Ok(s)
    }

    pub fn busy(&self, dialect: Dialect) -> Busy {
        self.busy.unwrap_or(match dialect { Dialect::Claude => Busy::Join, Dialect::Acp if self.grok => Busy::Line, Dialect::Acp => Busy::Refuse })
    }

    pub fn turn_for(&self, message: &str) -> Turn {
        self.turns.iter().find(|t| message.contains(&t.when)).cloned().unwrap_or_else(|| Turn { steps: vec![Step::Text("You said: {text}".into())], ..Turn::default() })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Place { Turn, /** While a tool runs or is asked about. */ InTool, After }

fn check(steps: &mut [Step], dialect: Dialect, place: Place, nr: &mut usize) -> Result<()> {
    for s in steps {
        match s {
            Step::Crash(c) => { *nr += 1; c.nr = *nr; }
            Step::Limits(_) | Step::Raw(_) | Step::Stderr(_) | Step::WaitMs(_) | Step::WaitFor(_) | Step::Hang(_) => {}
            _ if place == Place::After => bail!("only limits, raw, stderr, wait_ms, wait_for, hang and crash can come after a turn, not {s:?}"),
            Step::Tool(_) | Step::Question(_) | Step::Request { .. } if place == Place::InTool => bail!("one tool or question at a time: not {s:?} inside a tool"),
            Step::Tool(t) => {
                for part in [&mut t.while_asked, &mut t.while_running] { check(part, dialect, Place::InTool, nr)? }
                check(&mut t.if_denied, dialect, place, nr)?;
            }
            Step::Question(_) if dialect == Dialect::Acp => bail!("ACP version 1 has no question: use `request`"),
            Step::Count(c) if c.per_block == Some(0) => bail!("`per_block` can't be 0"),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_script_is_refused() {
        for (bad, d) in [
            (r#"{"turn":[]}"#, Dialect::Acp), (r#"{"turns":[{"do":[{"txt":"a"}]}]}"#, Dialect::Acp), (r#"{"busy":"join"}"#, Dialect::Acp), (r#"{"busy":"refuse"}"#, Dialect::Claude),
            (r#"{"turns":[{"after":[{"text":"a"}]}]}"#, Dialect::Claude), (r#"{"turns":[{"do":[{"question":{"text":"a","options":[]}}]}]}"#, Dialect::Acp),
            (r#"{"turns":[{"tokens":{"input":1}}]}"#, Dialect::Claude), (r#"{"turns":[{"do":[{"tool":{"name":"A","while_running":[{"tool":{"name":"B"}}]}}]}]}"#, Dialect::Claude),
            (r#"{"turns":[{"do":[{"tool":{"name":"A","ask":true,"while_asked":[{"request":{"method":"x"}}]}}]}]}"#, Dialect::Acp),
        ] { assert!(Script::parse(bad, d).is_err(), "{bad}"); }
    }

    #[test]
    fn the_first_turn_that_fits_plays() {
        let s = Script::parse(r#"{"turns":[{"when":"one","do":[{"wait_ms":1}]},{"when":"","do":[{"wait_ms":2}]}]}"#, Dialect::Claude).unwrap();
        assert!(matches!(s.turn_for("the one").steps[..], [Step::WaitMs(1)]) && matches!(s.turn_for("two").steps[..], [Step::WaitMs(2)]));
        assert!(matches!(&Script::default().turn_for("x").steps[..], [Step::Text(t)] if t == "You said: {text}"));
    }
}
