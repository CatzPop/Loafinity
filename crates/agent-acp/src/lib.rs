//! Plug-in for every agent that speaks ACP version 1 (<https://agentclientprotocol.com>), with the extras of Grok Build.
//!
//! - `acp`: the plug-in: what is going on in this run, and what each line means for it.
//! - `words`: ACP's own shapes (tools, settings, forms) turned into the common ones. Keeps no state.
//! - `grok`: everything only Grok Build does. Another agent never gets into it.
//!
//! What the engine should know:
//! - It gives [`EventBody::AskAnswered`](loaf_core::event::EventBody::AskAnswered) when the answer passes in the log, and of a message only
//!   `TakenUp` and `Answered`: the other states are the engine's.
//! - What the agent can do is known when the first `Out::Abilities` comes; `history()` says `None` before that.
//! - Permissions an agent can only take at its start, and folders, are refused in a running chat: start the agent again.
//!
//! **Version 2 of ACP** (a preview, looked at on 2026-12-26) has the message key we miss: `session/prompt` takes an `idempotencyKey`, and
//! an agent that knows it doesn't run the message again. Our message id belongs in it, in `Acp::prompt`, the one place that writes a prompt.

mod acp;
mod grok;
mod words;

pub use acp::Acp;
