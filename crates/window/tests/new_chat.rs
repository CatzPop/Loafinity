//! The pages for a new chat and for searching over a real engine and the fake agent: what is clicked and typed starts a chat, and finds it again.
//! No window comes up: the frames are drawn into nothing.
//!
//! An engine always knows Claude and Grok, and this page takes the first agent that is there. So here the engine's PATH leads nowhere, and nothing is
//! typed or opened before it is certain that only the fake agent was found: the real ones would use the plan of whoever runs the tests.

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use loaf_core::{command::{Command, Talk}, event::EventBody};
use loaf_view::{Known, Options, View};
use loaf_window::{App, Engine, SCREEN};
use std::{sync::Arc, time::{Duration, Instant}};

struct Window { app: App, known: Arc<Known>, set_up: bool }
type H = Harness<'static, Window>;

fn window(w: &world::World) -> H {
    let mut engine = w.engine();
    engine.env.push(("PATH".into(), w.shop().into()));
    let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: Some(engine) }, || {}).unwrap();
    Harness::builder().with_size(vec2(1280.0, 800.0)).with_step_dt(0.05).build_state(|ctx, w: &mut Window| {
        if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
        let Engine::Real(v) = &w.app.engine else { unreachable!() };
        w.known = v.known();
        w.app.frame(ctx, &w.known, 0);
    }, Window { app: App::new(Engine::Real(view)), known: Arc::default(), set_up: false })
}
/// On a PC at 100% one start of a program can take half a minute.
fn until(h: &mut H, what: &str, f: impl Fn(&H) -> bool) {
    let began = Instant::now();
    loop {
        h.step();
        if f(h) { return; }
        assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nagents {:?}", h.state().known.link, h.state().known.agents);
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn click(h: &mut H, words: &str) { h.get_by_label(words).click(); h.run_steps(3); }
fn choose(h: &mut H, now: &str, to: &str) {
    h.get_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some(now)).unwrap_or_else(|| panic!("no {now}")).click(); h.run_steps(3);
    click(h, to);
}
fn said(k: &Known, words: &str) -> bool { k.open.values().any(|o| o.events.iter().any(|e| matches!(&e.body, EventBody::Text { text, .. } if text.contains(words)))) }

#[test]
fn a_chat_is_started_in_a_new_folder_and_found_again() {
    let w = world::World::new(Talk::Claude, &serde_json::json!({ "turns": [{ "when": "bread", "do": [{ "text": "The oven is warm" }] }] }));
    let folder = w.shop().join("garden");
    std::fs::create_dir(&folder).unwrap();
    let mut h = window(&w);
    until(&mut h, "the engine is there", |h| h.state().known.told && h.state().known.settings.is_some());
    until(&mut h, "all agents were looked for", |h| h.state().known.agents.iter().all(|a| a.found.is_some()));
    let found: Vec<_> = h.state().known.agents.iter().filter(|a| a.found == Some(true)).map(|a| a.id.0.clone()).collect();
    assert_eq!(found, ["fake"], "a real agent could be started");
    // What the system's window to pick a folder would bring.
    h.state().app.engine.tell(Command::AddProject { folder });
    until(&mut h, "the folder is there", |h| h.state().known.projects.len() == 2);

    h.key_press_modifiers(Modifiers::COMMAND, Key::N); h.run_steps(3);
    // The page itself asks an agent that never told anything.
    until(&mut h, "the agent told what it can do", |h| h.state().known.agents.iter().any(|a| a.id.0 == "fake" && !a.abilities.models.is_empty()));
    assert!(h.get_all_by_role(egui::accesskit::Role::ComboBox).any(|n| n.value().as_deref() == Some("Fake")), "another agent is chosen");
    choose(&mut h, "shop", "garden");
    choose(&mut h, "Ask first", "Plan only");
    h.event(Event::Text("Bake bread".into())); h.run_steps(2);
    if h.query_by_label("Bake bread").is_none() { h.get_by_role(egui::accesskit::Role::MultilineTextInput).click(); h.run_steps(2); h.event(Event::Text("Bake bread".into())); h.run_steps(2); }
    click(&mut h, "Start");
    h.get_by_label_contains("Do you trust the folder");
    assert!(h.state().known.chats.is_empty());
    click(&mut h, "Trust and start");
    // It opens by itself, and the agent answers in it.
    until(&mut h, "the answer", |h| said(&h.state().known, "The oven is warm"));
    let k = h.state().known.clone();
    let c = k.chats.values().next().unwrap();
    assert_eq!(c.agent.0, "fake");
    assert_eq!((k.chats.len(), k.projects[&c.project].trusted, c.permissions, w.taken_up("Bake bread")), (1, true, loaf_core::event::Permissions::PlanOnly, 1));

    // Found by what was said, also when Enter comes before the answer.
    h.key_press_modifiers(Modifiers::COMMAND, Key::K); h.run_steps(3);
    h.event(Event::Text("oven".into())); h.run_steps(1);
    h.key_press(Key::Enter); h.run_steps(1);
    until(&mut h, "the chat is open again", |h| h.query_by_label("Search names and everything said").is_none() && h.query_by_label_contains("The oven is warm").is_some());
}
