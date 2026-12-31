//! Code with the lines that changed.

use crate::theme::*;
use egui::{Color32, Rect, Sense, Ui, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change { Same, Added, Removed }

/// How high a line of code is, for drawing only those on screen.
pub const CODE_LINE: f32 = SMALL * 1.65;

/// Lines below each other, each with its sign in front: colour is never the only one. As wide as the widest, so put a scroll area around it.
pub fn code<'a>(ui: &mut Ui, lines: impl IntoIterator<Item = (Change, &'a str)>) {
    const SIDES: f32 = 20.0;
    let lines: Vec<_> = lines.into_iter().map(|(change, line)| {
        let sign = match change { Change::Same => ' ', Change::Added => '+', Change::Removed => '-' };
        (change, one_line(ui, mono_small(format!("{sign}{line}")), f32::INFINITY))
    }).collect();
    let width = lines.iter().map(|(_, l)| l.size().x + 2.0 * SIDES).fold(ui.available_width(), f32::max);
    let (all, _) = ui.allocate_exact_size(vec2(width, CODE_LINE * lines.len() as f32), Sense::hover());
    for (n, (change, line)) in lines.into_iter().enumerate() {
        let rect = Rect::from_min_size(all.min + vec2(0.0, CODE_LINE * n as f32), vec2(width, CODE_LINE));
        if !ui.is_rect_visible(rect) {
            // Each line keeps its id while scrolling, so what is selected stays selected.
            ui.skip_ahead_auto_ids(1);
            continue;
        }
        let back = match change { Change::Same => Color32::TRANSPARENT, Change::Added => ADDED, Change::Removed => REMOVED };
        ui.painter().rect_filled(rect, 0.0, back);
        set(ui, rect.min + vec2(SIDES, (CODE_LINE - line.size().y) / 2.0), line);
    }
}
