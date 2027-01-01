//! The frame with made-up chats: what the keyboard and the mouse do, what is told to the engine, and what comes back. No window, no engine.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, accesskit::Role, vec2};
use egui_kittest::kittest::Queryable;
use loaf_core::command::Command;
use loaf_core::{command::Problem, ids::CommandId, status::ChatState};
use loaf_view::{Known, Link};
use loaf_window::{App, Engine, Go, Tab, keys, scene::{self, chat}};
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
/// Something of the list under "More".
fn menu(h: &mut Harness, words: &str) { click(h, "More"); h.get_by_label(words).click(); h.run_steps(3); }
fn on(h: &mut Harness) -> u64 { h.run_steps(15); kept(h)["panes"]["on"].as_u64().unwrap() }
fn settings(open: serde_json::Value) -> Option<Arc<std::collections::BTreeMap<String, serde_json::Value>>> { Some(Arc::new([("open".to_owned(), open)].into())) }
fn go(h: &mut Harness, to: Go) { let w = h.state_mut(); w.app.go(to, &w.known); h.run_steps(3); }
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
    let more = |h: &mut Harness, words: &str| { menu(h, words); };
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

fn click_at(h: &mut Harness, at: Pos2) {
    for pressed in [true, false] { h.event(Event::PointerMoved(at)); h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }); h.run_steps(1); }
}
fn deletes(h: &Harness) -> bool { told(h).iter().any(|c| matches!(c, Command::Delete { .. })) }

/// "Delete" of the question comes to stand under "Delete" of the list.
#[test]
fn a_double_click_on_delete_only_asks() {
    let mut h = scene("wants-to-run");
    click(&mut h, "More");
    let word = h.get_by_label("Delete").rect().left_center() + vec2(22.0, -3.0);
    click_at(&mut h, word);
    h.run_steps(1);
    assert!(h.get_by_role_and_label(Role::Button, "Delete").rect().contains(word), "else this tests nothing");
    click_at(&mut h, word);
    assert!(!deletes(&h));
    h.get_by_role_and_label(Role::Button, "Keep");
    // A second after the first click, not after the one that didn't count: else who goes on clicking is never heard.
    h.run_steps(7);
    click_at(&mut h, word);
    assert!(deletes(&h), "who has had time to read it may click there");
}

#[test]
fn a_key_answers_a_question_at_once() {
    let mut h = scene("wants-to-run");
    menu(&mut h, "Delete");
    h.get_by_role_and_label(Role::Button, "Delete").focus();
    h.run_steps(1);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(deletes(&h));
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
    // It has quit: the same word as on the page without chats.
    h.state_mut().known.link = Link::Ended;
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Start again");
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

#[test]
fn a_place_in_a_chat_is_shown_on_its_chat_tab() {
    let mut h = scene("split");
    go(&mut h, Go::Tab(chat(0), Tab::Code));
    go(&mut h, Go::Place(chat(0), 2));
    assert_eq!((open(&mut h), on(&mut h)), (vec![chat(0).0, chat(1).0], 0), "in the pane it is in");
    assert_eq!(kept(&h)["panes"]["all"][0]["tab"], "chat");
}

#[test]
fn settings_that_come_late_bring_back_what_was_open() {
    let pane = |n| serde_json::json!({ "chat": chat(n), "tab": "code", "share": 1.0 });
    let was = serde_json::json!({ "panes": { "all": [pane(3), pane(4)], "on": 1 }, "list": 420.0 });
    let late = || { let mut known = scene::known(false); known.settings = None; let mut h = fresh(known); h.run_steps(40); h.get_by_role_and_label(Role::Button, "More"); h };
    let mut h = late();
    h.state_mut().known.settings = settings(was.clone());
    h.run_steps(30);
    assert_eq!(h.get_all_by_role_and_label(Role::Button, "Code").count(), 2, "both panes are back");
    assert!(told(&h).iter().all(|c| !matches!(c, Command::KeepSetting { .. })), "and nothing is written over them");
    // The user opened one meanwhile: that stays, and the list is as wide as it was.
    let mut h = late();
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    h.state_mut().known.settings = settings(was.clone());
    assert_eq!((open(&mut h), kept(&h)["list"].clone()), (vec![chat(1).0], 420.0.into()));
    // F6 with only one pane does nothing, so that chooses nothing either.
    let mut h = late();
    press(&mut h, Modifiers::NONE, Key::F6);
    h.state_mut().known.settings = settings(was.clone());
    h.run_steps(30);
    assert_eq!(h.get_all_by_role_and_label(Role::Button, "Code").count(), 2, "both panes are back");
    // Or only clicked in the one that came up.
    let mut h = late();
    h.drag_at(Pos2::new(700.0, 300.0)); h.run_steps(1); h.drop_at(Pos2::new(700.0, 300.0));
    h.state_mut().known.settings = settings(was);
    assert_eq!(open(&mut h), [chat(0).0]);
}

#[test]
fn without_settings_and_chats_there_is_the_page_for_a_new_one() {
    let mut known = scene::known(true);
    known.settings = None;
    let mut h = fresh(known);
    assert!(h.query_by_label("Pick a folder to work in").is_none());
    h.run_steps(30);
    h.get_by_label("Pick a folder to work in");
}

/// What the user can't see isn't changed, and a pane isn't split when its halves would be too narrow.
#[test]
fn shortcuts_do_nothing_unseen_and_split_only_what_is_wide_enough() {
    let mut h = scene("wants-to-run");
    for _ in 0..3 { press(&mut h, Modifiers::COMMAND, Key::Backslash); }
    assert_eq!((open(&mut h).len(), on(&mut h)), (2, 1));
    press(&mut h, Modifiers::COMMAND, Key::Comma);
    press(&mut h, Modifiers::COMMAND, Key::W);
    press(&mut h, Modifiers::NONE, Key::F6);
    press(&mut h, Modifiers::NONE, Key::Escape);
    press(&mut h, Modifiers::COMMAND, Key::Num2);
    assert_eq!((open(&mut h).len(), on(&mut h)), (2, 1));
    // Held.
    let key = |pressed| Event::Key { key: Key::F6, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    for _ in 0..4 { h.event(key(true)); h.run_steps(1); }
    h.event(key(false));
    assert_eq!(on(&mut h), 0, "once");
}

#[test]
fn a_click_and_the_keyboard_make_a_pane_the_one_in_use() {
    let mut h = scene("split");
    assert_eq!({ press(&mut h, Modifiers::COMMAND, Key::Num2); on(&mut h) }, 1);
    for (at, n) in [(500.0, 0), (1100.0, 1)] {
        h.drag_at(Pos2::new(at, 300.0)); h.run_steps(1); h.drop_at(Pos2::new(at, 300.0));
        assert_eq!(on(&mut h), n);
    }
    let first = |h: &Harness| h.get_all_by_role_and_label(Role::Button, "Chat").min_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).unwrap().focus();
    first(&h);
    h.run_steps(3);
    assert_eq!(on(&mut h), 0, "the keyboard went there");
    press(&mut h, Modifiers::NONE, Key::F6);
    assert_eq!(on(&mut h), 1, "and doesn't hold on to it");
}

#[test]
fn two_clicks_on_a_border_put_it_back() {
    let mut h = scene("split");
    let drag = |h: &mut Harness, from: f32, to: f32| { h.drag_at(Pos2::new(from, 400.0)); h.run_steps(2); h.hover_at(Pos2::new(to, 400.0)); h.run_steps(2); h.drop_at(Pos2::new(to, 400.0)); h.run_steps(20); };
    // Quicker than the steps of a test, as two clicks are.
    let twice = |h: &mut Harness, x: f32| { for pressed in [true, false, true, false] { h.event(Event::PointerButton { pos: Pos2::new(x, 400.0), button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE }); h.run_steps(1); } h.run_steps(20); };
    drag(&mut h, 795.0, 735.0);
    drag(&mut h, 310.0, 280.0);
    let list = kept(&h)["list"].as_f64().unwrap();
    assert!((list - 280.0).abs() < 1.0, "{list}");
    twice(&mut h, 280.0);
    assert_eq!(kept(&h)["list"], 310.0);
    let share = |h: &Harness, n: usize| kept(h)["panes"]["all"][n]["share"].as_f64().unwrap();
    let border = (310.0 + 970.0 * share(&h, 0) / (share(&h, 0) + share(&h, 1))) as f32;
    twice(&mut h, border);
    assert_eq!(share(&h, 0), share(&h, 1));
}

/// Put away from the list, or on the phone, while it stands beside another.
#[test]
fn a_chat_that_is_put_away_stays_open_beside_another() {
    let mut h = scene("split");
    let chats = Arc::make_mut(&mut h.state_mut().known.chats);
    Arc::make_mut(chats.get_mut(&chat(1)).unwrap()).state = ChatState::Closed;
    h.run_steps(3);
    h.get_by_label("Closed");
    press(&mut h, Modifiers::COMMAND, Key::W);
    assert_eq!(open(&mut h), [chat(0).0]);
    go(&mut h, Go::Chat(chat(1)));
    menu(&mut h, "Reopen");
    assert!(told(&h).contains(&Command::Resume { chat: chat(1) }));
}

#[test]
fn a_name_that_is_left_half_typed_can_be_typed_again() {
    let mut h = scene("wants-to-run");
    menu(&mut h, "Rename");
    press(&mut h, Modifiers::ALT, Key::ArrowDown);
    press(&mut h, Modifiers::ALT, Key::ArrowUp);
    menu(&mut h, "Rename");
    h.event(Event::Text(" again".into())); h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(told(&h).iter().any(|c| matches!(c, Command::Rename { title, .. } if title.contains("again"))), "{:?}", told(&h));
}

#[test]
fn what_the_engine_refuses_is_said() {
    let mut h = scene("wants-to-run");
    let refuse = |h: &mut Harness, n| { let known = h.state().known.clone(); h.state_mut().known = known.refused(CommandId::new(), Command::Close { chat: chat(n) }, Problem::Failed { text: "nobody reaches its agent".into() }); h.run_steps(3); };
    refuse(&mut h, 3);
    assert!(h.query_by_label_contains("nobody reaches its agent").is_none(), "told from the list, which says it itself");
    menu(&mut h, "Close chat");
    refuse(&mut h, 0);
    h.get_by_label_contains("nobody reaches its agent");
    h.get_by_role_and_label(Role::Button, "OK");
    // Tried again: the old answer is over, the next one counts.
    go(&mut h, Go::Chat(chat(0)));
    menu(&mut h, "Close chat");
    assert!(h.query_by_label_contains("nobody reaches its agent").is_none());
    refuse(&mut h, 0);
    h.get_by_label_contains("nobody reaches its agent");
}

/// The settings may still come, and with them the panes of the last time.
#[test]
fn typing_in_the_list_chooses_no_pane() {
    let pane = |n| serde_json::json!({ "chat": chat(n), "tab": "code", "share": 1.0 });
    let mut known = scene::known(false);
    known.settings = None;
    let mut h = fresh(known);
    h.run_steps(40);
    // As a box in the list has it: the keyboard is at something left of the panes.
    let left = h.get_all_by_role(Role::Button).find(|n| n.rect().right() < 300.0).expect("nothing in the list");
    left.focus(); h.run_steps(2);
    h.event(Event::Text("x".into())); h.run_steps(2);
    h.state_mut().known.settings = settings(serde_json::json!({ "panes": { "all": [pane(3), pane(4)], "on": 1 }, "list": 420.0 }));
    h.run_steps(3);
    assert_eq!(h.get_all_by_role_and_label(Role::Button, "Code").count(), 2, "both panes are back");
}

#[test]
fn what_is_behind_another_tab_was_not_looked_at() {
    let mut h = scene("finished");
    go(&mut h, Go::Tab(chat(7), Tab::Code));
    h.run_steps(60);
    assert!(!told(&h).iter().any(|c| matches!(c, Command::Looked { .. })));
}

#[test]
fn the_list_under_more_closes_after_a_key_too() {
    let mut h = scene("wants-to-run");
    click(&mut h, "More");
    h.get_by_label("Close chat").focus(); h.run_steps(2);
    press(&mut h, Modifiers::NONE, Key::Enter);
    assert!(told(&h).contains(&Command::Close { chat: chat(0) }));
    assert!(h.query_by_label("Close chat").is_none());
}

#[test]
fn a_click_where_no_chat_is_yet_chooses_nothing() {
    let mut known = scene::known(false);
    known.settings = None;
    let mut h = fresh(known);
    h.drag_at(Pos2::new(700.0, 300.0)); h.run_steps(1); h.drop_at(Pos2::new(700.0, 300.0)); h.run_steps(1);
    h.state_mut().known.settings = settings(serde_json::json!({ "panes": { "all": [{ "chat": chat(3) }, { "chat": chat(4) }], "on": 1 } }));
    h.run_steps(3);
    assert_eq!(h.get_all_by_role_and_label(Role::Button, "Code").count(), 2);
}

/// egui moves what the keyboard is at with an arrow key, also with Alt.
#[test]
fn next_chat_stays_in_the_pane_in_use() {
    let mut h = scene("split");
    h.get_all_by_role_and_label(Role::Button, "Code").min_by(|a, b| a.rect().left().total_cmp(&b.rect().left())).unwrap().focus();
    h.run_steps(3);
    press(&mut h, Modifiers::NONE, Key::F6);
    for _ in 0..2 { press(&mut h, Modifiers::ALT, Key::ArrowDown); }
    assert_eq!((on(&mut h), open(&mut h)[0]), (1, chat(0).0));
}

/// On a slow PC, or with a pen, all of a click can come in one frame.
#[test]
fn after_a_click_on_send_the_keyboard_is_in_the_box() {
    for at_once in [false, true] {
        let mut h = scene("finished");
        let pos = h.get_by_role_and_label(Role::Button, "Send").rect().center();
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for e in [egui::Event::PointerMoved(pos), button(true), button(false), egui::Event::PointerGone] { h.event(e); if !at_once { h.step(); } }
        h.run_steps(2);
        h.event(egui::Event::Text("More of it".into()));
        h.run_steps(2);
        assert!(h.query_all_by_value("More of it").next().is_some(), "at once {at_once}");
    }
}

/// While it says "Starting" no page is there yet, so the one that comes after it has just come up.
#[test]
fn the_box_for_a_new_chat_has_the_keyboard_after_the_start() {
    let mut h = fresh(Known::default());
    h.run_steps(3);
    let mut known = scene::known(false);
    known.chats = Arc::default();
    let list = Arc::make_mut(&mut known.list);
    list.your_turn.clear();
    for g in &mut list.projects { g.chats.clear(); }
    h.state_mut().known = known;
    h.run_steps(3);
    h.event(egui::Event::Text("Fix it".into()));
    h.run_steps(2);
    assert!(h.query_all_by_value("Fix it").next().is_some());
}
