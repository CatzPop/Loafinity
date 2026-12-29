//! Plug-in for every agent that speaks ACP version 1 (<https://agentclientprotocol.com>), with the extras of Grok Build.
//!
//! - `acp`: the plug-in: what is going on in this run, and what each line means for it.
//! - `words`: ACP's own shapes (tools, settings, forms) turned into the common ones. Keeps no state.
//! - `grok`: everything only Grok Build does. Another agent never gets into it.
//!
//! What the engine should know:
//! - It gives [`EventBody::AskAnswered`](loaf_core::event::EventBody::AskAnswered) when the answer passes in the log, and of a message only
//!   `TakenUp`, `Answered` (after the end of the turn), and `Unclear` when the agent gave it back unread. The other states are the engine's.
//!   Claude's plug-in does the same; `tests/like_claude.rs` holds the live recordings of both side by side.
//! - One difference stays: after a "no" Claude goes on, and Grok ends its turn (`TurnEnd::Stopped`).
//! - A message that came back unread (`Unclear`) can go again in the same run: compose it again once that event is there, and it gets a line
//!   id of its own, so the keeper passes it on.
//! - Text outside a turn is saved when the next thing happens that isn't more of it. Until then it is only `Live`, so a screen that comes
//!   later needs the unfinished block from the engine, as in a turn.
//! - `AskLimits` that fails gives a notice in the chat each time. Grok is also asked by the plug-in itself, when it is ready and after each turn; that says
//!   nothing when it fails.
//! - Grok begins a turn by itself when its work in the background is over. No message of ours belongs to it, and one sent meanwhile waits.
//! - Grok asks about the tools of a helper in our session, so those are shown; of its other tools nothing. A helper of a helper asks in its own: that
//!   question comes without a `tool`.
//! - What the agent can do is known when the first `Out::Abilities` comes; `history()` says `None` before that.
//! - Permissions an agent can only take at its start, and folders, are refused in a running chat: start the agent again.
//!
//! Left out, because the common events have no place for it yet: the agent's plan (its to-do list, `plan`), and the money in `usage_update`.
//!
//! Never seen live: Grok's finished plan and the forms of its MCP servers (`grok`; shapes and words are from its public source, commit 2bdd1d6),
//! how Grok takes our offer to answer forms (`elicitation`), a refused "send now", and a stop during a turn Grok began by itself.
//! Four such turns were seen: each got one `turn_completed`, before `queue/changed` said that nothing runs. Were one to come only after the next had
//! begun, it would end that one too early: its name (`task-completed-…`) isn't that of the turn (`remote-turn-…`).
//!
//! **Version 2 of ACP** (a preview, looked at on 2026-12-26) has the message key we miss: `session/prompt` takes an `idempotencyKey`, and
//! an agent that knows it doesn't run the message again. Our message id belongs in it, in `Acp::prompt`, the one place that writes a prompt.

mod acp;
mod grok;
mod words;

pub use acp::Acp;
