//! A view as a screen has it, that keeps every picture the view gave out. What must be right in all of them is looked at in [`Eye::check`].
#![allow(dead_code, reason = "no test file uses all of it")]

use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use loaf_view::*;
use std::{collections::BTreeSet, sync::{Arc, Mutex}, time::{Duration, Instant}};

/// Only a failure waits this long: on a PC at 100% one start of a program can take half a minute.
pub const SOON: Duration = Duration::from_secs(120);

pub struct Eye { view: Arc<Mutex<Option<View>>>, all: Arc<Mutex<Vec<Arc<Known>>>>, /** Messages of this screen, each with a text of its own. */ said: Mutex<Vec<(ChatId, String)>> }

impl Eye {
    pub fn new(pipe: &str, engine: Option<Engine>) -> Self {
        let (view, all) = (Arc::new(Mutex::new(None::<View>)), Arc::new(Mutex::new(vec![])));
        let (v, a) = (view.clone(), all.clone());
        // Held meanwhile, so that the first picture isn't missed.
        let mut place = view.lock().unwrap();
        // On the view's own thread, so none is missed.
        *place = Some(View::start(Options { pipe: pipe.into(), screen: "test".into(), engine }, move || if let Some(v) = &*v.lock().unwrap() { a.lock().unwrap().push(v.known()); }).unwrap());
        drop(place);
        Self { view, all, said: Mutex::default() }
    }
    fn view<T>(&self, f: impl FnOnce(&View) -> T) -> T { f(self.view.lock().unwrap().as_ref().unwrap()) }

    pub fn known(&self) -> Arc<Known> { self.view(View::known) }
    pub fn tell(&self, c: Command) -> CommandId { self.view(|v| v.tell(c)) }
    pub fn show(&self, chats: &[ChatId]) { self.view(|v| v.show(chats.iter().copied())); }
    pub fn older(&self, chat: ChatId) { self.view(|v| v.older(chat)); }
    pub fn reach(&self, chat: ChatId, seq: u64) { self.view(|v| v.reach(chat, seq)); }
    pub fn again(&self) { self.view(View::again); }
    pub fn forget(&self, id: CommandId) { self.view(|v| v.forget(id)); }
    pub fn finish(self, within: Duration) { let v = self.view.lock().unwrap().take().unwrap(); v.finish(within); }

    /// Asks, and waits for the answer.
    pub fn ask(&self, c: Command) -> Result<Reply, Problem> {
        let id = self.view(|v| v.ask(c.clone()));
        let k = self.until(&format!("the answer to {c:?}"), |k| k.asked.get(&id).is_some_and(|a| a.how != How::OnItsWay));
        self.forget(id);
        match k.asked[&id].how.clone() { How::Done(r) => Ok(r), How::Refused(p) => Err(p), h => panic!("{c:?}: {h:?}") }
    }
    /// A message; its text must be of this message only.
    pub fn say(&self, chat: ChatId, text: &str, when: When) -> CommandId {
        self.said.lock().unwrap().push((chat, text.into()));
        self.tell(Command::Send { chat, text: text.into(), attachments: vec![], when })
    }

    pub fn until(&self, what: &str, f: impl Fn(&Known) -> bool) -> Arc<Known> { self.until_or(what, f, String::new) }
    pub fn until_or(&self, what: &str, f: impl Fn(&Known) -> bool, more: impl Fn() -> String) -> Arc<Known> {
        let began = Instant::now();
        loop {
            let k = self.known();
            if f(&k) { return k; }
            assert!(began.elapsed() < SOON, "never: {what}\nlink {:?}\nchats {:#?}\nopen {:#?}\nasked {:#?}\n{}", k.link, k.chats, k.open, k.asked, more());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    pub fn on(&self) -> Arc<Known> { self.until("the engine is there", |k| matches!(k.link, Link::On { .. })) }
    /// The chat has done all it was told, and shows it. (What was just told may not be in a picture at all yet.)
    pub fn done(&self, k: &Known, chat: ChatId) -> bool {
        let here = |text: &str| k.open[&chat].events.iter().any(|e| matches!(&e.body, EventBody::MessageAdded { text: t, .. } if t == text));
        done(k, chat) && self.said.lock().unwrap().iter().all(|(c, t)| *c != chat || here(t))
    }
    /// All pictures until now.
    pub fn pictures(&self) -> Vec<Arc<Known>> { self.all.lock().unwrap().clone() }

    /// In each picture for itself: no hole, nothing twice, and each message of this screen in one place only. And from each to the next: nothing that was
    /// there is gone or shorter. `stays`: the chats are shown the whole time.
    #[track_caller]
    pub fn check(&self, stays: bool) {
        let (all, said) = (self.pictures(), self.said.lock().unwrap().clone());
        assert!(!all.is_empty());
        let mut seen = BTreeSet::new();
        for (n, k) in all.iter().enumerate() {
            for (id, o) in &k.open {
                let seqs: Vec<u64> = o.events.iter().map(|e| e.seq).collect();
                assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "picture {n}: a hole in {seqs:?}");
                assert!(!o.ready || o.more || o.events.is_empty() || o.first() == 1, "picture {n}: it begins at {} and says that's all", o.first());
                let added: Vec<_> = o.events.iter().filter_map(|e| match &e.body { EventBody::MessageAdded { message, .. } => Some(*message), _ => None }).collect();
                assert_eq!(added.iter().collect::<BTreeSet<_>>().len(), added.len(), "picture {n}: a message twice");
                for (i, (_, text)) in said.iter().enumerate().filter(|(_, s)| s.0 == *id) {
                    let here = o.events.iter().filter(|e| matches!(&e.body, EventBody::MessageAdded { text: t, .. } if t == text)).count();
                    let on_its_way = k.sending(*id).filter(|(_, a)| matches!(&a.command, Command::Send { text: t, .. } if t == text)).count();
                    assert!(here + on_its_way <= 1, "picture {n}: {text:?} is {here} times among the events and {on_its_way} times on its way");
                    if here + on_its_way == 1 { seen.insert(i); } else { assert!(!seen.contains(&i) || !stays, "picture {n}: {text:?} is gone"); }
                }
                let Some(before) = n.checked_sub(1).and_then(|n| all[n].open.get(id)).filter(|b| b.ready && stays) else { continue };
                assert!(o.ready && o.last() >= before.last() && o.first() <= before.first(), "picture {n}: from {}-{} to {}-{}, ready {}", before.first(), before.last(), o.first(), o.last(), o.ready);
                if o.first() == before.first() {
                    let (was, is) = (shown(before), shown(o));
                    assert!(is.starts_with(&was), "picture {n}: not a longer text than before.\nbefore: {was:?}\nafter: {is:?}");
                }
            }
        }
    }
    /// Each message of this screen is among the events now, once.
    #[track_caller]
    pub fn check_said(&self) {
        let k = self.known();
        for (chat, text) in self.said.lock().unwrap().iter() {
            assert_eq!(k.open[chat].events.iter().filter(|e| matches!(&e.body, EventBody::MessageAdded { text: t, .. } if t == text)).count(), 1, "{text:?}");
        }
        assert!(k.asked.is_empty(), "{:?}", k.asked);
    }
}
/// The view may only end; nobody waits for its thread.
impl Drop for Eye { fn drop(&mut self) { if let Ok(mut v) = self.view.lock() { v.take(); } } }

/// All that the agent wrote, as a user sees it: finished blocks and what is being written.
pub fn shown(o: &OpenChat) -> String {
    let written = o.writing.iter().filter_map(|w| match &w.live { Live::Text { piece, .. } => Some(piece.as_str()), _ => None });
    o.events.iter().filter_map(|e| match &e.body { EventBody::Text { text, .. } => Some(text.as_str()), _ => None }).chain(written).collect::<Vec<_>>().join("\n")
}
pub fn state(k: &Known, chat: ChatId) -> Option<ChatState> { k.chats.get(&chat).map(|c| c.state) }
/// Nothing is asked, and the chat is done with all it was told, as far as this screen shows it.
fn done(k: &Known, chat: ChatId) -> bool {
    let open = |s: &MessageState| !matches!(s, MessageState::Answered | MessageState::TakenBack);
    k.asked.is_empty() && state(k, chat) == Some(ChatState::Done) && k.open.get(&chat).is_some_and(|o| o.ready && o.writing.is_empty() && !o.messages.values().any(open) && matches!(o.events.iter().rev().find(|e| matches!(e.body, EventBody::TurnStarted | EventBody::TurnEnded { .. })).map(|e| &e.body), Some(EventBody::TurnEnded { .. })))
}
