//! The open chat: all that was said and done in it.
//! Only a beginning: board step 3.7 builds it.

use crate::here::*;
use egui::Ui;
use loaf_look::*;
use loaf_core::{command::ChatLine, event::EventBody};
/// What it keeps between two frames.
#[derive(Default)]
pub struct State {}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine) {
        // Found by a search, see `Go::Place`.
        if here.place.is_some_and(|p| p.0 == line.id) { here.arrived(); }
        let Some(open) = here.known.open.get(&line.id) else { return };
        egui::ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            ui.add_space(EDGES);
            column(ui, |ui| {
                if let Some(why) = &open.trouble { notice(ui, why, &[]); }
                for e in open.events.iter() { match &e.body {
                    EventBody::MessageAdded { text, .. } => { you(ui, text); }
                    EventBody::Text { text, .. } => { said(ui, text, false); }
                    EventBody::ToolStarted { title, .. } => { did(ui, title); }
                    _ => {}
                } }
            });
            ui.add_space(EDGES);
        });
    }
}
