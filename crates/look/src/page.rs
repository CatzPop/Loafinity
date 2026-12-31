//! Lines: between the parts of the window, and of a page with one thing below another.

use crate::theme::*;
use egui::{Align, Layout, Rect, Ui, UiBuilder, pos2, vec2};

/// Between two parts beside each other: at the left of the one, or at the right of the other.
pub fn edge(ui: &Ui, x: f32, y: egui::Rangef) { ui.painter().vline(x, y, thin(LINE)); }

/// Above something on a page.
pub fn rule(ui: &mut Ui) {
    let at = ui.cursor().min;
    ui.painter().hline(at.x..=at.x + ui.available_width(), at.y + 0.5, thin(LINE));
    ui.add_space(12.0);
}

/// A line of a page: what it is on the left, on as many lines as it needs, and what can be done on the right, in the middle. `right` is laid out from
/// the right.
pub fn line<R>(ui: &mut Ui, id: impl std::hash::Hash, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui) -> R) -> R {
    rule(ui);
    let id = ui.id().with(id);
    // As they were in the frame before: the left gets what the right leaves, and each stands in the middle.
    let (size, left_high) = ui.data(|d| d.get_temp::<(egui::Vec2, f32)>(id)).unwrap_or((vec2(120.0, 0.0), f32::INFINITY));
    let all = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 0.0));
    let place = Rect::from_min_size(all.min + vec2(0.0, (size.y - left_high).max(0.0) / 2.0), vec2((all.width() - size.x - 20.0).max(60.0), f32::INFINITY));
    let high = ui.scope_builder(UiBuilder::new().id_salt(id).max_rect(place).layout(Layout::top_down(Align::Min)), left).response.rect.height();
    let whole = high.max(size.y);
    ui.advance_cursor_after_rect(Rect::from_min_size(all.min, vec2(all.width(), whole)));
    // Without a height of its own, so it is as high as what is in it: with one it never got lower again.
    let place = Rect::from_min_size(pos2(all.left(), all.top() + (whole - size.y) / 2.0), vec2(all.width(), 0.0));
    let mut r = ui.new_child(UiBuilder::new().id_salt((id, "right")).max_rect(place).layout(Layout::right_to_left(Align::Center)));
    let out = right(&mut r);
    let now = (r.min_rect().size(), high);
    if now != (size, left_high) { ui.data_mut(|d| d.insert_temp(id, now)); ui.ctx().request_discard("a line has another height"); ui.ctx().request_repaint(); }
    ui.add_space(12.0);
    out
}
