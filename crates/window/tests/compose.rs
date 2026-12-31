//! The box under a chat over a real engine and the fake agent: a picture that is dropped goes along, and what isn't sent is there at the next start.
//! No window comes up: the frames are drawn into nothing. Nothing is sent but to a chat of the fake agent.

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::{Context, Event, Id, Key, Modifiers, RawInput, Rect, vec2};
use loaf_core::{command::Talk, event::{Attachment, EventBody, TurnEnd}, ids::ChatId};
use loaf_view::{Known, Options, View};
use loaf_window::{App, Engine, Go, SCREEN, Tab};
use std::{sync::Arc, time::{Duration, Instant}};

struct Screen { app: App, ctx: Context, chat: ChatId, began: Instant }

impl Screen {
    /// With this chat open.
    fn new(w: &world::World, chat: ChatId) -> Self {
        let (ctx, mut engine) = (Context::default(), w.engine());
        loaf_look::apply(&ctx);
        engine.env.push(("PATH".into(), w.shop().into()));
        let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: Some(engine) }, || {}).unwrap();
        let mut s = Self { app: App::new(Engine::Real(view)), ctx, chat, began: Instant::now() };
        s.until("the chat comes up", |k| k.settings.is_some() && k.open.get(&chat).is_some_and(|o| o.ready));
        s
    }
    fn frame(&mut self, input: RawInput) -> Arc<Known> {
        let Engine::Real(v) = &self.app.engine else { unreachable!() };
        let known = v.known();
        let input = RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))), time: Some(self.began.elapsed().as_secs_f64()), ..input };
        let _ = self.ctx.run(input, |ctx| self.app.frame(ctx, &known, 0));
        known
    }
    fn events(&mut self, events: Vec<Event>) { self.frame(RawInput { events, ..Default::default() }); }
    fn write(&mut self, words: &str) {
        self.ctx.memory_mut(|m| m.request_focus(Id::new(("message", self.chat))));
        self.events(vec![]);
        self.events(vec![Event::Text(words.into())]);
    }
    fn enter(&mut self) { self.events(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]); }
    /// On a PC at 100% one start of a program can take half a minute.
    fn until(&mut self, what: &str, f: impl Fn(&Known) -> bool) {
        let began = Instant::now();
        loop {
            let k = self.frame(RawInput::default());
            if f(&k) { return; }
            assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nsettings {:?}\nasked {:?}\nopen {:?}", k.link, k.settings, k.asked.values().map(|a| &a.how).collect::<Vec<_>>(), k.open);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
/// The files that went with this message.
fn with(k: &Known, words: &str) -> Option<Vec<Attachment>> { k.open.values().flat_map(|o| o.events.iter()).find_map(|e| match &e.body { EventBody::MessageAdded { text, attachments, .. } if text == words => Some(attachments.clone()), _ => None }) }
fn draft(k: &Known, chat: ChatId) -> Option<String> { k.settings.as_ref()?.get(&format!("draft {chat}"))?["text"].as_str().map(String::from) }

#[test]
fn a_picture_goes_along_and_what_is_not_sent_comes_back() {
    let w = world::World::new(Talk::Claude, &serde_json::json!({}));
    let chat = w.old_chat(vec![EventBody::TurnStarted, EventBody::TurnEnded { end: TurnEnd::Finished, need: None }]);
    let (shot, note) = (w.shop().join("shot.png"), w.shop().join("note.txt"));
    image::RgbaImage::new(300, 200).save(&shot).unwrap();
    std::fs::write(&note, "hello").unwrap();

    let mut s = Screen::new(&w, chat);
    s.write("look at these");
    s.frame(RawInput { dropped_files: [&shot, &note].map(|p| egui::DroppedFile { path: Some(p.clone()), ..Default::default() }).into(), ..Default::default() });
    s.enter();
    // The user looks at something else before the engine has the picture.
    s.app.go(Go::Tab(chat, Tab::Code), &s.known());
    s.until("it goes out", |k| with(k, "look at these").is_some_and(|a| matches!(&a[..], [Attachment::Path { .. }, Attachment::Image { .. }] | [Attachment::Image { .. }, Attachment::Path { .. }])));
    s.until("the agent answers", |k| k.open[&chat].events.iter().any(|e| matches!(&e.body, EventBody::Text { text, .. } if text.contains("look at these"))));

    // Closed at once after the last letter.
    s.app.go(Go::Tab(chat, Tab::Chat), &s.known());
    s.write("not sent yet");
    s.app.end();
    let mut s = Screen::new(&w, chat);
    assert_eq!(draft(&s.known(), chat).as_deref(), Some("not sent yet"));
    // Another engine has it too, and what is sent doesn't come back.
    assert!(w.kill_engine());
    s.until("the loss is seen", |k| !matches!(k.link, loaf_view::Link::On { .. }));
    s.write("!");
    s.until("it is kept", |k| draft(k, chat).is_some_and(|d| d.contains('!')));
    s.enter();
    s.until("it goes out", |k| k.asked.is_empty() && draft(k, chat).is_none() && k.open[&chat].events.iter().any(|e| matches!(&e.body, EventBody::MessageAdded { text, .. } if text.contains("not sent yet"))));
    s.app.end();
    let s = Screen::new(&w, chat);
    assert_eq!(draft(&s.known(), chat), None);
    s.app.end();
}

impl Screen { fn known(&self) -> Arc<Known> { let Engine::Real(v) = &self.app.engine else { unreachable!() }; v.known() } }
