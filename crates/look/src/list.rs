//! The list of chats on the left, and every other list of lines to pick from.

use crate::{controls::{self, Kind}, marks::{MARK, Mark, live}, motion::touch, theme::*};
use egui::{Rect, Response, RichText, Sense, Ui, WidgetInfo, WidgetType, pos2, vec2};

/// Left and right of what is in a line.
const SIDES: f32 = 12.0;

/// A line of the list. In a list that changes, put `ui.push_id(..)` with the chat around it, so what the mouse does stays with its line.
#[derive(Clone, Copy, Debug, Default)]
pub struct Row<'a> {
    pub mark: Option<Mark>,
    pub name: &'a str,
    /// Its first letter is shown, all of it under the mouse. May be empty.
    pub agent: &'a str,
    /// On the right in the colour of the state: a time, or the word of the state.
    pub right: &'a str,
    /// It's the one that is open.
    pub open: bool,
    /// Everything is paused.
    pub still: bool,
    /// When it came in this state, for a short jump of the mark at the change.
    pub since: Option<f64>,
}

impl Row<'_> {
    pub const HEIGHT: f32 = 33.0;

    pub fn show(self, ui: &mut Ui) -> Response {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), Self::HEIGHT), Sense::click());
        r.widget_info(|| {
            let mut words = vec![self.name, self.agent, self.right];
            if let Some(mark) = self.mark && mark.word() != self.right { words.insert(1, mark.word()); }
            words.retain(|w| !w.is_empty());
            WidgetInfo::selected(WidgetType::SelectableLabel, true, self.open, words.join(", "))
        });
        if !ui.is_rect_visible(rect) { return r; }

        let touch = touch(ui, &r);
        let back = if self.open { OPEN } else { HOVER.gamma_multiply(touch.hover) };
        ui.painter().rect_filled(rect, 6.0, back);
        if touch.focus { controls::focus_ring(ui, rect.shrink(4.0), 4); }

        let (mut left, mut right, y) = (rect.left() + SIDES, rect.right() - SIDES, rect.top() + 6.0);
        if let Some(mark) = self.mark {
            live(ui, mark, pos2(left + MARK / 2.0, rect.center().y), self.still, self.since);
            left += MARK + GAP;
        }
        if !self.right.is_empty() {
            let words = one_line(ui, text(self.right).color(self.mark.map_or(SIDE, Mark::text_colour)), rect.width() / 2.0);
            let width = words.size().x;
            ui.painter().galley(pos2(right - width, y), words, TEXT);
            right -= if self.mark.is_some() { width.max(36.0) } else { width } + GAP;
        }
        if let Some(letter) = self.agent.chars().next() {
            let letter = one_line(ui, side(letter), 20.0);
            let place = Rect::from_min_max(pos2(right - 12.0, y), pos2(right, y + 21.0));
            ui.painter().galley(pos2(place.center().x - letter.size().x / 2.0, y), letter, TEXT);
            ui.interact(place, r.id.with("agent"), Sense::hover()).on_hover_text(text(self.agent));
            right -= 12.0 + GAP;
        }
        let name = one_line(ui, text(self.name), right - left);
        ui.painter().galley(pos2(left, y), name, TEXT);
        r
    }
}

/// Under a line whose chat waits for the user: what it wants, and a button. Gives back the button's.
pub fn row_ask(ui: &mut Ui, wants: RichText, button: &str) -> Response {
    let size = controls::button_size(ui, Kind::Small, button);
    let (rect, all) = ui.allocate_exact_size(vec2(ui.available_width(), 5.0 + size.y + 8.0), Sense::hover());
    let place = Rect::from_min_size(pos2(rect.right() - SIDES - size.x, rect.top() + 5.0), size);
    let left = rect.left() + SIDES + MARK + GAP;
    let wants = one_line(ui, wants, place.left() - GAP - left);
    ui.painter().galley(pos2(left, place.center().y - wants.size().y / 2.0), wants, TEXT);
    controls::button_at(ui, all.id.with("button"), place, Kind::Small, button)
}

/// The name of a project above its chats, with a word on the right.
pub fn heading(ui: &mut Ui, name: &str, right: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    let right = one_line(ui, side(right), rect.width() / 2.0);
    let (from, to, y) = (rect.left() + SIDES, rect.right() - SIDES - right.size().x, rect.top() + 15.0);
    let name = one_line(ui, side(name), to - GAP - from);
    ui.painter().galley(pos2(from, y), name, TEXT);
    ui.painter().galley(pos2(to, y), right, TEXT);
    if r.has_focus() { controls::focus_ring(ui, rect.shrink2(vec2(4.0, 6.0)), 4); }
    r
}

/// Above the chats that wait for the user; without any it says so.
pub fn your_turn(ui: &mut Ui, any: bool) -> Response {
    let words = if any { text(Mark::YourTurn.word()).color(AMBER) } else { side("Nothing waits for you") };
    egui::Frame::new().inner_margin(egui::Margin::symmetric(SIDES as i8, 6)).show(ui, |ui| ui.add(egui::Label::new(words).truncate())).inner
}

/// How much of a limit is used, 0 to 1, with its name above it.
pub fn limit(ui: &mut Ui, name: &str, used: f32) {
    let width = ui.available_width();
    let (rect, r) = ui.allocate_exact_size(vec2(width, 27.0), Sense::hover());
    let part = format!("{:.0}%", used * 100.0);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, format!("{name}, {part}")));
    let part = one_line(ui, side(part), width);
    let to = rect.right() - part.size().x;
    let name = one_line(ui, side(name), to - GAP - rect.left());
    ui.painter().galley(rect.min, name, TEXT);
    ui.painter().galley(pos2(to, rect.top()), part, TEXT);
    crate::bar(ui, width, used, SIDE);
}
