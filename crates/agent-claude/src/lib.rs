//! Plug-in for Claude Code, spoken to over JSON lines (`claude -p` with `stream-json` both ways).
//!
//! - `claude`: the plug-in: what is going on in this run, and what each line means for it.
//! - `words`: Claude's own shapes (tools, permissions, limits, dates) turned into the common ones. Keeps no state.
//! - `history`: whether a message is in Claude's own history file.
//!
//! What the engine should know:
//! - It gives [`EventBody::AskAnswered`](loaf_core::event::EventBody::AskAnswered) when the answer passes in the log, and of a message only
//!   `TakenUp`, `Answered`, and `Unclear` when Claude dropped it unread. The other states are the engine's.
//! - A turn that ends while work goes on in the background ends with `Need::Waiting`. When that work is over and Claude starts no turn for
//!   it, a second `TurnEnded` without that need comes.
//! - Wake-ups Claude planned for itself (`ScheduleWakeup`, `CronCreate`) are not told: no line says when one is over.
//! - Folders are refused in a running chat: start the agent again.
//!
//! What the lines look like was seen live with 2.1.354 (`docs/agents.md`). What was not seen there comes from the types of Anthropic's
//! Agent SDK 0.3.358: questions, "send now", changing effort and permissions, background work, subagents.

mod claude;
mod history;
mod words;

pub use claude::Claude;
