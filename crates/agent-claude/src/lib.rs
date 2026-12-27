//! Plug-in for Claude Code, spoken to over JSON lines (`claude -p` with `stream-json` both ways).
//!
//! - `claude`: the plug-in: what is going on in this run, and what each line means for it.
//! - `words`: Claude's own shapes (tools, permissions, limits, dates) turned into the common ones. Keeps no state.
//! - `history`: whether a message is in Claude's own history file.
//!
//! What the engine should know:
//! - It gives [`EventBody::AskAnswered`](loaf_core::event::EventBody::AskAnswered) when the answer passes in the log, and of a message only
//!   `TakenUp`, `Answered`, and `Unclear` when Claude dropped it unread. The other states are the engine's.
//! - A turn that ends while work goes on in the background ends with `Need::Waiting`, also one that was stopped or failed. When that work is
//!   over and Claude starts no turn for it, a second `TurnEnded` with the same end and without that need comes.
//! - A message Claude dropped unread (`Unclear`) can go again in the same run: compose it again once that event is there, and it gets a line
//!   id of its own, so the keeper passes it on.
//! - Ask `arrived` of the plug-in that played the log of the run the message was sent in. It knows when that run began, so messages an
//!   earlier crash left in Claude's line don't count. Any other plug-in says "can't tell" more often, never a wrong "no".
//! - Claude's folder can be moved with `CLAUDE_CONFIG_DIR`. The plug-in sees only `RunSpec::agent.env`, so when the engine's own environment
//!   has that name, copy it in there when making the `RunSpec`. Else the history file is looked for in the wrong place.
//! - Wake-ups Claude planned for itself (`ScheduleWakeup`, `CronCreate`) are not told: no line says when one is over.
//! - Folders are refused in a running chat: start the agent again.
//!
//! What the lines look like was seen live with 2.1.354 (`docs/agents.md`). What was not seen there comes from the types of Anthropic's
//! Agent SDK 0.3.358: questions, "send now", changing effort and permissions, background work, subagents and
//! helpers of theirs. Also not seen: the same message sent again in the same run after Claude dropped it (after a resume it was run again).

mod claude;
mod history;
mod words;

pub use claude::Claude;
