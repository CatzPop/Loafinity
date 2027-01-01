//! What the user clicks and types in.

use crate::{motion::{pressed, touch}, theme::*};
use egui::{Color32, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers, Popup, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextBuffer, TextEdit, Ui, Vec2, WidgetInfo, WidgetType, pos2, vec2};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// What most people will want here: light, at most one in a group.
    Main,
    Normal,
    /// In a line of a list and under a box.
    Small,
}

fn label(kind: Kind, words: &str) -> egui::RichText {
    match kind { Kind::Main => text(words).color(BUTTON_TEXT), Kind::Normal => text(words), Kind::Small => small(words) }
}

pub fn button_size(ui: &Ui, kind: Kind, words: &str) -> Vec2 {
    let around = if kind == Kind::Small { vec2(22.0, 6.0) } else { vec2(32.0, 14.0) };
    one_line(ui, label(kind, words), f32::INFINITY).size() + around
}

pub fn button(ui: &mut Ui, kind: Kind, words: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(button_size(ui, kind, words), Sense::click());
    paint_button(ui, rect, r, kind, words)
}

/// A button in a place that is already kept free.
/// The last click of the mouse: when and where. `again`: one came on that same spot just after it, and that one is not kept, so who goes on clicking is heard.
#[derive(Clone, Copy)]
struct Clicked { time: f64, at: egui::Pos2, again: Option<f64> }
fn clicked_id() -> Id { Id::new("the last click") }

/// Keeps the last click for [`clicked_again`], also one on something that is gone in the next frame.
pub(crate) fn watch_clicks(ctx: &egui::Context) {
    // Longer than the slowest double click Windows lets one set, 0.9 seconds.
    const SOON: f64 = 1.0;
    ctx.on_begin_pass("clicks", std::sync::Arc::new(|ctx| {
        let Some((time, at)) = ctx.input(|i| i.pointer.primary_clicked().then(|| i.pointer.interact_pos().map(|p| (i.time, p))).flatten()) else { return };
        let last = ctx.data(|d| d.get_temp::<Clicked>(clicked_id()));
        // A frame can be drawn twice.
        if last.is_some_and(|l| l.time == time) { return; }
        let now = match last {
            Some(l) if time - l.time < SOON && l.at.distance(at) < 8.0 => Clicked { again: Some(time), ..l },
            _ => Clicked { time, at, again: None },
        };
        ctx.data_mut(|d| d.insert_temp(clicked_id(), now));
    }));
}

/// Whether the click of this frame is the second half of a double click: the mouse clicked on that same spot just before. Never true for a key.
pub(crate) fn clicked_again(ui: &Ui) -> bool {
    let now = ui.input(|i| i.pointer.primary_clicked().then_some(i.time));
    now.is_some() && ui.data(|d| d.get_temp::<Clicked>(clicked_id())).is_some_and(|c| c.again == now)
}

pub(crate) fn button_at(ui: &Ui, id: Id, rect: Rect, kind: Kind, words: &str) -> Response {
    paint_button(ui, rect, ui.interact(rect, id, Sense::click()), kind, words)
}

fn paint_button(ui: &Ui, rect: Rect, r: Response, kind: Kind, words: &str) -> Response {
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), words));
    if !ui.is_rect_visible(rect) { return r; }
    let touch = touch(ui, &r);
    let (back, edge) = match kind {
        Kind::Main => { let c = brighter(BUTTON, 1.0 + 0.12 * touch.hover); (c, c) }
        _ => (Color32::TRANSPARENT, EDGE.lerp_to_gamma(SIDE, touch.hover)),
    };
    let words = one_line(ui, label(kind, words), f32::INFINITY);
    let at = rect.center() - words.size() / 2.0;
    let mut shapes = vec![
        egui::epaint::RectShape::new(rect, 6.0, back, thin(edge), StrokeKind::Inside).into(),
        Shape::galley(at, words, TEXT),
    ];
    for s in &mut shapes { if touch.press > 0.0 { s.transform(pressed(rect, touch.press)); } }
    ui.painter().extend(shapes);
    if touch.focus { focus_ring(ui, rect, 6); }
    r
}

fn brighter(c: Color32, by: f32) -> Color32 {
    let [r, g, b, _] = c.to_array().map(|n| (f32::from(n) * by).round().min(255.0) as u8);
    Color32::from_rgb(r, g, b)
}

/// Around what the keyboard is at.
pub(crate) fn focus_ring(ui: &Ui, rect: Rect, corner: u8) {
    ui.painter().rect_stroke(rect.expand(2.0), corner + 2, Stroke::new(1.5_f32, TEXT), StrokeKind::Outside);
}

/// Words to click on: grey, and white under the mouse or while it's `on`.
pub fn link(ui: &mut Ui, words: &str, on: bool) -> Response {
    let galley = one_line(ui, text(words).color(Color32::PLACEHOLDER), f32::INFINITY);
    let (rect, r) = ui.allocate_exact_size(galley.size(), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), on, words));
    let touch = touch(ui, &r);
    ui.painter().galley(rect.min, galley, if on || touch.hover > 0.0 { TEXT } else { SIDE });
    if touch.focus { focus_ring(ui, rect, 2); }
    r
}

/// One out of a few: shows the chosen one, a click opens the list. `changed()` when another is chosen. `id` must be its own within `ui`.
pub fn choice(ui: &mut Ui, id: impl std::hash::Hash, options: &[&str], chosen: &mut usize) -> Response {
    const ARROW: f32 = 16.0;
    // As wide as its widest, so nothing beside it moves when another is chosen.
    let widest = options.iter().map(|o| one_line(ui, side(*o), f32::INFINITY).size().x).fold(0.0, f32::max);
    let (_, rect) = ui.allocate_space(vec2(4.0 + widest + 4.0 + ARROW, NORMAL * LINES));
    let mut r = ui.interact(rect, ui.id().with(id), Sense::click());
    let now = options.get(*chosen).copied().unwrap_or_default();
    r.widget_info(|| { let mut i = WidgetInfo::labeled(WidgetType::ComboBox, ui.is_enabled(), now); i.current_text_value = Some(now.into()); i });

    let touch = touch(ui, &r);
    let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&r));
    let colour = if touch.hover > 0.0 || open { TEXT } else { SIDE };
    let words = one_line(ui, text(now).color(colour), f32::INFINITY);
    ui.painter().galley(rect.min + vec2(4.0, 0.0), words, TEXT);
    let tip = pos2(rect.right() - ARROW / 2.0, rect.center().y + 1.5);
    ui.painter().line(vec![tip + vec2(-4.0, -4.0), tip, tip + vec2(4.0, -4.0)], Stroke::new(1.5_f32, colour));
    if touch.focus { focus_ring(ui, rect, 2); }

    let picked = Popup::menu(&r).gap(4.0).frame(list_frame()).show(|ui| choices(ui, options, *chosen)).and_then(|l| l.inner);
    if let Some(n) = picked {
        // A click closes it by itself, a key doesn't.
        Popup::close_id(ui.ctx(), Popup::default_response_id(&r));
        if n != *chosen { *chosen = n; r.mark_changed(); }
    }
    r
}

/// Words that open a list of things to do: gives the one that is clicked. (A [`choice`] is as wide as its widest and marks one of them.)
pub fn menu(ui: &mut Ui, words: &str, does: &[&str]) -> Option<usize> {
    let r = link(ui, words, false);
    let id = Popup::default_response_id(&r);
    opens(ui, &r, id, does)
}

/// The same with an arrow, for in a line that is laid out from the right. One of these words at a time.
pub fn menu_arrow(ui: &mut Ui, words: &str, does: &[&str]) -> Option<usize> {
    let id = Id::new(("menu", words));
    let open = Popup::is_id_open(ui.ctx(), id);
    let between = std::mem::replace(&mut ui.spacing_mut().item_spacing.x, 6.0);
    let (arrow, _) = ui.allocate_exact_size(vec2(8.0, 4.0), Sense::hover());
    let r = link(ui, words, open);
    ui.painter().line(vec![arrow.left_top(), arrow.center_bottom(), arrow.right_top()], Stroke::new(1.5_f32, if r.hovered() || open { TEXT } else { SIDE }));
    ui.spacing_mut().item_spacing.x = between;
    opens(ui, &r, id, does)
}

fn opens(ui: &Ui, r: &Response, id: Id, does: &[&str]) -> Option<usize> {
    let picked = Popup::menu(r).id(id).gap(4.0).frame(Frame::NONE).show(|ui| choice_list(ui, does, usize::MAX)).and_then(|l| l.inner);
    // A click closes it by itself, a key doesn't.
    if picked.is_some() { Popup::close_id(ui.ctx(), id); }
    picked
}

fn list_frame() -> Frame { Frame::new().fill(OPEN).stroke(thin(EDGE)).corner_radius(6).inner_margin(Margin::same(4)) }

/// The opened list of a [`choice`] by itself, where it stands in the page. Gives the one that is clicked.
pub fn choice_list(ui: &mut Ui, options: &[&str], chosen: usize) -> Option<usize> { list_frame().show(ui, |ui| choices(ui, options, chosen)).inner }

fn choices(ui: &mut Ui, options: &[&str], chosen: usize) -> Option<usize> {
    let words: Vec<_> = options.iter().map(|o| one_line(ui, text(*o), 400.0)).collect();
    // Room for the tick on the right.
    let width = words.iter().map(|w| w.size().x).fold(60.0, f32::max) + 8.0 + 34.0;
    let mut picked = None;
    // A long list scrolls: it opens above or below its choice, where at least about half of the window is free.
    let high = ui.ctx().content_rect().height() * 0.45;
    egui::ScrollArea::vertical().max_height(high).min_scrolled_height(high).show(ui, |ui| for (n, words) in words.into_iter().enumerate() {
        let (rect, r) = ui.allocate_exact_size(vec2(width, 27.0), Sense::click());
        r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, n == chosen, options[n]));
        let touch = touch(ui, &r);
        if touch.hover > 0.0 || touch.focus { ui.painter().rect_filled(rect, 4.0, EDGE); }
        ui.painter().galley(rect.min + vec2(8.0, 3.0), words, TEXT);
        if n == chosen {
            let at = pos2(rect.right() - 14.0, rect.center().y);
            ui.painter().line(vec![at + vec2(-4.0, 0.0), at + vec2(-1.5, 3.0), at + vec2(4.0, -3.5)], Stroke::new(1.5_f32, SIDE));
        }
        if touch.focus && r.gained_focus() { r.scroll_to_me(None); }
        if r.clicked() { picked = Some(n); }
    });
    picked
}

/// A box to type in.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    /// Its own in the whole window. The place of the cursor is kept under it.
    pub id: Id,
    /// In grey while nothing is typed.
    pub hint: &'a str,
    /// As high as this many lines at first; it grows with the text. 0: one line, and never more.
    pub lines: usize,
    /// Enter is done, Shift and Enter a new line. Otherwise Enter is a new line.
    pub enter_ends: bool,
}

pub struct Typed<R> {
    /// Of the text: `changed()`, `has_focus()`.
    pub text: Response,
    /// Enter was pressed to say it's done.
    pub enter: bool,
    /// What came out of the part below the text.
    pub below: R,
}

impl Input<'_> {
    pub fn show(self, ui: &mut Ui, typed: &mut dyn TextBuffer) -> Typed<()> { self.boxed(ui, typed, |_| ()) }

    /// With a line of its own below the text, inside the same box: choices and buttons beside each other.
    pub fn show_with<R>(self, ui: &mut Ui, typed: &mut dyn TextBuffer, below: impl FnOnce(&mut Ui) -> R) -> Typed<R> {
        self.boxed(ui, typed, |ui| Frame::new().inner_margin(Margin { left: 14, right: 10, top: 0, bottom: 9 }).show(ui, |ui| {
            // The middle of a small button, also for what is lower.
            ui.spacing_mut().interact_size.y = SMALL * LINES + 6.0;
            ui.spacing_mut().item_spacing = vec2(14.0, 0.0);
            ui.horizontal_wrapped(below).inner
        }).inner)
    }

    fn boxed<R>(self, ui: &mut Ui, typed: &mut dyn TextBuffer, below: impl FnOnce(&mut Ui) -> R) -> Typed<R> {
        let mut frame = Frame::new().stroke(thin(EDGE)).corner_radius(8).begin(ui);
        let (text, enter, below) = {
            let ui = &mut frame.content_ui;
            ui.spacing_mut().item_spacing.y = 0.0;
            let (text, enter) = self.text(ui, typed);
            (text, enter, below(ui))
        };
        if text.has_focus() { frame.frame.stroke.color = SIDE; }
        frame.end(ui);
        Typed { text, enter, below }
    }

    fn text(self, ui: &mut Ui, typed: &mut dyn TextBuffer) -> (Response, bool) {
        let one = self.lines == 0;
        let mut lay = |ui: &Ui, t: &dyn TextBuffer, width: f32| {
            let plain = text(t.as_str());
            if one { egui::WidgetText::from(plain).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body) } else { wrapped(ui, plain, width) }
        };
        let height = 22.0 + self.lines.max(1) as f32 * NORMAL * LINES;
        let new_line = KeyboardShortcut::new(if self.enter_ends { Modifiers::SHIFT } else { Modifiers::NONE }, Key::Enter);
        let edit = if one { TextEdit::singleline(typed) } else { TextEdit::multiline(typed).return_key(new_line) };
        let r = ui.add(edit.id(self.id).hint_text(side(self.hint)).frame(false).margin(Margin::symmetric(14, 11)).desired_rows(1).desired_width(f32::INFINITY)
            .min_size(vec2(0.0, height)).layouter(&mut lay));
        // One line lets go of the keyboard at Enter.
        let enter = (self.enter_ends || one) && (r.has_focus() || r.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
        (r, enter)
    }
}
