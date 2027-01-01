//! What is said and done in a chat.

use crate::{controls::{self, Kind, link}, marks::Mark, motion::*, theme::*};
use egui::{Align, Color32, CornerRadius, Frame, Label, Layout, Margin, Rect, Response, Sense, Shape, Ui, UiBuilder, WidgetInfo, WidgetType, pos2, vec2};

/// The column a chat's messages stand in: in the middle, not too wide to read, with [`MESSAGE_GAP`] between them.
pub fn column<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    let width = (ui.available_width() - 2.0 * EDGES).clamp(0.0, COLUMN);
    let side = (ui.available_width() - width) / 2.0;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        ui.add_space(side);
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = vec2(GAP, MESSAGE_GAP);
            add(ui)
        }).inner
    }).inner
}

/// Parts beside each other, in the middle of the line; on more lines when they don't fit.
pub fn across<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.horizontal_wrapped(|ui| { ui.spacing_mut().item_spacing = vec2(GAP, 6.0); add(ui) }).inner
}

/// What the agent says. `writing`: a caret stands behind it, as more is coming.
pub fn said(ui: &mut Ui, words: &str, writing: bool) -> Response {
    let galley = wrapped(ui, text(words), ui.available_width());
    let r = ui.add(Label::new(galley.clone()));
    if writing && let Some(last) = galley.rows.last() {
        caret(ui, r.rect.min + vec2(last.rect().right() + 4.0, last.rect().top() + 3.0));
    }
    r
}

/// Stands behind words while more is coming.
pub fn caret(ui: &Ui, at: egui::Pos2) {
    const BLINK: f64 = 0.9;
    let place = Rect::from_min_size(at, vec2(7.0, 15.0));
    if !ui.is_rect_visible(place) { return; }
    let part = if less_movement(ui.ctx()) { 0.0 } else { turn(now(ui), BLINK) };
    ui.painter().rect_filled(place, 0.0, BLUE.gamma_multiply(if part < 0.5 { 1.0 } else { 0.5 }));
    if !less_movement(ui.ctx()) { again_in(ui, f64::from(if part < 0.5 { 0.5 - part } else { 1.0 - part }) * BLINK); }
}

/// What the user said.
pub fn you(ui: &mut Ui, words: &str) -> Response {
    let words = wrapped(ui, text(words), widest(ui));
    let place = bubble(ui, words.size(), Some(YOU), 0.0);
    set(ui, place.min, words)
}

/// What the user said while the agent works, to go out after this turn. Gives back "Take back".
pub fn later(ui: &mut Ui, words: &str) -> Response {
    const WHEN: &str = "Goes out after this turn";
    const TAKE_BACK: &str = "Take back";
    let words = wrapped(ui, text(words), widest(ui) - 2.0);
    let under = [WHEN, TAKE_BACK].map(|w| one_line(ui, side(w), f32::INFINITY).size().x).iter().sum::<f32>() + GAP;
    let place = bubble(ui, vec2(words.size().x.max(under), words.size().y + NORMAL * LINES), None, 1.0);
    let below = Rect::from_min_max(place.min + vec2(0.0, words.size().y), place.max);
    set(ui, place.min, words);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(below).layout(Layout::left_to_right(Align::Center)));
    ui.spacing_mut().item_spacing.x = GAP;
    ui.label(side(WHEN));
    link(&mut ui, TAKE_BACK, false)
}

/// How wide the words of a bubble become: it never goes all the way.
fn widest(ui: &Ui) -> f32 { ui.available_width() * 0.8 - 28.0 }

/// A bubble on the right around something of this size; `edge` is dashed. Gives the place for what is in it.
fn bubble(ui: &mut Ui, inside: egui::Vec2, back: Option<Color32>, edge: f32) -> Rect {
    let around = vec2(14.0 + edge, 9.0 + edge);
    let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), inside.y + 2.0 * around.y), Sense::hover());
    let rect = Rect::from_min_max(pos2(line.right() - inside.x - 2.0 * around.x, line.top()), line.max);
    if let Some(back) = back { ui.painter().rect_filled(rect, 10.0, back); }
    if edge > 0.0 { ui.painter().extend(dashes(rect.shrink(edge / 2.0), 10.0)); }
    rect.shrink2(around)
}

/// A dashed line around `rect`.
fn dashes(rect: Rect, corner: f32) -> Vec<Shape> {
    let mut path = Vec::new();
    egui::epaint::tessellator::path::rounded_rectangle(&mut path, rect, CornerRadius::same(corner as u8).into());
    path.extend(path.first().copied());
    Shape::dashed_line(&path, thin(EDGE), 3.0, 2.0)
}

/// Steps the agent took, folded into one grey line. A click opens or closes them.
pub fn did(ui: &mut Ui, words: &str) -> Response {
    let galley = wrapped(ui, side(words).color(Color32::PLACEHOLDER).line_height(Some(DID)), ui.available_width());
    let (rect, r) = ui.allocate_exact_size(galley.size(), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, words));
    let touch = touch(ui, &r);
    // The letters stand at the top of a line that is higher than normal text.
    ui.painter().galley(rect.min + vec2(0.0, (DID - NORMAL * LINES) / 2.0), galley, if touch.hover > 0.0 { TEXT } else { SIDE });
    if touch.focus { controls::focus_ring(ui, rect, 2); }
    r
}
const DID: f32 = 24.5;

/// How far something is, 0 to 1.
pub fn bar(ui: &mut Ui, width: f32, part: f32, colour: Color32) -> Response {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 3.0), Sense::hover());
    let part = if part.is_finite() { part.clamp(0.0, 1.0) } else { 0.0 };
    let shown = ui.ctx().animate_value_with_time(r.id.with("part"), part, if less_movement(ui.ctx()) { 0.0 } else { 0.35 });
    ui.painter().rect_filled(rect, 2.0, EDGE);
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(width * shown, 3.0)), 2.0, colour);
    r
}

/// What the agent is doing now and how far it is, such as "ran 12 of 61 tests".
pub fn doing(ui: &mut Ui, words: &str, part: f32) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        did(ui, words);
        ui.add_space(4.0);
        bar(ui, 240.0, part, BLUE);
    });
}

/// "2 files changed", "+61 −4", and "Show", which is given back.
pub fn files(ui: &mut Ui, words: &str, lines: &str) -> Response {
    across(ui, |ui| { ui.label(text(words)); ui.label(side(lines)); link(ui, "Show", false) })
}

/// The agent asks something. `command`: what it wants to run. `add`: the answers, with 12 points between two parts below each other.
pub fn question<R>(ui: &mut Ui, asks: &str, command: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    boxed(AMBER.gamma_multiply(0.38), 14).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut words = egui::text::LayoutJob::default();
        for part in [text(format!("{}.", Mark::YourTurn.word())).color(AMBER), text(format!(" {asks}"))] {
            part.append_to(&mut words, ui.style(), egui::FontSelection::Default, Align::Min);
        }
        ui.add(Label::new(words).wrap());
        if let Some(command) = command { ui.add(Label::new(mono(command)).wrap()); }
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.y = 12.0;
        add(ui)
    }).inner
}

fn boxed(edge: Color32, high: i8) -> Frame { Frame::new().stroke(thin(edge)).corner_radius(8).inner_margin(Margin::symmetric(16, high)) }

/// Something the user should know, with at most a few buttons on the right: "Stopped when the PC restarted." and "Continue". Gives the one that is clicked.
/// It often comes where the user just clicked, so the second half of a double click is no answer: for a moment a click on that same spot counts for nothing.
pub fn notice(ui: &mut Ui, words: &str, buttons: &[(Kind, &str)]) -> Option<usize> {
    boxed(EDGE, 12).show(ui, |ui| {
        let sizes: Vec<_> = buttons.iter().map(|(kind, b)| controls::button_size(ui, *kind, b)).collect();
        let taken: f32 = sizes.iter().map(|s| s.x + GAP).sum();
        let words = wrapped(ui, text(words), ui.available_width() - taken);
        let high = sizes.iter().map(|s| s.y).fold(words.size().y, f32::max);
        let (rect, all) = ui.allocate_exact_size(vec2(ui.available_width(), high), Sense::hover());
        set(ui, pos2(rect.left(), rect.center().y - words.size().y / 2.0), words);
        let (id, frame, at) = (all.id.with("came"), ui.ctx().cumulative_frame_nr(), ui.input(|i| i.pointer.interact_pos()));
        let mut came = ui.data(|d| d.get_temp::<Came>(id)).filter(|c| c.frame + 1 >= frame).unwrap_or(Came { time: now(ui), frame, at });
        came.frame = frame;
        ui.data_mut(|d| d.insert_temp(id, came));
        let too_soon = now(ui) - came.time < UNREAD && came.at.zip(at).is_some_and(|(a, b)| a.distance(b) < 8.0);
        let mut x = rect.right() - taken + GAP;
        let mut clicked = None;
        for (n, ((kind, b), size)) in buttons.iter().zip(sizes).enumerate() {
            let place = Rect::from_min_size(pos2(x, rect.center().y - size.y / 2.0), size);
            if controls::button_at(ui, all.id.with(n), place, *kind, b).clicked() && !too_soon { clicked = Some(n); }
            x += size.x + GAP;
        }
        clicked
    }).inner
}
/// Longer than the slowest double click Windows lets one set, 0.9 seconds.
const UNREAD: f64 = 1.0;
/// When a [`notice`] came, the last frame it was there, and where the mouse was when it came.
#[derive(Clone, Copy)]
struct Came { time: f64, frame: u64, at: Option<egui::Pos2> }
