//! The state of a chat: a mark with its own colour, shape and movement, and the line under a chat's title.

use crate::{motion::*, theme::*};
use egui::{Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, WidgetInfo, WidgetType, pos2, vec2};
use std::f32::consts::{FRAC_PI_4, TAU};

/// How a chat is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mark {
    /// The user has to say something: an amber dot that pulses.
    YourTurn,
    /// A blue ring that spins.
    Working,
    /// For something that isn't the user: a purple dotted ring that turns slowly.
    Waiting,
    /// Finished, and the user hasn't looked yet: a green tick.
    Done,
    /// Finished and looked at: a dim tick.
    Seen,
    /// A red square.
    Stopped,
}

/// A mark is this wide and high.
pub const MARK: f32 = 12.0;
const PULSE: f64 = 1.8;
const POP: f64 = 0.5;

impl Mark {
    pub const ALL: [Self; 6] = [Self::YourTurn, Self::Working, Self::Waiting, Self::Done, Self::Seen, Self::Stopped];

    /// Colour is never the only sign.
    pub fn word(self) -> &'static str {
        match self { Self::YourTurn => "Your turn", Self::Working => "Working", Self::Waiting => "Waiting", Self::Done | Self::Seen => "Done", Self::Stopped => "Stopped" }
    }

    pub fn colour(self) -> Color32 {
        match self { Self::YourTurn => AMBER, Self::Working => BLUE, Self::Waiting => PURPLE, Self::Done => GREEN, Self::Seen => SEEN, Self::Stopped => RED }
    }

    /// Of the word: that of a chat the user has looked at is side information.
    pub fn text_colour(self) -> Color32 { if self == Self::Seen { SIDE } else { self.colour() } }

    /// Seconds until it looks different, or `None` when it doesn't move by itself.
    fn next(self, time: f64) -> Option<f64> {
        match self {
            // The rest of the pulse nothing is seen of it.
            Self::YourTurn => Some(if turn(time, PULSE) < 0.7 { 1.0 / 30.0 } else { PULSE - time.rem_euclid(PULSE) }),
            Self::Working => Some(1.0 / 30.0),
            Self::Waiting => Some(1.0 / 15.0),
            Self::Done | Self::Seen | Self::Stopped => None,
        }
    }

    /// Draws it as it is at `time`; `None`: at rest. The pulse goes 4 points outside [`MARK`].
    pub fn paint(self, p: &Painter, centre: Pos2, size: f32, time: Option<f64>) {
        let k = self.colour();
        let s = size / MARK;
        match self {
            Self::YourTurn => {
                let far = time.map_or(1.0, |t| ease(turn(t, PULSE) / 0.7));
                if far < 1.0 { p.circle_filled(centre, (4.0 + 6.0 * far) * s, k.gamma_multiply(0.5 * (1.0 - far))); }
                p.circle_filled(centre, 4.0 * s, k);
            }
            Self::Working => {
                p.circle_stroke(centre, 5.0 * s, Stroke::new(2.0 * s, k.gamma_multiply(0.25)));
                let top = time.map_or(0.0, |t| turn(t, 1.0) * TAU);
                let arc = (0..=12).map(|n| centre + 5.0 * s * up(top + FRAC_PI_4 * (n as f32 / 6.0 - 1.0))).collect();
                p.add(Shape::line(arc, Stroke::new(2.0 * s, k)));
            }
            Self::Waiting => {
                let top = time.map_or(0.0, |t| turn(t, 6.0) * TAU);
                for n in 0..8 { p.circle_filled(centre + 5.0 * s * up(top + FRAC_PI_4 * n as f32), s, k); }
            }
            Self::Done | Self::Seen => {
                let line = [pos2(1.5, 6.5), pos2(4.5, 9.5), pos2(10.5, 2.5)].map(|at| centre + (at - pos2(6.0, 6.0)) * s);
                p.add(Shape::line(line.to_vec(), Stroke::new(2.0 * s, k)));
                // egui's lines have no round ends.
                for end in [line[0], line[2]] { p.circle_filled(end, s, k); }
            }
            Self::Stopped => { p.rect_filled(Rect::from_center_size(centre, vec2(8.0, 8.0) * s), 2.0 * s, k); }
        }
    }
}

/// One step from the middle, `angle` clockwise from the top.
fn up(angle: f32) -> egui::Vec2 { vec2(angle.sin(), -angle.cos()) }

/// Draws a mark at its place in a part and keeps it moving, as long as it can be seen. `still`: everything is paused. `since`: when the chat came in this
/// state, for a short jump at the change.
pub(crate) fn live(ui: &Ui, mark: Mark, centre: Pos2, still: bool, since: Option<f64>) {
    if !ui.is_rect_visible(Rect::from_center_size(centre, vec2(MARK, MARK))) { return; }
    let time = (!still && !less_movement(ui.ctx())).then(|| now(ui));
    let size = match since.map(|s| progress(ui, s, POP)) {
        Some(x) if x < 0.6 => 1.5 * arrive(x / 0.6),
        Some(x) => 1.5 - 0.5 * arrive((x - 0.6) / 0.4),
        None => 1.0,
    };
    mark.paint(ui.painter(), centre, MARK * size, time);
    if let Some(next) = time.and_then(|t| mark.next(t)) { again_in(ui, next); }
}

/// A mark with words beside it in its colour, such as "Working, 4 min".
pub fn state(ui: &mut Ui, mark: Mark, words: &str, still: bool) -> Response {
    let galley = one_line(ui, text(words).color(mark.text_colour()), ui.available_width() - MARK - GAP);
    let (rect, r) = ui.allocate_exact_size(vec2(MARK + GAP + galley.size().x, galley.size().y), Sense::hover());
    live(ui, mark, rect.left_center() + vec2(MARK / 2.0, 0.0), still, None);
    ui.painter().galley(rect.min + vec2(MARK + GAP, 0.0), galley, TEXT);
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, words));
    r
}

/// The bar above an open chat, with its state as a line under it. `add` puts the name, the tabs and so on beside each other.
pub fn top<R>(ui: &mut Ui, mark: Mark, still: bool, add: impl FnOnce(&mut Ui) -> R) -> R {
    const HEIGHT: f32 = 49.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT + 1.0), Sense::hover());
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(rect.min + vec2(EDGES, 0.0), pos2(rect.right() - EDGES, rect.top() + HEIGHT - 1.0)))
        .layout(egui::Layout::left_to_right(egui::Align::Center)));
    inner.spacing_mut().item_spacing.x = 16.0;
    let r = add(&mut inner);
    let edge = Rect::from_min_max(pos2(rect.left(), rect.top() + HEIGHT - 1.0), pos2(rect.right(), rect.top() + HEIGHT));
    ui.painter().rect_filled(edge, 0.0, LINE);
    line(ui, Rect::from_min_size(edge.min, vec2(rect.width(), 2.0)), mark, still);
    r
}

fn line(ui: &Ui, rect: Rect, mark: Mark, still: bool) {
    if !ui.is_rect_visible(rect) || mark == Mark::Seen { return; }
    let (p, k) = (ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())), mark.colour());
    let every = match mark { Mark::Working => 1.8, Mark::Waiting => 6.0, _ => { p.rect_filled(rect, 0.0, k.gamma_multiply(0.55)); return } };
    p.rect_filled(rect, 0.0, k.gamma_multiply(0.22));
    let time = (!still && !less_movement(ui.ctx())).then(|| now(ui));
    let piece = vec2(rect.width() * 0.3, rect.height());
    let at = time.map_or(0.0, |t| -1.0 + 4.4 * ease_in_out(turn(t, every)));
    p.rect_filled(Rect::from_min_size(rect.min + vec2(piece.x * at, 0.0), piece), 0.0, k);
    if time.is_some() { again_in(ui, 1.0 / 30.0); }
}
