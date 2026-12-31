//! What the parts do: what moves and when it stops, and what a click and a key give back.

use egui::{Id, Key, Modifiers, RawInput, Rect, ViewportId, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use loaf_look::*;
use loaf_window::shot::{self, Shot};
use std::time::Duration;

#[path = "../examples/gallery/page.rs"]
mod page;

fn context() -> egui::Context { let ctx = egui::Context::default(); apply(&ctx); ctx }

/// One frame at `time`; gives how long the window may sleep after it.
fn frame(ctx: &egui::Context, time: f64, mut add: impl FnMut(&mut egui::Ui)) -> Duration {
    let input = RawInput { screen_rect: Some(Rect::from_min_size(Default::default(), vec2(600.0, 400.0))), time: Some(time), ..Default::default() };
    ctx.run(input, |ctx| { egui::CentralPanel::default().show(ctx, |ui| add(ui)); }).viewport_output[&ViewportId::ROOT].repaint_delay
}

/// The same, once egui itself has come to rest.
fn sleeps(ctx: &egui::Context, mut add: impl FnMut(&mut egui::Ui)) -> Duration {
    (0..6).map(|n| frame(ctx, f64::from(n), &mut add)).last().unwrap()
}

fn row(mark: Mark) -> Row<'static> { Row { mark: Some(mark), name: "Fix the order form", agent: "Claude", right: mark.word(), ..Row::default() } }

#[test]
fn only_what_moves_asks_for_a_frame() {
    for mark in Mark::ALL {
        let moves = matches!(mark, Mark::YourTurn | Mark::Working | Mark::Waiting);
        assert_eq!(sleeps(&context(), |ui| { row(mark).show(ui); }) < Duration::from_secs(2), moves, "{mark:?}");
        assert_eq!(sleeps(&context(), |ui| { Row { still: true, ..row(mark) }.show(ui); }), Duration::MAX, "paused {mark:?}");
        let less = context();
        set_less_movement(&less, true);
        assert_eq!(sleeps(&less, |ui| { row(mark).show(ui); top(ui, mark, false, |_| ()); }), Duration::MAX, "less movement {mark:?}");
        assert_eq!(sleeps(&context(), |ui| { ui.add_space(1000.0); row(mark).show(ui); }), Duration::MAX, "out of sight {mark:?}");
    }
}

#[test]
fn the_whole_page_rests_with_less_movement() {
    let ctx = context();
    set_less_movement(&ctx, true);
    let mut state = page::State::default();
    let draw = |ctx: &egui::Context, state: &mut page::State, time| ctx.run(RawInput { screen_rect: Some(Rect::from_min_size(Default::default(), page::SIZE.into())), time: Some(time), ..Default::default() }, |ctx| page::draw(ctx, state));
    let last = (0..6).map(|n| draw(&ctx, &mut state, f64::from(n))).last().unwrap();
    assert_eq!(last.viewport_output[&ViewportId::ROOT].repaint_delay, Duration::MAX);
}

#[test]
fn something_new_slides_in_and_then_rests() {
    let ctx = context();
    let at = |time| frame(&ctx, time, |ui| { slide_in(ui, 10.0, |ui| said(ui, "Hello", false)); });
    for n in 0..5 { at(f64::from(n)); }
    assert_eq!(at(10.1), Duration::ZERO);
    at(10.5);
    assert_eq!(at(11.0), Duration::MAX);
}

#[test]
fn a_line_glides_to_its_new_place() {
    let ctx = context();
    let at = |time, y| frame(&ctx, time, |ui| { glide(ui, Id::new("chat"), y, |ui| said(ui, "Hello", false)); });
    for n in 0..5 { at(f64::from(n), 0.0); }
    assert_eq!(at(5.0, 100.0), Duration::ZERO, "it's on its way");
    assert_eq!(at(5.2, 100.0), Duration::ZERO);
    at(5.5, 100.0);
    assert_eq!(at(5.6, 100.0), Duration::MAX, "it's there");
}

fn harness<'a, S: 'a>(state: S, add: impl FnMut(&mut egui::Ui, &mut S) + 'a) -> Harness<'a, S> {
    let mut ready = false;
    let mut add = add;
    Harness::builder().with_size([600.0, 400.0]).build_state(move |ctx, state| {
        // The fonts come with the next frame.
        if !std::mem::replace(&mut ready, true) { apply(ctx); return; }
        egui::CentralPanel::default().show(ctx, |ui| add(ui, state));
    }, state)
}

#[test]
fn enter_ends_and_shift_enter_is_a_new_line() {
    let mut h = harness((String::new(), 0), |ui, (typed, sent)| {
        if (Input { id: Id::new("message"), hint: "Write a message", lines: 1, enter_ends: true }).show(ui, typed).enter { *sent += 1; }
    });
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::MultilineTextInput).focus();
    h.run_steps(2);
    h.event(egui::Event::Text("one".into()));
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Enter);
    h.run_steps(2);
    h.event(egui::Event::Text("two".into()));
    h.run_steps(2);
    assert_eq!(*h.state(), ("one\ntwo".into(), 0));
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(*h.state(), ("one\ntwo".into(), 1), "sent once, without a line more");
}

#[test]
fn a_choice_opens_and_is_made() {
    let mut h = harness((0, 0), |ui, (chosen, changes)| if choice(ui, "model", &["Opus", "Sonnet", "Haiku"], chosen).changed() { *changes += 1; });
    h.run_steps(3);
    assert!(h.query_by_label("Haiku").is_none());
    h.get_by_role(egui::accesskit::Role::ComboBox).click();
    h.run_steps(3);
    h.get_by_label("Haiku").click();
    h.run_steps(3);
    assert_eq!(*h.state(), (2, 1));
    assert!(h.query_by_label("Sonnet").is_none(), "closed again");
}

#[test]
fn a_choice_made_with_the_keyboard_closes_too() {
    let mut h = harness(0, |ui, chosen| { choice(ui, "model", &["Opus", "Sonnet", "Haiku"], chosen); });
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::ComboBox).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.get_by_label("Haiku").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(*h.state(), 2);
    assert!(h.query_by_label("Sonnet").is_none(), "closed again");
}

#[test]
fn a_long_list_of_choices_scrolls_inside_the_window() {
    let names: Vec<_> = (0..60).map(|n| format!("Model {n}")).collect();
    let mut h = harness(0, move |ui, chosen| { choice(ui, "model", &names.iter().map(String::as_str).collect::<Vec<_>>(), chosen); });
    h.run_steps(3);
    h.get_by_role(egui::accesskit::Role::ComboBox).click();
    h.run_steps(4);
    assert!(h.get_by_label("Model 59").rect().top() > 400.0, "not in the window yet");
    h.get_by_label("Model 59").scroll_to_me();
    h.run_steps(60);
    let last = h.get_by_label("Model 59").rect();
    assert!(last.bottom() < 400.0, "{last:?}");
    h.get_by_label("Model 59").click();
    h.run_steps(3);
    assert_eq!(*h.state(), 59);
}

/// A press while it moves and the release when it's there are one click.
#[test]
fn parts_keep_their_ids_when_a_movement_ends() {
    let ctx = context();
    let ids = |time, y| {
        let mut ids = Vec::new();
        frame(&ctx, time, |ui| {
            ids = vec![
                slide_in(ui, 10.0, |ui| button(ui, Kind::Main, "Allow")).id,
                glide(ui, Id::new("chat"), y, |ui| row(Mark::Done).show(ui)).id,
                button(ui, Kind::Main, "After it").id,
            ];
        });
        ids
    };
    for n in 0..5 { ids(f64::from(n), 0.0); }
    let moving = ids(10.1, 50.0);
    ids(10.2, 50.0);
    assert_eq!(moving, ids(12.0, 50.0));
}

#[test]
fn a_gliding_line_stays_inside_its_list() {
    let ctx = context();
    let mut rects = Vec::new();
    for (time, y) in [(1.0, 300.0), (2.0, 300.0), (3.0, 0.0)] {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Default::default(), vec2(300.0, 400.0))), time: Some(time), ..Default::default() };
        let out = ctx.run(input, |ctx| { egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(100.0).show(ui, |ui| { glide(ui, Id::new("chat"), y, |ui| Row { open: true, ..row(Mark::Done) }.show(ui)); ui.add_space(500.0); });
        }); });
        rects = out.shapes.iter().filter(|s| !matches!(s.shape, egui::Shape::Noop)).map(|s| s.clip_rect.intersect(s.shape.visual_bounding_rect())).filter(|r| r.is_positive() && r.height() < 200.0).collect();
    }
    assert!(rects.iter().all(|r| r.bottom() < 130.0), "{rects:?}");
}

#[test]
fn a_line_of_code_keeps_its_id_while_scrolling() {
    let ctx = context();
    let after = |high: f32, offset: f32| {
        let mut id = Id::NULL;
        for n in 0..3 { frame(&ctx, f64::from(n), |ui| { egui::ScrollArea::vertical().max_height(high).vertical_scroll_offset(offset).show(ui, |ui| { code(ui, vec![(Change::Same, "let a = 1;"); 200]); id = ui.next_auto_id(); }); }); }
        id
    };
    // However many lines are in sight, they count the same.
    assert_eq!(after(300.0, 0.0), after(100.0, 500.0));
}

#[test]
fn every_button_says_when_it_is_clicked() {
    let mut h = harness(Vec::new(), |ui, clicked: &mut Vec<&str>| {
        if row(Mark::YourTurn).show(ui).clicked() { clicked.push("row"); }
        if row_ask(ui, mono("npm run migrate"), "Allow").clicked() { clicked.push("allow"); }
        if later(ui, "And then this").clicked() { clicked.push("back"); }
        if files(ui, "2 files changed", "+61 −4").clicked() { clicked.push("show"); }
        match notice(ui, "Delete it?", &[(Kind::Normal, "Delete"), (Kind::Main, "Keep")]) { Some(0) => clicked.push("delete"), Some(_) => clicked.push("keep"), None => () }
    });
    h.run_steps(3);
    for name in ["Fix the order form, Claude, Your turn", "Allow", "Take back", "Show", "Delete", "Keep"] {
        h.get_by_label(name).click();
        h.run_steps(2);
    }
    assert_eq!(*h.state(), ["row", "allow", "back", "show", "delete", "keep"]);
}

#[test]
fn a_mark_has_its_colour_and_moves() {
    let picture = |mark: Mark, time| shot::take(&Shot { width: 24, height: 24, scale: 4.0, time }, &context(), |ctx| {
        let p = ctx.layer_painter(egui::LayerId::background());
        p.rect_filled(ctx.content_rect(), 0.0, BACK);
        mark.paint(&p, ctx.content_rect().center(), MARK, Some(time));
    }).unwrap();
    for mark in Mark::ALL {
        let now = picture(mark, 0.3);
        assert!(now.pixels().any(|p| p.0 == mark.colour().to_array()), "{mark:?}");
        assert_eq!(now == picture(mark, 0.6), matches!(mark, Mark::Done | Mark::Seen | Mark::Stopped), "{mark:?}");
    }
}
