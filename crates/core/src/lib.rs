//! The shared words of Loafinity. No files, no database, no agent in here: only types, and the few rules that follow from them.
//!
//! - [`event`]: what happens in a chat, the same for every agent.
//! - [`status`]: the state of a chat, worked out from its events and nothing else.
//! - [`command`]: what a screen (window, phone, test program) can ask, and the language between screen and engine.
//! - [`keeper`]: the language between engine and keeper. Has a number, stays tiny.
//! - [`letters`]: which letters are the same for a search.
//! - [`plugin`]: what a plug-in for a kind of agent must offer.
//!
//! The why is in `docs/design.md`.

pub mod command;
pub mod event;
pub mod ids;
pub mod keeper;
pub mod letters;
pub mod plugin;
pub mod status;

/// Milliseconds since 1970, UTC.
pub type Millis = u64;
