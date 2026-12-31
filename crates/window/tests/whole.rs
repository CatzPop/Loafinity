//! The whole window over a real engine and the fake agent, only through what a user clicks and types: a chat is started, answered from the list and from the
//! chat, two stand side by side, one is stopped and goes on, and what was said is found again. Meanwhile the engine is ended by force again and again.
//! Each frame is looked at: what was said stays on the screen, and stands there once. No window comes up: the frames are drawn into nothing.

#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::{Event, Key, Modifiers, Rect, accesskit::Role, vec2};
use egui_kittest::{Harness, kittest::{NodeT, Queryable}};
use loaf_core::{command::Talk, event::EventBody, ids::ChatId, status::ChatState};
use loaf_view::{Known, Link, Options, View};
use loaf_window::{App, Engine, SCREEN};
use serde_json::json;
use std::{sync::Arc, time::{Duration, Instant}};
use world::World;

/// The list is left of this.
const LIST: f32 = 310.0;

struct Window { app: App, known: Arc<Known>, set_up: bool }
/// `stays`: what has to be on the screen in every frame, each once. `slowest`: of all frames.
struct Screen { h: Harness<'static, Window>, stays: Vec<String>, slowest: Duration }

impl Screen {
    fn new(w: &World) -> Self {
        let view = View::start(Options { pipe: w.pipe.clone(), screen: SCREEN.into(), engine: Some(w.engine()) }, || {}).unwrap();
        // So high that nothing goes out of sight at the top.
        let h = Harness::builder().with_size(vec2(1280.0, 1600.0)).with_step_dt(0.05).build_state(|ctx, w: &mut Window| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
            let Engine::Real(v) = &w.app.engine else { unreachable!() };
            w.known = v.known();
            w.app.frame(ctx, &w.known, 0);
        }, Window { app: App::new(Engine::Real(view)), known: Arc::default(), set_up: false });
        let mut s = Self { h, stays: vec![], slowest: Duration::ZERO };
        s.until("the engine is there", |k| k.told && k.settings.is_some() && k.agents.iter().all(|a| a.found.is_some()));
        // An engine knows the real Claude and Grok too: they would use the plan of whoever runs the tests.
        assert_eq!(s.known().agents.iter().filter(|a| a.found == Some(true)).map(|a| a.id.0.clone()).collect::<Vec<_>>(), ["fake"]);
        s.until("the agent told what it can do", |k| k.agents.iter().any(|a| a.id.0 == "fake" && !a.abilities.models.is_empty()));
        s
    }
    fn known(&self) -> Arc<Known> { self.h.state().known.clone() }
    fn frame(&mut self) {
        let began = Instant::now();
        self.h.step();
        self.slowest = self.slowest.max(began.elapsed());
        for words in &self.stays { let n = self.said(words); assert_eq!(n, 1, "{words:?} is on the screen {n} times\nlink {:?}\n{:#?}", self.h.state().known.link, self.all()); }
    }
    fn frames(&mut self, n: usize) { for _ in 0..n { self.frame(); } }
    /// On a PC at 100% one start of a program can take half a minute.
    #[track_caller]
    fn until_seen(&mut self, what: &str, f: impl Fn(&Self) -> bool) {
        let began = Instant::now();
        loop {
            self.frame();
            if f(self) { return; }
            let k = self.known();
            assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nasked {:?}\nchats {:?}\nthe last of each {:#?}", k.link, k.asked, k.chats, k.open.values().map(|o| o.events.iter().rev().take(14).rev().map(|e| format!("{:?}", e.body)).collect::<Vec<_>>()).collect::<Vec<_>>());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[track_caller]
    fn until(&mut self, what: &str, f: impl Fn(&Known) -> bool) { self.until_seen(what, |s| f(&s.h.state().known)); }

    /// What stands on the screen, and where, for when it isn't as it should be.
    fn all(&self) -> Vec<String> { self.h.query_all_by(|n| n.label().is_some() || n.value().is_some()).map(|n| format!("{:?} {:?} {:?}", n.rect(), n.accesskit_node().label(), n.accesskit_node().value())).collect() }
    /// How often it stands right of the list, not counting the box it may still be typed in.
    fn said(&self, words: &str) -> usize { self.h.query_all_by_label_contains(words).filter(|n| n.rect().left() > LIST).count() }
    fn button(&self, words: &str, there: impl Fn(Rect) -> bool) -> Option<Rect> { self.h.query_all_by_role_and_label(Role::Button, words).map(|n| n.rect()).find(|r| there(*r)) }
    /// As with a mouse: it comes, presses, and lets go, each in a frame of its own.
    #[track_caller]
    fn click(&mut self, words: &str, there: impl Fn(Rect) -> bool) {
        self.until_seen(words, |s| s.button(words, &there).is_some());
        // It may have moved with the last frame.
        let p = self.button(words, &there).unwrap().center();
        self.h.hover_at(p); self.frame();
        self.h.drag_at(p); self.frame();
        self.h.drop_at(p); self.frames(2);
    }
    fn write(&mut self, words: &str) { self.h.event(Event::Text(words.into())); self.frames(2); }
    fn press(&mut self, with: Modifiers, key: Key) { self.h.key_press_modifiers(with, key); self.frames(2); }

    /// On the page for a new chat, which has the keyboard.
    fn start(&mut self, words: &str) -> ChatId {
        let before = self.known().chats.keys().copied().collect::<Vec<_>>();
        self.write(words);
        self.click("Start", |r| r.left() > LIST);
        self.until("it is started, and open", |k| k.open.keys().any(|c| !before.contains(c) && k.chats.contains_key(c)));
        *self.known().open.keys().find(|c| !before.contains(c)).unwrap()
    }
    /// By force, and the view starts another one. What stays is looked at all the time.
    fn crash(&mut self, w: &World) {
        assert!(w.kill_engine());
        self.until("the loss is seen", |k| !matches!(k.link, Link::On { .. }));
        self.until("another engine", |k| matches!(k.link, Link::On { .. }) && k.settings.is_some());
    }
}
fn state(k: &Known, chat: ChatId, is: ChatState) -> bool { k.chats.get(&chat).is_some_and(|c| c.state == is) }
fn asks(k: &Known, chat: ChatId) -> bool { k.chats.get(&chat).is_some_and(|c| !c.asks.is_empty()) }
fn left(r: Rect) -> bool { r.left() < LIST }
fn right(r: Rect) -> bool { r.left() > LIST }

#[test]
fn all_that_a_user_does_with_an_engine_that_crashes() {
    let run = |command: &str| json!({ "tool": { "name": "Bash", "input": { "command": command }, "output": "fine", "ask": true } });
    let w = World::new(Talk::Claude, &json!({ "turns": [
        { "when": "bread", "do": [run("bake"), { "text": "The oven is warm" }] },
        { "when": "garden", "do": [run("water"), { "text": "The beds are wet" }] },
        { "when": "story", "do": [{ "half_text": "Once upon " }, { "wait_for": "go" }, { "text": "a time" }] },
        { "when": "stay", "do": [{ "text": "Here I stay" }, { "hang": "quiet" }] },
        { "when": "break", "do": [{ "text": "It holds so far" }, { "crash": {} }] },
    ] }));
    let mut s = Screen::new(&w);

    // Started, and answered from the list by an engine that didn't hear the question.
    let bread = s.start("Bake bread");
    s.until("the question", |k| asks(k, bread));
    s.crash(&w);
    s.until("the question again", |k| asks(k, bread));
    s.click("Allow", left);
    s.until_seen("the answer", |s| s.said("The oven is warm") == 1);
    s.stays.push("The oven is warm".into());
    s.until("it is done", |k| state(k, bread, ChatState::Done));

    // Another one, answered in the chat.
    s.stays.clear();
    s.press(Modifiers::COMMAND, Key::N);
    let garden = s.start("Water the garden");
    s.until("the question", |k| asks(k, garden));
    s.click("Allow", right);
    s.until_seen("the answer", |s| s.said("The beds are wet") == 1);
    s.stays.push("The beds are wet".into());
    s.until("it is done", |k| state(k, garden, ChatState::Done));

    // Side by side. The new one is on the right, and has the first chat in it, as no other is there.
    s.click("Split", right);
    s.until_seen("both", |s| s.said("The oven is warm") == 1);
    s.stays.push("The oven is warm".into());
    let half = |s: &Screen| s.h.query_all_by_role(Role::MultilineTextInput).map(|n| n.rect()).filter(|r| right(*r)).map(|r| r.left()).fold(0.0, f32::max) - 40.0;
    let right_one = move |x: f32| move |r: Rect| r.left() > x;

    // An engine ends in the middle of a text, twice, and a message is written while there is none.
    let x = half(&s);
    s.click("Send", right_one(x));
    s.write("Tell a story");
    s.press(Modifiers::NONE, Key::Enter);
    s.until_seen("it begins", |s| s.said("Once upon") == 1);
    s.stays.extend(["Tell a story".into(), "Once upon".into()]);
    s.crash(&w);
    assert!(w.kill_engine());
    s.until("the loss is seen", |k| !matches!(k.link, Link::On { .. }));
    s.write("Say it again");
    s.press(Modifiers::NONE, Key::Enter);
    s.until_seen("it is on the screen", |s| s.said("Say it again") >= 1);
    w.go("go");
    s.until("another engine", |k| matches!(k.link, Link::On { .. }));
    s.until_seen("the end of the text", |s| s.said("Once upon a time") == 1);
    s.until("both are done", |k| k.asked.is_empty() && state(k, bread, ChatState::Done));
    assert_eq!((w.taken_up("Tell a story"), w.taken_up("Say it again")), (1, 1));

    // Stopped by the user, and it goes on with the next message.
    s.write("Now stay");
    s.press(Modifiers::NONE, Key::Enter);
    s.until_seen("it works", |s| s.said("Here I stay") == 1);
    s.stays.push("Here I stay".into());
    s.click("Stop", right_one(x));
    s.until("it is stopped", |k| !state(k, bread, ChatState::Working));
    s.write("Go on");
    s.press(Modifiers::NONE, Key::Enter);
    s.until_seen("it goes on", |s| s.said("You said: Go on") == 1);
    s.until("it is done", |k| state(k, bread, ChatState::Done));

    // The agent ends by itself, and the user continues.
    s.write("Now break");
    s.press(Modifiers::NONE, Key::Enter);
    s.until("the agent is gone", |k| state(k, bread, ChatState::Stopped));
    s.crash(&w);
    s.click("Continue", right_one(x));
    s.until("it goes on", |k| state(k, bread, ChatState::Done));
    assert_eq!(s.said("It holds so far"), 1);

    // Found again by what was said, and opened where it stands.
    s.stays.clear();
    s.press(Modifiers::COMMAND, Key::K);
    s.write("wet");
    s.press(Modifiers::NONE, Key::Enter);
    s.until_seen("the chat is open again", |s| s.h.query_by_label("Search names and everything said").is_none() && s.said("The beds are wet") == 1);

    // Nothing is missing in what is known, and nothing is in it twice.
    let k = s.known();
    assert_eq!(k.chats.len(), 2);
    for (chat, all) in [(bread, &["Bake bread", "The oven is warm", "Tell a story", "Once upon a time", "Say it again", "Now stay", "Here I stay", "Go on", "Now break", "It holds so far"][..]), (garden, &["Water the garden", "The beds are wet"])] {
        let said: Vec<_> = k.open[&chat].events.iter().filter_map(|e| match &e.body { EventBody::Text { text, .. } | EventBody::MessageAdded { text, .. } => Some(text.as_str()), _ => None }).collect();
        for words in all { assert_eq!(said.iter().filter(|t| *t == words).count(), 1, "{words}: {said:?}"); }
    }
    println!("the slowest frame took {:?}", s.slowest);
    // It never waits for the engine.
    assert!(s.slowest < Duration::from_secs(5), "{:?}", s.slowest);
}
