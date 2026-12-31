//! The window. It only draws what `loaf-view` knows, with the parts of `loaf-look`.
//!
//! [`App`] (`app.rs`) is the frame: the list on the left, a page or the panes on the right (`panes.rs`), and the shortcuts (`keys.rs`). Each screen has a file
//! of its own with what it keeps for itself (`State`), and gets [`Here`] each frame: what is known, a way to tell the engine something, and where to go.
//! `scene.rs` has made-up chats for pictures and tests.

mod app;
mod chat;
mod code;
mod compose;
mod here;
pub mod keys;
mod new_chat;
mod panes;
pub mod scene;
mod search;
mod settings;
pub mod shot;
mod side;
mod system;

pub use app::{App, SCREEN};
pub use here::{Engine, Go, Here, Page, Tab, mark, word};

// For the screens to come. Without this cargo calls them unused; a line goes when its library is used, or turns out not to be needed.
use auto_launch as _;
use dirs as _;
use jiff as _;
#[cfg(target_os = "linux")]
use ksni as _;
use pulldown_cmark as _;
use rfd as _;
use rodio as _;
#[cfg(any(windows, target_os = "macos"))]
use tray_icon as _;
// Of the program.
use tracing_subscriber as _;
use eframe as _;
