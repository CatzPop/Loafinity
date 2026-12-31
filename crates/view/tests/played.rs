//! The view with the played engine of `loaf`'s tests: what a real one does only by bad luck.

mod eye;
#[path = "../../cli/tests/stand_in/engine.rs"]
mod stand_in;

use eye::*;
use loaf_core::{command::*, event::*, ids::*};
use loaf_view::{How, Link};
use serde_json::json;
use stand_in::Engine;
use std::time::{Duration, Instant};

const FOLDER: &str = if cfg!(windows) { r"C:\made-up\shop" } else { "/made-up/shop" };
fn text(n: usize) -> EventBody { EventBody::Text { block: format!("b{n}").as_str().into(), text: format!("line {n}") } }
fn events(k: &loaf_view::Known, chat: ChatId) -> usize { k.open.get(&chat).map_or(0, |o| o.events.len()) }
fn setting(value: u32) -> Command { Command::KeepSetting { screen: "test".into(), name: "size".into(), value: Some(json!(value)) } }
fn trouble(k: &loaf_view::Known, why: &str) -> bool { matches!(&k.link, Link::Trouble { why: w } if w.contains(why)) }

/// An engine with one chat whose turn has begun, and a view that shows it.
async fn shown(e: &Engine) -> (ChatId, Eye) {
    let chat = e.chat(FOLDER);
    e.state().add(chat, EventBody::TurnStarted);
    let eye = Eye::new(&e.pipe, None);
    eye.show(&[chat]);
    eye.until("the chat", |k| events(k, chat) == 1);
    e.until("watched", |s| Engine::watched(s, chat)).await;
    (chat, eye)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_is_there_once_whatever_gets_lost() {
    let e = Engine::start();
    let (chat, eye) = shown(&e).await;
    for n in 0..40 {
        // Every third answer is lost, after the event of the message or with it.
        if n % 3 == 0 { e.state().hang_up_before_answer = true; }
        if n % 5 == 0 { e.state().cut_after = Some(1); }
        eye.say(chat, &format!("message {n}"), When::Soon);
        if n % 4 == 0 { eye.until("it is there", |k| k.asked.is_empty() && events(k, chat) == n + 2); }
    }
    eye.until("all are there", |k| k.asked.is_empty() && events(k, chat) == 41);
    eye.check(true);
    eye.check_said();
    // Two of the same text are two messages.
    for _ in 0..2 { eye.tell(Command::Send { chat, text: "twice".into(), attachments: vec![], when: When::Soon }); }
    eye.until("both are there", |k| k.asked.is_empty() && events(k, chat) == 43);
    // An answer that is wanted stays.
    e.state().hang_up_before_answer = true;
    assert_eq!(eye.ask(Command::Rename { chat, title: "new".into() }), Ok(Reply::Ok));
    assert_eq!(e.state().done.iter().filter(|c| matches!(c, Command::Rename { .. })).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_at_every_event() {
    let e = Engine::start();
    let (chat, eye) = shown(&e).await;
    let mut n = 1;
    for cut in 1..=9 {
        e.until("watched", |s| Engine::watched(s, chat)).await;
        e.state().cut_after = Some(cut);
        for _ in 0..9 { n += 1; e.state().add(chat, text(n)); }
        eye.until("all of them", |k| events(k, chat) == n);
    }
    eye.check(true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hole_never_passes_for_a_whole_chat() {
    let e = Engine::start();
    let (chat, eye) = shown(&e).await;
    e.state().skip_seq = Some(3);
    for n in 2..=5 { e.state().add(chat, text(n)); }
    let k = eye.until("it is told", |k| k.open[&chat].trouble.is_some());
    assert_eq!(events(&k, chat), 2);
    e.state().skip_seq = None;
    eye.again();
    let k = eye.until("the rest", |k| events(k, chat) == 5 && k.open[&chat].trouble.is_none());
    assert!(matches!(k.link, Link::On { .. }));
    // One that is only lost on the way is read again unseen.
    let n = eye.pictures().len();
    e.until("watched", |s| Engine::watched(s, chat)).await;
    e.state().skip_seq = Some(6);
    e.state().add(chat, text(6));
    e.state().skip_seq = None;
    e.state().add(chat, text(7));
    eye.until("both", |k| events(k, chat) == 7);
    assert!(eye.pictures()[n..].iter().all(|k| k.open[&chat].trouble.is_none()));
    eye.check(true);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_cannot_run_or_is_not_there() {
    let mut e = Engine::start();
    let chat = e.chat(FOLDER);
    e.state().bye = Some("the history is damaged".into());
    let eye = Eye::new(&e.pipe, None);
    let k = eye.until("the reason", |k| trouble(k, "the history is damaged"));
    assert!(!k.told && k.settings.is_none());
    // What is asked meanwhile is held.
    eye.show(&[chat]);
    eye.say(chat, "held", When::Soon);
    e.state().bye = None;
    eye.until("it came", |k| k.asked.is_empty() && events(k, chat) == 1);
    eye.check_said();
    e.down().await;
    eye.until("nobody listens", |k| trouble(k, "isn't running"));
    assert_eq!(events(&eye.known(), chat), 1, "what was known stays");
    // One that can't be started says so, and the user need not wait for the next try.
    let gone = loaf_view::Engine { program: std::env::temp_dir().join("made-up/loaf-engine"), env: vec![] };
    let other = Eye::new(&e.pipe, Some(gone));
    other.until("it can't be started", |k| trouble(k, "can't be started"));
    // It tries at 0, 1, 3 and 7 seconds.
    std::thread::sleep(Duration::from_millis(3500));
    let n = other.pictures().len();
    other.again();
    let began = Instant::now();
    other.until("tried at once", |_| other.pictures()[n..].iter().any(|k| trouble(k, "can't be started")));
    assert!(began.elapsed() < Duration::from_secs(2), "{:?}", began.elapsed());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_command_stays_until_it_is_seen() {
    let e = Engine::start();
    let (chat, eye) = shown(&e).await;
    e.state().refuse = Some(Problem::CannotDo);
    let id = eye.tell(Command::Send { chat, text: "no".into(), attachments: vec![], when: When::Soon });
    let k = eye.until("refused", |k| k.asked.get(&id).is_some_and(|a| a.how == How::Refused(Problem::CannotDo)));
    assert_eq!(k.sending(chat).map(|s| s.0).collect::<Vec<_>>(), [id]);
    eye.forget(id);
    eye.until("seen", |k| k.asked.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_counts_at_once_and_never_jumps() {
    let e = Engine::start();
    let eye = Eye::new(&e.pipe, None);
    eye.until("the settings", |k| k.settings.is_some());
    let size = |k: &loaf_view::Known| k.settings.as_ref().and_then(|s| s.get("size").and_then(|v| v.as_u64()));
    for n in 1..=30 {
        if n % 4 == 0 { e.state().hang_up_before_answer = true; }
        eye.tell(setting(n));
    }
    eye.until("all kept", |k| k.asked.is_empty() && size(k) == Some(30));
    let sizes: Vec<_> = eye.pictures().iter().map(|k| size(k).unwrap_or(0)).collect();
    assert!(sizes.is_sorted() && sizes.last() == Some(&30), "{sizes:?}");
    // One that is refused goes back to what the engine has.
    e.state().refuse = Some(Problem::Failed { text: "no".into() });
    let id = eye.tell(setting(99));
    eye.until("back", |k| size(k) == Some(30) && k.asked.get(&id).is_some_and(|a| matches!(a.how, How::Refused(_))));
}

/// The user shows a chat again in which their message was saved long ago, and only its answer was lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_older_than_the_first_page_is_not_on_its_way() {
    let e = Engine::start();
    let (chat, eye) = shown(&e).await;
    eye.show(&[]);
    eye.until("left", |k| k.open.is_empty());
    { let mut s = e.state(); s.hang_up_before_answer = true; s.bye_after_command = Some("not now".into()); }
    eye.tell(Command::Send { chat, text: "long ago".into(), attachments: vec![], when: When::Soon });
    e.until("saved", |s| s.events.len() == 2).await;
    for n in 0..500 { e.state().add(chat, text(n)); }
    e.state().add(chat, EventBody::TurnStarted);
    eye.show(&[chat]);
    std::thread::sleep(Duration::from_millis(100));
    e.state().bye = None;
    let k = eye.until("the newest", |k| events(k, chat) >= 200);
    assert!(k.open[&chat].more);
    eye.until("nothing is on its way", |k| k.asked.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn quitting_without_an_engine_and_finishing() {
    let mut e = Engine::start();
    let (chat, eye) = shown(&e).await;
    e.down().await;
    eye.until("the loss", |k| !matches!(k.link, Link::On { .. }));
    let id = eye.tell(Command::Send { chat, text: "too late".into(), attachments: vec![], when: When::Soon });
    eye.tell(Command::Quit { stop_chats: false });
    let k = eye.until("quit", |k| k.link == Link::Ended);
    assert!(k.asked.len() == 1 && k.asked[&id].how == How::NoAnswer);
    assert!(eye.ask(Command::List).is_err(), "nobody is there to do it");
    e.up();
    eye.again();
    eye.on();
    eye.forget(id);
    // A view that is to end first gets its answers.
    eye.tell(setting(7));
    eye.finish(Duration::from_secs(20));
    assert!(e.state().done.contains(&setting(7)));
}

/// It says one also to a screen it can't tell how things are, and goes on. Only one that is gone has quit.
#[tokio::test(flavor = "multi_thread")]
async fn a_goodbye_does_not_say_that_the_engine_has_quit() {
    let quits = |e: &Engine| e.state().done.iter().filter(|c| matches!(c, Command::Quit { .. })).count();
    let on_its_way = |k: &loaf_view::Known, id| k.link != Link::Ended && k.asked.get(&id).is_some_and(|a| a.how == How::OnItsWay);
    let mut e = Engine::start();
    e.state().bye = Some("can't be read now".into());
    let eye = Eye::new(&e.pipe, None);
    eye.until("the goodbye", |k| trouble(k, "can't be read now"));
    let id = eye.tell(Command::Quit { stop_chats: false });
    std::thread::sleep(Duration::from_millis(1500));
    assert!(on_its_way(&eye.known(), id), "{:?}", eye.known().link);
    // Its answer is lost, and then it is gone.
    { let mut s = e.state(); (s.bye, s.hang_up_before_answer, s.bye_after_command) = (None, true, Some("it ends".into())); }
    e.until("told", |s| s.bye.is_some()).await;
    e.down().await;
    eye.until("quit", |k| k.link == Link::Ended && k.asked.is_empty());
    // The next one was not told anything yet.
    eye.again();
    let id = eye.tell(Command::Quit { stop_chats: true });
    std::thread::sleep(Duration::from_millis(1500));
    assert!(on_its_way(&eye.known(), id), "{:?}", eye.known().link);
    e.state().bye = None;
    e.up();
    eye.until("all are stopped", |k| k.link == Link::Ended && k.asked.is_empty());
    assert_eq!(quits(&e), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_text_again_does_not_hide_the_one_without_an_answer() {
    let mut e = Engine::start();
    let (chat, eye) = shown(&e).await;
    let send = || Command::Send { chat, text: "go on".into(), attachments: vec![], when: When::Soon };
    e.down().await;
    eye.until("the loss", |k| !matches!(k.link, Link::On { .. }));
    let first = eye.tell(send());
    eye.tell(Command::Quit { stop_chats: false });
    eye.until("quit", |k| k.link == Link::Ended);
    e.up();
    eye.again();
    eye.on();
    let second = eye.tell(send());
    let k = eye.until("the second one", |k| events(k, chat) == 2 && !k.asked.contains_key(&second));
    assert_eq!(k.sending(chat).map(|s| s.0).collect::<Vec<_>>(), [first], "it never got there");
    for k in eye.pictures() { assert!(events(&k, chat) < 2 || k.sending(chat).all(|s| s.0 != second), "it is shown twice"); }
}

/// It began long before the events that are here, so only older ones tell that it runs and isn't just being given what to do.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_in_the_background_keeps_what_it_printed() {
    let e = Engine::start();
    let chat = e.chat(FOLDER);
    let piece = |tool: &str, piece: &str| Live::Tool { tool: tool.into(), piece: piece.into() };
    let ended = |end| EventBody::TurnEnded { end, need: None };
    {
        let mut s = e.state();
        for n in 0..100 { s.add(chat, text(n)); }
        s.add(chat, EventBody::RunStarted { run: RunId::new(), resumed: false });
        s.add(chat, EventBody::ToolStarted { tool: "old".into(), name: "Bash".into(), what: ToolKind::Command, title: "t".into(), input: json!({}) });
        for n in 100..800 { s.add(chat, text(n)); }
        s.add(chat, ended(TurnEnd::Finished));
        s.add(chat, EventBody::TurnStarted);
    }
    let eye = Eye::new(&e.pipe, None);
    eye.show(&[chat]);
    e.until("watched", |s| Engine::watched(s, chat)).await;
    for l in [piece("old", "one "), piece("cut", "{")] { e.state().live(chat, l); }
    eye.until("both are there", |k| k.open.get(&chat).is_some_and(|c| c.writing.len() == 2));
    e.state().add(chat, ended(TurnEnd::Stopped));
    e.state().live(chat, piece("old", "two"));
    let k = eye.until("it is known what they are", |k| k.open[&chat].writing.len() == 1);
    assert_eq!(k.open[&chat].writing[0].live, piece("old", "one two"));
    assert!(k.open[&chat].more, "no more is read than has to be");
    eye.check(true);
}

/// Without a connection it isn't known yet whether an engine runs, so it must not be said that it has quit.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_is_told_to_quit_also_while_the_connection_is_made() {
    let quits = |e: &Engine| e.state().done.iter().filter(|c| matches!(c, Command::Quit { .. })).count();
    for stop_chats in [false, true] {
        let e = Engine::start();
        e.state().slow_hello = Some(Duration::from_secs(1));
        let eye = Eye::new(&e.pipe, None);
        eye.tell(Command::Quit { stop_chats });
        eye.until("quit", |k| k.link == Link::Ended && k.asked.is_empty());
        assert_eq!(quits(&e), 1);
        // The answer gets lost, and it is still there: it is asked again.
        let e = Engine::start();
        let (chat, eye) = shown(&e).await;
        { let mut s = e.state(); s.hang_up_before_answer = true; s.refuse = Some(Problem::Failed { text: "one can't be ended".into() }); }
        let id = eye.tell(Command::Quit { stop_chats });
        let k = eye.until("refused", |k| k.asked.get(&id).is_some_and(|a| matches!(a.how, How::Refused(_))));
        assert!(matches!(k.link, Link::On { .. }) && events(&k, chat) == 1);
    }
}

/// Nobody answered it before the engine was told to quit, and it had been done all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_without_an_answer_that_turns_up_is_not_shown_twice() {
    let mut e = Engine::start();
    let (chat, eye) = shown(&e).await;
    { let mut s = e.state(); s.hang_up_before_answer = true; s.bye_after_command = Some("it ends".into()); }
    eye.say(chat, "saved", When::Soon);
    e.until("saved", |s| s.events.len() == 2).await;
    eye.tell(Command::Quit { stop_chats: false });
    e.down().await;
    let k = eye.until("quit", |k| k.link == Link::Ended);
    assert_eq!(k.sending(chat).count(), 1);
    e.state().bye = None;
    e.up();
    eye.again();
    let k = eye.until("it is there", |k| events(k, chat) == 2);
    assert_eq!(k.sending(chat).count(), 0);
    eye.check(true);
}
