//! What the window has with the system: tray, sound, one copy at a time, quitting.
//! Only a beginning: board step 3.11 builds it.

use crate::here::Here;

#[derive(Default)]
pub struct State {}

impl State {
    /// Before anything is drawn. Not for pictures: `here.engine` is `Played` then, and nothing outside the window may happen.
    pub fn frame(&mut self, _ctx: &egui::Context, _here: &mut Here) {}
}
