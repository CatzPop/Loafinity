//! The list of chats on the left.
//! Only a beginning: board step 3.6 builds it.

use crate::here::*;
use egui::Ui;
use loaf_look::*;

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        egui::Frame::new().inner_margin(LIST_MARGIN).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(strong("Loafinity"));
                if here.first { return; }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(12.0);
                    for (words, page) in [("New chat", Page::NewChat), ("Search", Page::Search), ("Settings", Page::Settings)] {
                        if link(ui, words, here.page == page).clicked() { here.go(Go::Page(page)); }
                    }
                });
            });
            ui.add_space(10.0);
            if here.first { ui.label(side("Your chats will be listed here.")); return; }
            let list = here.known.list.clone();
            egui::ScrollArea::vertical().show(ui, |ui| for c in list.your_turn.iter().chain(list.projects.iter().flat_map(|g| &g.chats)) {
                let clicked = ui.push_id(c.id, |ui| Row { mark: Some(mark(c)), name: &c.title, agent: here.agent(c), right: word(c), open: here.open == Some(c.id), still: c.paused, since: None }.show(ui).clicked()).inner;
                if clicked { here.go(Go::Chat(c.id)); }
            });
        });
    }
}
