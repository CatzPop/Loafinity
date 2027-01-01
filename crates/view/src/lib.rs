//! The connection to the engine and one picture of all that is known, for any screen: nothing in here knows about egui or a look.
//!
//! - [`View`]: for a screen that stays. A thread of its own holds the connection, starts the engine when there is none and comes back after a loss.
//!   The screen gives it commands and takes the last [`Known`]; neither ever waits.
//! - [`Client`]: for a program that asks one thing after the other, as `loaf` does.

mod chat;
mod client;
mod engine;
mod git;
mod known;
mod view;

pub use chat::{OpenChat, Writing};
pub use client::{Client, NoEngine, default_pipe};
pub use engine::Engine;
pub use git::{GitLine, unseen};
pub use known::{Asked, Group, How, Known, Link, List};
pub use view::{Options, View};
