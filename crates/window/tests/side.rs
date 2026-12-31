//! The list of chats over a real view: what it says when the engine refuses, does only a part, or doesn't answer. First with the played engine of `loaf`'s
//! tests, which does on demand what a real one does only by bad luck, then with a real engine and the fake agent. No window: the frames are drawn into nothing.

#[path = "../../cli/tests/stand_in/engine.rs"]
mod stand_in;
#[allow(dead_code, reason = "the tests of the view use the rest")]
#[path = "../../view/tests/world/mod.rs"]
mod world;

use egui::{Pos2, Rect, vec2};
use egui_kittest::kittest::Queryable;
use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use loaf_view::{How, Known, Link, Options, View};
use loaf_window::{App, Engine, SCREEN, scene};
use serde_json::json;
use std::{sync::Arc, time::{Duration, Instant}};

/// Seconds an order counts that the engine says nothing about, as `TOLD` in `side.rs`.
const TOLD: f64 = 2.0;

struct World { app: App, set_up: bool }
type Harness = egui_kittest::Harness<'static, World>;

/// The window over a view of this pipe. A frame takes a tenth of a second of its own time, however long it really is.
struct Screen(Harness);

impl Screen {
    fn new(pipe: &str, engine: Option<loaf_view::Engine>) -> Self {
        let app = App::new(Engine::Real(View::start(Options { pipe: pipe.into(), screen: SCREEN.into(), engine }, || {}).unwrap()));
        let h = Harness::builder().with_size(vec2(1280.0, 800.0)).with_step_dt(0.1).build_state(|ctx, w: &mut World| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
            let known = view(w).known();
            w.app.frame(ctx, &known, scene::NOW);
        }, World { app, set_up: false });
        let mut s = Self(h);
        s.until("it is connected", |k| matches!(k.link, Link::On { .. }) && k.settings.is_some());
        s
    }
    fn view(&self) -> &View { view(self.0.state()) }
    fn frames(&mut self, n: usize) { self.0.run_steps(n); }
    fn time(&self) -> f64 { self.0.ctx.input(|i| i.time) }
    /// No frame is drawn meanwhile, so the time of the window stands still. On a PC at 100% one start of a program can take half a minute.
    fn until(&mut self, what: &str, f: impl Fn(&Known) -> bool) -> Arc<Known> {
        let began = Instant::now();
        loop {
            let k = self.view().known();
            if f(&k) { self.frames(2); return k; }
            assert!(began.elapsed() < Duration::from_secs(120), "never: {what}\nlink {:?}\nasked {:?}\nchats {:?}", k.link, k.asked, k.chats);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// What the frame keeps and tells by itself is done, so the next command is one of the list.
    /// Only a frame reads an answer, and one can come after the first forty.
    fn quiet(&mut self) {
        let began = Instant::now();
        loop {
            self.frames(40);
            let k = self.view().known();
            if k.asked.values().all(|a| a.command == Command::AskAgent { agent: "fake".into() }) { return self.frames(2); }
            assert!(began.elapsed() < Duration::from_secs(120), "never: all is told\nlink {:?}\nasked {:?}\nchats {:?}", k.link, k.asked, k.chats);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn find(&self, words: &str) -> Option<Rect> { self.0.query_all_by_label_contains(words).map(|n| n.rect()).find(|r| r.left() < 310.0) }
    fn at(&self, words: &str) -> Rect { self.find(words).unwrap_or_else(|| panic!("{words} isn't in the list")) }
    fn says(&self, words: &str) -> bool { self.find(words).is_some() }
    fn click_at(&mut self, p: Pos2) { let h = &mut self.0; h.hover_at(p); h.step(); h.drag_at(p); h.step(); h.drop_at(p); h.run_steps(2); }
    fn click(&mut self, words: &str) { let p = self.at(words).center(); self.click_at(p); }
    /// Something that says just this.
    fn pick(&mut self, words: &str) { let p = self.0.query_all_by_label(words).map(|n| n.rect()).find(|r| r.left() < 310.0).unwrap_or_else(|| panic!("no {words}")).center(); self.click_at(p); }
    fn menu(&mut self, project: &str, words: &str) { self.click(project); self.frames(2); self.pick(words); }
    fn above(&self, a: &str, b: &str) -> bool { self.at(a).top() < self.at(b).top() }
}
fn view(w: &World) -> &View { let Engine::Real(v) = &w.app.engine else { unreachable!() }; v }

/// An engine with five projects, `shop-0` to `shop-4`, each with a chat, `chat 0` to `chat 4`, that is done.
fn five() -> (stand_in::Engine, Vec<ChatId>) {
    let e = stand_in::Engine::start();
    let chats: Vec<_> = (0..5).map(|n| e.chat(&std::env::temp_dir().join(format!("made-up/shop-{n}")).to_string_lossy())).collect();
    let mut s = e.state();
    for (n, p) in (0..).zip(&mut s.picture.projects) { p.place = n; }
    for (n, c) in chats.iter().enumerate() { let l = s.line(*c); (l.title, l.state) = (format!("chat {n}"), ChatState::Done); }
    drop(s);
    (e, chats)
}
fn failed(why: &str) -> Problem { Problem::Failed { text: why.into() } }
/// The view has it. Fifty frames can be over before that on a busy PC, and then the list no longer waits for it.
fn held(k: &Known) -> bool { k.asked.values().any(|a| a.how == How::OnItsWay) }
fn refused(k: &Known) -> bool { k.asked.values().any(|a| matches!(a.how, How::Refused(_))) }

#[tokio::test(flavor = "multi_thread")]
async fn an_order_holds_until_the_engine_refuses_it_and_the_next_try_takes_the_line_away() {
    let (mut e, _) = five();
    let mut s = Screen::new(&e.pipe, None);
    s.quiet();
    assert!(s.above("shop-1", "shop-2"));

    e.state().refuse = Some(failed("the disk is full"));
    let began = s.time();
    s.menu("shop-1", "Move down");
    s.until("refused", refused);
    assert!(s.time() - began < TOLD, "it doesn't wait for that");
    assert!(s.above("shop-1", "shop-2"), "it jumps back at once");
    assert!(s.says("The project wasn't moved: the disk is full."));
    // It stays until it is read or tried again.
    s.frames(50);
    assert!(s.says("The project wasn't moved"));

    e.down().await;
    s.until("the loss", |k| !matches!(k.link, Link::On { .. }));
    s.menu("shop-1", "Move down");
    s.until("it is held", held);
    s.frames(50);
    assert!(s.above("shop-2", "shop-1"), "on its way, however long that takes");
    assert!(!s.says("The project wasn't moved"), "how it went the last time is of no use any more");
    e.up();
    s.view().again();
    s.until("done", |k| matches!(k.link, Link::On { .. }) && k.asked.is_empty());
    s.frames(5);
    assert!(!s.says("The project wasn't moved"));
    assert_eq!(e.state().done.iter().filter(|c| matches!(c, Command::OrderProjects { .. })).count(), 1);

    // Two at once are said one after the other.
    s.quiet();
    for project in ["shop-3", "shop-4"] {
        e.state().refuse = Some(failed(&format!("no to {project}")));
        s.menu(project, "Remove from the list");
        s.until("refused", |k| k.asked.values().any(|a| a.how == How::Refused(failed(&format!("no to {project}")))));
    }
    assert!(s.says("The project wasn't removed: no to shop-3.") && !s.says("no to shop-4"));
    s.pick("OK");
    s.frames(3);
    assert!(!s.says("no to shop-3") && s.says("The project wasn't removed: no to shop-4."));
    s.pick("OK");
    s.until("both are read", |k| k.asked.is_empty());
    assert!(!s.says("wasn't removed") && s.says("shop-3") && s.says("shop-4"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pause_says_that_it_is_on_its_way_what_it_left_out_and_that_nobody_answered() {
    let (mut e, chats) = five();
    // These wait for the user, so the played engine leaves them as they are.
    let asks = |c: ChatId| EventBody::Asked { ask: Ask { id: format!("ask-{c}").as_str().into(), tool: None, title: "Run a command".into(), details: "npm test".into(), what: AskWhat::Approval { options: vec![], deny_with_reason: false } } };
    for c in &chats[..4] { e.state().add(*c, asks(*c)); }
    let mut s = Screen::new(&e.pipe, None);
    s.quiet();
    s.click("Pause all");
    s.until("the answer", |k| k.asked.values().any(|a| matches!(a.how, How::Done(Reply::Did { .. }))));
    assert!(s.says("Can still go on by itself: chat 0, chat 1, chat 2, 1 more."));
    s.pick("OK");
    s.until("read", |k| k.asked.is_empty());
    assert!(!s.says("Can still go on"));

    // It is held while there is no engine.
    e.down().await;
    s.until("the loss", |k| !matches!(k.link, Link::On { .. }));
    s.click("Pause all");
    s.until("it is held", held);
    s.frames(50);
    assert!(s.says("Pausing") && !s.says("Pause all"), "it can't be asked twice");
    // The user quits: nobody will ever answer.
    s.view().tell(Command::Quit { stop_chats: false });
    s.until("quit", |k| k.link == Link::Ended);
    assert!(s.says("Not everything was paused: the engine didn't say whether it is done."));
    assert!(s.says("Pause all") && !s.says("Pausing"));

    // Back again, with what the first pause did: that one goes on, and the line is gone with the new try.
    e.state().add(chats[4], asks(chats[4]));
    e.up();
    s.view().again();
    s.until("the paused chat", |k| matches!(k.link, Link::On { .. }) && k.chats[&chats[4]].paused);
    assert!(s.says("Not everything was paused"));
    s.click("Go on with all");
    s.until("the answer", |k| k.asked.values().any(|a| a.command == Command::GoOn && matches!(a.how, How::Done(_))));
    assert!(s.says("Still paused: chat 4.") && !s.says("Not everything was paused"));
}

#[test]
fn a_real_engine_and_the_list_agree() {
    let tool = json!({ "tool": { "name": "Bash", "input": { "command": "echo hi" }, "output": "hi", "ask": true } });
    let w = world::World::new(Talk::Claude, &json!({ "turns": [{ "when": "use", "do": [tool, { "text": "used it" }, { "hang": "quiet" }] }] }));
    // An engine always knows Claude and Grok, and the page for a new chat asks those that are there what they can do. So its PATH leads nowhere.
    let mut engine = w.engine();
    engine.env.push(("PATH".into(), w.shop().into()));
    let mut s = Screen::new(&w.pipe, Some(engine));
    s.view().tell(Command::Start { agent: "fake".into(), folder: w.shop(), text: Some("use it".into()), attachments: vec![], model: None, effort: None, permissions: Permissions::default(), folders: vec![] });
    let k = s.until("the question", |k| k.chats.values().any(|c| !c.asks.is_empty()));
    let chat = *k.chats.keys().next().unwrap();
    let state = |k: &Known, is| k.chats[&chat].state == is;
    // It must have stood there for a moment.
    s.frames(10);
    s.click("Allow");
    s.until("it works", |k| state(k, ChatState::Working) && k.chats[&chat].asks.is_empty());
    assert!(!s.says("Allow") && s.says("Nothing waits for you"));

    // The folder's name, above the chat.
    s.menu("shop", "Remove from the list");
    s.until("refused", refused);
    assert!(s.says("The project wasn't removed: ") && s.says("close that chat first"));
    s.pick("OK");
    s.quiet();

    s.menu("shop", "Rename");
    s.0.event(egui::Event::Text(" 2".into()));
    s.frames(2);
    s.0.key_press_modifiers(egui::Modifiers::NONE, egui::Key::Enter);
    s.frames(2);
    s.until("the new name", |k| k.projects.values().any(|p| p.name == "shop 2"));
    assert!(s.says("shop 2"));

    s.click("Pause all");
    s.until("paused", |k| k.chats[&chat].paused && !state(k, ChatState::Working));
    s.quiet();
    assert!(s.says("Paused") && !s.says("Pause all") && !s.says("Can still go on"));
    s.click("Go on with all");
    s.until("it goes on", |k| !k.chats[&chat].paused);
    s.quiet();
    assert!(s.says("Pause all") && !s.says("Still paused"));
    s.view().tell(Command::Quit { stop_chats: true });
    s.until("quit", |k| k.link == Link::Ended);
    w.engine_ends();
}
