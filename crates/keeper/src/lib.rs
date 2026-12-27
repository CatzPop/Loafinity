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

mod job;
pub mod log;
mod programs;
mod run;
mod spawn;
mod start;

pub use job::{Together, hold_all_for_a_test, usual_memory};
pub use programs::left_running;
pub use run::run;
pub use start::{Program, Started, place, start, why_not_started};
