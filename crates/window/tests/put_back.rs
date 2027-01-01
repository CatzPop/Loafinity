//! Claude is removed in the settings and put back with one click, over a real engine, and its old chat goes on. Its program is the fake agent under the name
//! `claude`, in the only folder of the engine's PATH. No window comes up: the frames are drawn into nothing.

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use loaf_core::{command::{Command, Talk}, event::{EventBody, Permissions}, ids::AgentId};
use loaf_view::{Known, Link, Options, View};
use loaf_window::{App, Engine, Go, Page, SCREEN};
use std::{sync::Arc, time::{Duration, Instant}};

struct Window { app: App, known: Arc<Known>, set_up: bool }
type H = Harness<'static, Window>;

/// On a PC at 100% one start of a program can take half a minute.
fn until(h: &mut H, what: &str, f: impl Fn(&H) -> bool) {
    let began = Instant::now();
    loop {
        h.step();
        if f(h) { return; }
        let k = &h.state().known;
        assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nagents {:?}\nasked {:?}\nchats {:?}", k.link, k.agents, k.asked, k.chats);
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn click(h: &mut H, words: &str) { until(h, words, |h| h.query_by_label(words).is_some()); h.get_by_label(words).click(); h.run_steps(3); }
fn said(k: &Known, words: &str) -> bool { k.open.values().any(|o| o.events.iter().any(|e| matches!(&e.body, EventBody::Text { text, .. } if text.contains(words)))) }
fn there(h: &H, id: &AgentId) -> bool { h.state().known.agents.iter().any(|a| a.id == *id) }

#[test]
fn a_removed_claude_is_put_back_with_one_click_and_its_old_chat_goes_on() {
    let w = world::World::new(Talk::Claude, &serde_json::json!({}));
    let at = |p: &str| w.shop().with_file_name(p);
    let mut engine = w.engine();
    for (name, value) in [("DIALECT", "claude".into()), ("DIR", at("agent")), ("SCRIPT", at("script.json"))] { engine.env.push((format!("LOAF_FAKE_{name}").into(), value.into())); }
    let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: Some(engine) }, || {}).unwrap();
    // So high that all of the settings is seen.
    let mut h: H = Harness::builder().with_size(vec2(1280.0, 1800.0)).with_step_dt(0.05).build_state(|ctx, w: &mut Window| {
        if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
        let Engine::Real(v) = &w.app.engine else { unreachable!() };
        w.known = v.known();
        w.app.frame(ctx, &w.known, 0);
    }, Window { app: App::new(Engine::Real(view)), known: Arc::default(), set_up: false });
    until(&mut h, "all agents were looked for", |h| { let k = &h.state().known; k.told && k.settings.is_some() && k.agents.iter().all(|a| a.found.is_some()) });
    let found: Vec<_> = h.state().known.agents.iter().filter(|a| a.found == Some(true)).map(|a| a.id.0.clone()).collect();
    assert_eq!(found, ["fake"], "a real agent could be started");
    let fake = h.state().known.agents.iter().find(|a| a.id.0 == "fake").unwrap().program.clone();
    std::fs::copy(fake, at("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX))).unwrap();

    let claude = AgentId::from("claude");
    h.state().app.engine.tell(Command::Start { agent: claude.clone(), folder: w.shop(), text: Some("before".into()), attachments: vec![], model: None, effort: None, permissions: Permissions::default(), folders: vec![] });
    until(&mut h, "the chat is there", |h| !h.state().known.chats.is_empty());
    let k = h.state().known.clone();
    let chat = *k.chats.keys().next().unwrap();
    h.state_mut().app.go(Go::Chat(chat), &k);
    until(&mut h, "the answer", |h| said(&h.state().known, "You said: before"));
    h.state().app.engine.tell(Command::Close { chat });
    until(&mut h, "it is closed", |h| !h.state().known.chats[&chat].running);

    let k = h.state().known.clone();
    h.state_mut().app.go(Go::Page(Page::Settings), &k);
    until(&mut h, "the settings", |h| h.query_all_by_label("Change").count() == 3);
    assert!(h.query_by_label("Put back").is_none());
    // Claude is the first of them.
    h.get_all_by_label("Change").next().unwrap().click(); h.run_steps(3);
    click(&mut h, "Remove");
    click(&mut h, "Remove");
    until(&mut h, "it is removed", |h| !there(h, &claude));
    // Also after a restart.
    assert!(w.kill_engine());
    until(&mut h, "the loss is seen", |h| !matches!(h.state().known.link, Link::On { .. }));
    until(&mut h, "another engine", |h| matches!(h.state().known.link, Link::On { .. }));
    click(&mut h, "Put back");
    until(&mut h, "it is back", |h| there(h, &claude) && h.query_by_label("Put back").is_none());

    h.state().app.engine.tell(Command::Send { chat, text: "after".into(), attachments: vec![], when: Default::default() });
    let k = h.state().known.clone();
    h.state_mut().app.go(Go::Chat(chat), &k);
    until(&mut h, "it goes on", |h| said(&h.state().known, "You said: after"));
    let k = &h.state().known;
    assert_eq!((k.chats.len(), &k.chats[&chat].agent), (1, &claude));
    assert!(k.open[&chat].events.iter().any(|e| matches!(e.body, EventBody::RunStarted { resumed: true, .. })), "it began anew");
}
