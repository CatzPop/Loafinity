//! Holds one running agent and writes down every line, so a chat outlives the engine.
//!
//! The program `loaf-keeper` is [`run`]. The engine uses the rest: [`place`] and [`start`] to start a keeper, and [`log::Reader`]
//! for the log of one that is gone. While a keeper lives, the engine talks with it in the language of [`loaf_core::keeper`].
//!
//! With a full disk the first record can come late: until then there is no `Started`, and what is to be delivered is refused. Whoever has read
//! `Started` can send.
//!
//! What the agents of an engine share, so that together they leave enough of the PC to the user, is in [`Together`].
//!
//! After its agent has ended, a keeper stays a few seconds for an engine that is reading, and then goes. So when nobody answers
//! on its pipe, everything there is to know is in the log. A log without [`Said::Ended`](loaf_core::keeper::Said) at the end means that
//! the keeper itself was ended.

pub mod log;
mod programs;
mod run;
mod start;
mod together;

// What each system does its own way.
#[cfg_attr(windows, path = "windows/job.rs")]
#[cfg_attr(unix, path = "unix/job.rs")]
mod job;
#[cfg_attr(windows, path = "windows/launch.rs")]
#[cfg_attr(unix, path = "unix/launch.rs")]
mod launch;
#[cfg(unix)]
#[path = "unix/login.rs"]
mod login;
#[cfg_attr(windows, path = "windows/procs.rs")]
#[cfg_attr(unix, path = "unix/procs.rs")]
mod procs;
#[cfg_attr(windows, path = "windows/spawn.rs")]
#[cfg_attr(unix, path = "unix/spawn.rs")]
mod spawn;

pub use job::hold_all_for_a_test;
#[cfg(unix)]
pub use launch::free_engine;
#[cfg(unix)]
pub use login::{login_path, stop_login_path};
pub use programs::left_running;
pub use run::{find, run};
pub use start::{Program, Started, make_folder, place, start, why_not_started, write_spec};
pub use together::{Together, usual_memory};

/// `None`: on Windows every program is told the whole PATH of the user.
#[cfg(windows)]
pub fn login_path() -> std::io::Result<Option<String>> { Ok(None) }
#[cfg(windows)]
pub fn stop_login_path() {}
