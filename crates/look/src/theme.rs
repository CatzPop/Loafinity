//! Colours, text and distances: the variables of the mockup.

use egui::{Color32, CornerRadius, FontFamily, FontId, Galley, Margin, RichText, Stroke, TextWrapMode, Ui, WidgetText, vec2};
use std::sync::Arc;

const fn rgb(hex: u32) -> Color32 { Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8) }

pub const BACK: Color32 = rgb(0x0d0d0d);
/// All real text.
pub const TEXT: Color32 = rgb(0xf5f5f5);
/// Only for side information: project, time, tabs that aren't open.
pub const SIDE: Color32 = rgb(0x949494);
/// Between two areas of the window.
pub const LINE: Color32 = rgb(0x1f1f1f);
/// Around a button or a box.
pub const EDGE: Color32 = rgb(0x323232);
pub const OPEN: Color32 = rgb(0x1c1c1c);
pub const HOVER: Color32 = rgb(0x151515);
/// Behind what the user said.
pub const YOU: Color32 = rgb(0x1a1a1a);
pub const BUTTON: Color32 = rgb(0xbdbdbd);
pub const BUTTON_TEXT: Color32 = rgb(0x0d0d0d);
/// "Your turn", and nothing else.
pub const AMBER: Color32 = rgb(0xd3a052);
pub const BLUE: Color32 = rgb(0x6f9ec8);
pub const PURPLE: Color32 = rgb(0x9c8cc2);
pub const GREEN: Color32 = rgb(0x6fa67d);
pub const RED: Color32 = rgb(0xc4776f);
/// The tick of a finished chat the user has looked at.
pub const SEEN: Color32 = rgb(0x50665a);
pub const ADDED: Color32 = rgb(0x132118);
pub const REMOVED: Color32 = rgb(0x271617);

/// Size of normal text.
pub const NORMAL: f32 = 14.0;
/// Size of text in small buttons and of code.
pub const SMALL: f32 = 13.0;
/// Size of a title of a page.
pub const BIG: f32 = 22.0;
/// How high a line of text is, for each point of its size.
pub const LINES: f32 = 1.5;

/// How wide the list of chats is until the user drags it, with the line on its right.
pub const LIST_WIDTH: f32 = 310.0;
/// Around the list of chats. Its lines have 12 more on the left and right.
pub const LIST_MARGIN: Margin = Margin { left: 10, right: 10, top: 14, bottom: 12 };
/// How wide the text of a chat becomes at most.
pub const COLUMN: f32 = 780.0;
/// Around the text of a chat, and left and right of what is above it.
pub const EDGES: f32 = 24.0;
/// Between two parts beside each other.
pub const GAP: f32 = 10.0;
/// Between two messages.
pub const MESSAGE_GAP: f32 = 16.0;

/// How big the user wants it. Everything grows along, so a big text never falls out of its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextSize { Small, #[default] Normal, Large }

impl TextSize {
    pub const ALL: [Self; 3] = [Self::Small, Self::Normal, Self::Large];

    pub fn name(self) -> &'static str { match self { Self::Small => "Small", Self::Normal => "Normal", Self::Large => "Large" } }

    /// Beside normal.
    pub fn factor(self) -> f32 { match self { Self::Small => 0.9, Self::Normal => 1.0, Self::Large => 1.2 } }

    /// From the next frame on.
    pub fn set(self, ctx: &egui::Context) { ctx.set_zoom_factor(self.factor()); }
}

/// Fonts, colours and distances for everything drawn with `ctx`. Once, before the first frame: until then there is no font for [`strong`].
pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(crate::fonts::found());
    ctx.set_theme(egui::Theme::Dark);
    // The text size is a setting of the user, kept by the engine.
    ctx.options_mut(|o| o.zoom_with_keyboard = false);
    crate::controls::watch_clicks(ctx);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.text_styles = [
            (egui::TextStyle::Small, FontId::proportional(SMALL)),
            (egui::TextStyle::Body, FontId::proportional(NORMAL)),
            (egui::TextStyle::Button, FontId::proportional(NORMAL)),
            (egui::TextStyle::Heading, FontId::proportional(BIG)),
            (egui::TextStyle::Monospace, FontId::monospace(NORMAL)),
        ].into();
        s.spacing.item_spacing = vec2(GAP, 0.0);
        s.spacing.interact_size.y = NORMAL * LINES;
        s.spacing.menu_margin = Margin::same(4);
        s.spacing.scroll = egui::style::ScrollStyle { bar_width: 8.0, floating_width: 4.0, ..egui::style::ScrollStyle::floating() };

        let v = &mut s.visuals;
        v.panel_fill = BACK;
        v.window_fill = OPEN;
        v.window_stroke = thin(EDGE);
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        v.window_shadow = egui::Shadow::NONE;
        v.popup_shadow = egui::Shadow::NONE;
        v.extreme_bg_color = BACK;
        v.faint_bg_color = HOVER;
        v.code_bg_color = Color32::TRANSPARENT;
        v.weak_text_color = Some(SIDE);
        v.hyperlink_color = TEXT;
        v.selection.bg_fill = Color32::from_rgb(0x3d, 0x3d, 0x3d);
        v.selection.stroke = thin(TEXT);
        v.text_cursor.stroke = thin(TEXT);
        v.widgets.noninteractive.bg_stroke = thin(LINE);
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.fg_stroke = thin(TEXT);
            w.corner_radius = CornerRadius::same(6);
            w.expansion = 0.0;
        }
    });
    crate::motion::settle(ctx);
}

/// The heavier letters of a chat's name.
pub(crate) fn heavy() -> FontFamily { FontFamily::Name("heavy".into()) }

fn write(text: impl Into<String>, size: f32, family: FontFamily) -> RichText {
    RichText::new(text).font(FontId::new(size, family)).line_height(Some(size * LINES)).color(TEXT)
}

/// The line around a box.
pub(crate) fn thin(colour: Color32) -> Stroke { Stroke::new(1.0_f32, colour) }

/// Normal text. For another colour: `.color(..)`.
pub fn text(s: impl Into<String>) -> RichText { write(s, NORMAL, FontFamily::Proportional) }
/// Side information, in grey.
pub fn side(s: impl Into<String>) -> RichText { text(s).color(SIDE) }
/// The name of a chat above it, and headings on a page.
pub fn strong(s: impl Into<String>) -> RichText { write(s, NORMAL, heavy()) }
/// The title of a page.
pub fn title(s: impl Into<String>) -> RichText { write(s, BIG, FontFamily::Proportional) }
pub fn small(s: impl Into<String>) -> RichText { write(s, SMALL, FontFamily::Proportional) }
/// A command, or a name out of code, between text.
pub fn mono(s: impl Into<String>) -> RichText { write(s, NORMAL, FontFamily::Monospace) }
/// Code and what a command said.
pub fn mono_small(s: impl Into<String>) -> RichText { write(s, SMALL, FontFamily::Monospace) }

/// Text ready to draw, on one line, cut off with "…" when it's too long.
pub(crate) fn one_line(ui: &Ui, text: RichText, width: f32) -> Arc<Galley> { lay(ui, text, TextWrapMode::Truncate, width) }

/// Text ready to draw, on as many lines as it needs.
pub(crate) fn wrapped(ui: &Ui, text: RichText, width: f32) -> Arc<Galley> { lay(ui, text, TextWrapMode::Wrap, width) }

/// Text to select and copy, in a place that is already kept free: what comes next stays where it was.
pub(crate) fn set(ui: &mut Ui, at: egui::Pos2, words: Arc<Galley>) -> egui::Response {
    let place = egui::Rect::from_min_size(at, words.size());
    ui.new_child(egui::UiBuilder::new().max_rect(place)).add(egui::Label::new(words).extend())
}

fn lay(ui: &Ui, text: RichText, mode: TextWrapMode, width: f32) -> Arc<Galley> {
    WidgetText::from(text).into_galley(ui, Some(mode), width.max(0.0), egui::TextStyle::Body)
}
