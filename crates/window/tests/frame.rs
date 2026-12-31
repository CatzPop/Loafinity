//! The frame with made-up chats: what the keyboard and the mouse do, what is told to the engine, and what comes back. No window, no engine.

use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, accesskit::Role, vec2};
use egui_kittest::kittest::Queryable;
use loaf_core::command::Command;
use loaf_view::{Known, Link};
use loaf_window::{App, Engine, keys, scene::{self, chat}};
use std::{cell::RefCell, sync::Arc};

struct World { app: App, known: Known, /** The fonts are there from the second frame on. */ set_up: bool }
type Harness = egui_kittest::Harness<'static, World>;

fn harness(app: App, known: Known) -> Harness {
    let mut h = Harness::builder().with_size(vec2(1280.0, 800.0)).with_step_dt(0.1).build_state(|ctx, w: &mut World| {
        if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
        w.app.frame(ctx, &w.known, scene::NOW);
    }, World { app, known, set_up: false });
    h.run_steps(4);
    h
}
fn scene(name: &str) -> Harness { let (app, known) = scene::open(name).unwrap(); harness(app, known) }
fn fresh(known: Known) -> Harness { harness(App::new(Engine::Played(RefCell::default())), known) }
fn told(h: &Harness) -> Vec<Command> { match &h.state().app.engine { Engine::Played(t) => t.borrow().clone(), Engine::Real(_) => vec![] } }
fn kept(h: &Harness) -> serde_json::Value { told(h).into_iter().rev().find_map(|c| match c { Command::KeepSetting { value, .. } => value, _ => None }).expect("nothing was kept") }
fn press(h: &mut Harness, with: Modifiers, key: Key) { h.key_press_modifiers(with, key); h.run_steps(3); }
fn click(h: &mut Harness, words: &str) { h.get_by_role_and_label(Role::Button, words).click(); h.run_steps(3); }
/// The chats that are open, from left to right: by the names in the bars, which begin right of the list.
fn open(h: &mut Harness) -> Vec<uuid::Uuid> { h.run_steps(15); kept(h)["panes"]["all"].as_array().unwrap().iter().map(|p| p["chat"].as_str().unwrap().parse().unwrap()).collect() }

#[test]
fn every_scene_draws() {
    for name in scene::ALL { scene(name); }
    assert!(scene::open("none").is_none());
}

#[test]
fn shortcuts_open_chats_pages_and_panes() {
    let mut h = scene("wants-to-run");
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    assert_eq!(open(&mut h), [chat(1).0]);
    press(&mut h, Modifiers::ALT, Key::ArrowUp);
    press(&mut h, Modifiers::ALT, Key::ArrowUp);
    let last = open(&mut h);
    assert!(last != [chat(0).0] && last != [chat(1).0], "round to the last one");
    press(&mut h, Modifiers::COMMAND, Key::Backslash);
    press(&mut h, Modifiers::COMMAND, Key::Num2);
    assert_eq!(open(&mut h), [last[0], chat(0).0]);
    assert_eq!((kept(&h)["panes"]["on"].clone(), kept(&h)["panes"]["all"][1]["tab"].clone()), (1.into(), "code".into()));
    press(&mut h, Modifiers::NONE, Key::F6);
    press(&mut h, Modifiers::COMMAND, Key::W);
    press(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(open(&mut h), [chat(0).0], "the last one stays");
    press(&mut h, Modifiers::COMMAND, Key::Comma);
    assert!(h.query_by_role_and_label(Role::Button, "Code").is_none(), "a page instead of the chat");
    // AltGr and N is a letter in some countries.
    press(&mut h, Modifiers::CTRL | Modifiers::ALT | Modifiers::COMMAND, Key::Num3);
    assert!(h.query_by_role_and_label(Role::Button, "Code").is_none());
    press(&mut h, Modifiers::NONE, Key::Escape);
    h.get_by_role_and_label(Role::Button, "Code");
}

#[test]
fn no_two_shortcuts_are_the_same() {
    for (n, a) in keys::ALL.iter().enumerate() { assert!(keys::ALL[..n].iter().all(|b| a.keys != b.keys && a.words != b.words), "{}", a.words); }
}

#[test]
fn a_border_is_dragged_and_all_comes_back_at_the_next_start() {
    let mut h = scene("split");
    let border = Pos2::new(310.0 + 485.0, 400.0);
    h.drag_at(border); h.run_steps(2);
    h.hover_at(border - vec2(60.0, 0.0)); h.run_steps(2);
    h.drop_at(border - vec2(60.0, 0.0)); h.run_steps(20);
    let kept = kept(&h);
    let share = |n: usize| kept["panes"]["all"][n]["share"].as_f64().unwrap();
    assert!((share(0) / (share(0) + share(1)) - 425.0 / 970.0).abs() < 0.01, "{kept}");

    let mut known = scene::known(false);
    known.settings = Some(Arc::new([("open".to_owned(), kept.clone())].into()));
    let mut again = fresh(known.clone());
    again.run_steps(20);
    assert!(told(&again).iter().all(|c| !matches!(c, Command::KeepSetting { .. })), "nothing changed, so nothing is written");
    press(&mut again, Modifiers::COMMAND, Key::Num2);
    again.run_steps(20);
    let now = self::kept(&again);
    assert_eq!((now["panes"]["all"][0].clone(), now["panes"]["all"][1]["tab"].clone()), (kept["panes"]["all"][0].clone(), "code".into()));

    // One of them was deleted meanwhile, on another screen.
    Arc::make_mut(&mut again.state_mut().known.chats).remove(&chat(1));
    assert_eq!(open(&mut again), [chat(0).0]);
}

#[test]
fn settings_that_are_not_known_are_not_written_over() {
    let mut known = scene::known(false);
    let settings = known.settings.take();
    let mut h = fresh(known);
    assert!(h.query_by_role_and_label(Role::Button, "Code").is_none(), "no other chat flashes up");
    h.run_steps(40);
    h.get_by_role_and_label(Role::Button, "Code");
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    h.run_steps(20);
    assert_eq!(told(&h).iter().filter(|c| matches!(c, Command::KeepSetting { .. })).count(), 0);
    h.state_mut().known.settings = settings;
    assert_eq!(open(&mut h), [chat(1).0], "what the user opened stays");
}

#[test]
fn the_bar_renames_puts_away_and_deletes() {
    let mut h = scene("wants-to-run");
    let more = |h: &mut Harness, words: &str| { h.get_by_role_and_label(Role::ComboBox, "More").click(); h.run_steps(3); h.get_by_label(words).click(); h.run_steps(3); };
    more(&mut h, "Rename");
    h.event(Event::Text(" 2".into())); h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(matches!(told(&h).last(), Some(Command::Rename { title, .. }) if title.contains('2')), "{:?}", told(&h));
    more(&mut h, "Delete");
    click(&mut h, "Keep");
    assert!(!told(&h).iter().any(|c| matches!(c, Command::Delete { .. })));
    more(&mut h, "Delete");
    click(&mut h, "Delete");
    assert!(told(&h).contains(&Command::Delete { chat: chat(0) }));
    more(&mut h, "Close chat");
    assert!(told(&h).contains(&Command::Close { chat: chat(0) }));
    assert_eq!(open(&mut h), [chat(1).0], "on to the next");
}

#[test]
fn a_finished_chat_counts_as_looked_at_after_a_moment() {
    let mut h = scene("finished");
    let looked = |h: &Harness| told(h).iter().filter(|c| matches!(c, Command::Looked { chat: c, seq: Some(n) } if *c == chat(7) && *n > 0)).count();
    assert_eq!(looked(&h), 0);
    h.run_steps(60);
    assert_eq!(looked(&h), 1, "once");
}

#[test]
fn without_an_engine_it_says_so() {
    let why = "the history was written by a newer version";
    let mut h = fresh(Known { link: Link::Trouble { why: why.into() }, ..Known::default() });
    h.get_by_label_contains(why);
    h.get_by_role_and_label(Role::Button, "Try again");
    // One that was there and is lost: what was known stays, with the reason above it.
    let known = Known { link: Link::Trouble { why: why.into() }, ..scene::known(false) };
    h.state_mut().known = known;
    h.run_steps(4);
    h.get_by_role_and_label(Role::Button, "Code");
    h.get_by_label_contains(why);
    // A short loss is not worth a word.
    h.state_mut().known.link = Link::Coming;
    h.run_steps(5);
    assert!(h.query_by_label_contains("Looking for the engine").is_none());
    h.run_steps(30);
    h.get_by_label_contains("Looking for the engine");
}

/// A small window, big text: nothing may panic, and each part stays in its place.
#[test]
fn any_size() {
    for size in [vec2(1.0, 1.0), vec2(200.0, 90.0), vec2(640.0, 400.0), vec2(5000.0, 300.0)] {
        let (mut app, known) = scene::open("split").unwrap();
        let ctx = egui::Context::default();
        loaf_look::apply(&ctx);
        for n in 0..3 { let _ = ctx.run(RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)), time: Some(f64::from(n)), ..Default::default() }, |ctx| app.frame(ctx, &known, scene::NOW)); }
    }
}
