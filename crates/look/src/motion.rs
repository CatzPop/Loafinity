//! Movement: it tells something, is short, and stops when the system asks for less.
//!
//! The time is always egui's own (`ctx.input(|i| i.time)`), so a picture of any moment can be made. Whatever moves asks for its next frame itself; when nothing
//! moves, nothing asks.

use egui::{Context, Id, Rect, Response, Ui, UiBuilder, emath::TSTransform, vec2};
use std::time::Duration;

/// Seconds a button takes to change under the mouse.
pub(crate) const TOUCH: f32 = 0.15;
const SLIDE: f64 = 0.32;
const GLIDE: f64 = 0.38;

fn less_id() -> Id { Id::new("loaf-look less movement") }

/// Is less movement asked for? Then nothing moves, and every state is still seen by its colour and shape.
pub fn less_movement(ctx: &Context) -> bool { ctx.data(|d| d.get_temp(less_id())).unwrap_or(false) }

pub fn set_less_movement(ctx: &Context, less: bool) {
    if less_movement(ctx) == less { return; }
    ctx.data_mut(|d| d.insert_temp(less_id(), less));
    settle(ctx);
    ctx.request_repaint();
}

/// Makes egui's own movements do the same.
pub(crate) fn settle(ctx: &Context) {
    let less = less_movement(ctx);
    ctx.style_mut_of(egui::Theme::Dark, |s| {
        s.animation_time = if less { 0.0 } else { TOUCH };
        s.visuals.text_cursor.blink = !less;
        s.scroll_animation = if less { egui::style::ScrollAnimation::none() } else { Default::default() };
    });
}

/// Does what the system says about movement, a moment later: the asking goes on beside the window. Call it at the start, and again when the window gets the
/// focus: the user may have changed it.
pub fn follow_system(ctx: &Context) {
    let ctx = ctx.clone();
    // Without a thread it stays as it is.
    let _ = std::thread::Builder::new().name("less movement".into()).spawn(move || if let Some(less) = system_wants_less() { set_less_movement(&ctx, less) });
}

/// `None`: the system doesn't say.
#[cfg(windows)]
fn system_wants_less() -> Option<bool> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETCLIENTAREAANIMATION, SystemParametersInfoW};
    let mut moves: i32 = 1;
    // SAFETY: this question writes one BOOL, and `moves` is one.
    let known = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut moves).cast(), 0) };
    (known != 0).then_some(moves == 0)
}

/// `None`: the system doesn't say.
#[cfg(not(windows))]
fn system_wants_less() -> Option<bool> {
    let (program, args, less) = if cfg!(target_os = "macos") { ("/usr/bin/defaults", ["read", "com.apple.universalaccess", "reduceMotion"], "1") }
        else { ("gsettings", ["get", "org.gnome.desktop.interface", "enable-animations"], "false") };
    let out = std::process::Command::new(program).args(args).stdin(std::process::Stdio::null()).output().ok()?;
    // On a Mac there is no answer until the user has changed it once.
    if !out.status.success() { return cfg!(target_os = "macos").then_some(false); }
    Some(String::from_utf8_lossy(&out.stdout).trim() == less)
}

pub(crate) fn now(ui: &Ui) -> f64 { ui.input(|i| i.time) }

/// Where in a movement that repeats every `every` seconds we are, 0 to 1.
pub(crate) fn turn(time: f64, every: f64) -> f32 { (time.rem_euclid(every) / every) as f32 }

pub(crate) fn again_in(ui: &Ui, seconds: f64) { ui.ctx().request_repaint_after(Duration::from_secs_f64(seconds.max(0.0))); }

/// How far something is that began at `since` and takes `seconds`, 0 to 1. Asks for the next frame until it's done.
pub(crate) fn progress(ui: &Ui, since: f64, seconds: f64) -> f32 {
    let gone = now(ui) - since;
    if gone >= seconds || less_movement(ui.ctx()) { return 1.0; }
    ui.ctx().request_repaint();
    (gone / seconds).max(0.0) as f32
}

/// The `cubic-bezier` of CSS.
fn bezier([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    if x <= 0.0 { return 0.0; }
    if x >= 1.0 { return 1.0; }
    let at = |a: f32, b: f32, t: f32| { let u = 1.0 - t; 3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..20 {
        let t = (low + high) / 2.0;
        if at(x1, x2, t) < x { low = t } else { high = t }
    }
    at(y1, y2, low)
}

pub(crate) fn ease(x: f32) -> f32 { bezier([0.25, 0.1, 0.25, 1.0], x) }
pub(crate) fn ease_in_out(x: f32) -> f32 { bezier([0.42, 0.0, 0.58, 1.0], x) }
/// Quick at first, then coming to rest.
pub(crate) fn arrive(x: f32) -> f32 { bezier([0.2, 0.8, 0.3, 1.0], x) }

/// Draws `add` this far below its place; what comes next stays where it is. Also at rest it goes this way: the parts in it are known by the same ids then,
/// and a click isn't lost when it falls on the end of a movement.
fn moved<R>(ui: &mut Ui, down: f32, there: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let place = ui.available_rect_before_wrap().translate(vec2(0.0, down));
    let mut inner = ui.new_child(UiBuilder::new().max_rect(place));
    if there < 1.0 { inner.multiply_opacity(there); }
    let r = add(&mut inner);
    ui.advance_cursor_after_rect(inner.min_rect().translate(vec2(0.0, -down)));
    r
}

/// Something new that slides in and fades in, such as a message that came at `since`.
pub fn slide_in<R>(ui: &mut Ui, since: f64, add: impl FnOnce(&mut Ui) -> R) -> R {
    let there = arrive(progress(ui, since, SLIDE));
    moved(ui, 12.0 * (1.0 - there), there, add)
}

#[derive(Clone, Copy)]
struct Place { y: f32, from: f32, since: f64, frame: u64 }

/// Draws `add` on its way from where it was to `y`, so a line of a list glides to its new place. `y` is counted from the top of the list's contents, so
/// scrolling isn't a move; `id` goes along with the line. What wasn't drawn in the frame before is at its place at once.
pub fn glide<R>(ui: &mut Ui, id: Id, y: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let (id, time, frame) = (id.with("glide"), now(ui), ui.ctx().cumulative_frame_nr());
    let still = Place { y, from: y, since: f64::NEG_INFINITY, frame };
    let mut place = ui.data(|d| d.get_temp::<Place>(id)).filter(|p| p.frame + 1 >= frame).unwrap_or(still);
    let shown = |p: &Place| p.from + (p.y - p.from) * arrive(((time - p.since) / GLIDE).clamp(0.0, 1.0) as f32);
    if place.y != y { place = Place { y, from: shown(&place), since: time, frame }; }
    if less_movement(ui.ctx()) { place = still; }
    place.frame = frame;
    ui.data_mut(|d| d.insert_temp(id, place));
    let away = shown(&place) - y;
    if away != 0.0 { ui.ctx().request_repaint(); }
    moved(ui, away, 1.0, add)
}

/// What the mouse or the keyboard does with a part.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Touch {
    /// 0 to 1, as it fades in.
    pub hover: f32,
    /// 0 to 1.
    pub press: f32,
    /// Reached with the keyboard.
    pub focus: bool,
}

fn pretend_id() -> Id { Id::new("loaf-look pretend") }

/// Draws `add` as if it were touched like this. For pictures: the gallery shows every state at once.
pub fn pretend<R>(ui: &mut Ui, touch: Touch, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.data_mut(|d| d.insert_temp(pretend_id(), touch));
    let r = add(ui);
    ui.data_mut(|d| d.remove::<Touch>(pretend_id()));
    r
}

pub(crate) fn touch(ui: &Ui, r: &Response) -> Touch {
    if let Some(touch) = ui.data(|d| d.get_temp(pretend_id())) { return touch; }
    let ctx = ui.ctx();
    let time = ui.style().animation_time;
    Touch {
        hover: ctx.animate_bool_with_time(r.id.with("hover"), r.hovered(), time),
        press: ctx.animate_bool_with_time(r.id.with("press"), r.is_pointer_button_down_on(), time.min(0.1)),
        focus: r.has_focus(),
    }
}

/// Smaller around its middle while it's pressed.
pub(crate) fn pressed(rect: Rect, press: f32) -> TSTransform {
    let scale = 1.0 - 0.04 * press;
    TSTransform::new(rect.center().to_vec2() * (1.0 - scale), scale)
}
