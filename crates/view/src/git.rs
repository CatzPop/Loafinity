//! The git line of a project. Nothing looks yet: that is step 3.12 of `BOARD.md`, and all of it fits in this file.

use crate::Known;
use loaf_core::ids::ProjectId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GitLine { pub changed: u32, pub to_push: u32, pub to_pull: u32 }

/// Tells the view of a line; `None` takes it away.
pub(crate) type Tell = Box<dyn Fn(ProjectId, Option<GitLine>) + Send>;

pub(crate) struct Git { _tell: Tell }

impl Git {
    pub fn new(tell: Tell) -> Self { Self { _tell: tell } }
    /// Called on the view's thread each time a chat, a project or a setting of the screen changed. It must not wait: git gets a thread of its own.
    pub fn look(&mut self, _known: &Known) {}
}
