//! The frame over a real view and a real engine, which it starts itself. No window: the frames are drawn into nothing.

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::{Context, Event, Key, Modifiers, RawInput, Rect, vec2};
use loaf_core::{command::Talk, event::EventBody, ids::{ChatId, MessageId}};
use loaf_view::{Known, Link, Options, View};
use loaf_window::{App, Engine, Go, SCREEN, Tab};
use std::{sync::Arc, time::{Duration, Instant}};
use world::World;

struct Screen { app: App, ctx: Context, began: Instant }

impl Screen {
    fn new(w: &World, engine: bool) -> Self {
        let ctx = Context::default();
        loaf_look::apply(&ctx);
        let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: engine.then(|| w.engine()) }, || {}).unwrap();
        Self { app: App::new(Engine::Real(view)), ctx, began: Instant::now() }
    }
    fn known(&self) -> Arc<Known> { let Engine::Real(v) = &self.app.engine else { unreachable!() }; v.known() }
    fn frame(&mut self, events: Vec<Event>) -> Arc<Known> {
        let known = self.known();
        let input = RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), time: Some(self.began.elapsed().as_secs_f64()), events, ..Default::default() };
        let _ = self.ctx.run(input, |ctx| self.app.frame(ctx, &known, 0));
        known
    }
    /// On a PC at 100% one start of a program can take half a minute.
    fn until(&mut self, what: &str, f: impl Fn(&Known) -> bool) -> Arc<Known> {
        loop {
            let k = self.frame(vec![]);
            if f(&k) { return k; }
            assert!(self.began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nopen {:?}\nsettings {:?}", k.link, k.open.keys(), k.settings);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
fn ready(k: &Known, chats: &[ChatId]) -> bool { k.open.len() == chats.len() && chats.iter().all(|c| k.open.get(c).is_some_and(|o| o.ready)) }

#[test]
fn it_starts_the_engine_and_what_was_open_comes_back() {
    let w = World::new(Talk::Claude, &serde_json::json!({}));
    let said = |text: &str| w.old_chat(vec![EventBody::MessageAdded { message: MessageId::new(), text: text.into(), attachments: vec![] }]);
    let (a, b, c) = (said("one"), said("two"), said("three"));

    let mut s = Screen::new(&w, true);
    let k = s.until("a chat comes up", |k| k.settings.is_some() && k.open.len() == 1 && k.open.values().all(|o| o.ready));
    assert_eq!(k.chats.len(), 3);
    // Not what comes up by itself.
    let first = *k.open.keys().next().unwrap();
    let others: Vec<_> = [a, b, c].into_iter().filter(|c| *c != first).collect();
    s.app.go(Go::Chat(others[0]), &k);
    s.frame(vec![Event::Key { key: Key::Backslash, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::COMMAND }]);
    s.app.go(Go::Chat(others[1]), &k);
    s.app.go(Go::Tab(others[0], Tab::Code), &k);
    // Closed at once: what was just changed is kept all the same.
    let ends = Instant::now();
    s.app.end();
    assert!(ends.elapsed() < Duration::from_secs(8), "{:?}", ends.elapsed());

    // The engine goes on without the window: this one only waits for one.
    for round in 0..2 {
        let mut s = Screen::new(&w, round == 1);
        let k = s.until("both are open again", |k| ready(k, &others));
        let kept = k.settings.as_ref().unwrap()["open"]["panes"].clone();
        assert_eq!((kept["all"][0]["chat"].clone(), kept["all"][0]["tab"].clone(), kept["on"].clone()), (others[0].to_string().into(), "code".into(), 0.into()));
        s.app.end();
        // And again after it was ended by force, when the window starts another.
        if round == 0 { assert!(w.kill_engine()); }
    }
    let mut s = Screen::new(&w, false);
    s.until("it is there", |k| matches!(k.link, Link::On { .. }));
    assert!(w.kill_engine());
    let k = s.until("the loss is seen", |k| !matches!(k.link, Link::On { .. }));
    assert_eq!(k.chats.len(), 3, "what was known stays");
}
