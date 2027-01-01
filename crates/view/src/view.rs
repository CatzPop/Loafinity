//! The thread that holds the connection and keeps the picture.
//!
//! How nothing is lost or doubled:
//! - A command stays in `asked` until its answer is here. After a loss it goes out again under the same id, and the engine does it once.
//! - Every connection begins with a whole picture. For each chat that is shown the engine is asked for the last event that is here; when it still has
//!   that one, only what came after it follows. Else the chat is read anew.
//! - Events of a chat count only from the answer to `Watch` on, and only in a row. What came before that comes again with it.

use crate::{Engine, GitLine, Known, List, OpenChat, chat::Fit, client::{Greeted, greet}, git::Git, known::{Asked, How, Link}};
use loaf_core::{command::*, event::*, ids::*};
use loaf_pipe::{ReadError, Reader, Writer};
use std::{collections::{BTreeMap, HashMap, VecDeque}, io, pin::pin, sync::{Arc, Mutex, PoisonError}, thread::JoinHandle, time::Duration};
use tokio::{sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel}, time::{Instant, sleep, sleep_until}};

/// So many events of a chat at once.
const PAGE: u32 = 200;
/// Between two pictures: nobody sees more.
const FRAME: Duration = Duration::from_millis(8);
/// An engine that is there gets so long for its hello, and for an answer that only needs a look.
const HELLO: Duration = Duration::from_secs(30);
const LOOK: Duration = Duration::from_secs(60);
/// After a loss another engine may be coming already, for example a newer one.
const GRACE: Duration = Duration::from_secs(1);
/// The longest time between two starts of an engine that doesn't stay.
const MOST: Duration = Duration::from_secs(30);
/// Without an engine for so long, the user is told.
const PATIENCE: Duration = Duration::from_secs(10);

pub struct Options {
    /// See [`crate::default_pipe`].
    pub pipe: String,
    /// Which kind of screen it is, `window` or `phone`: its settings are kept under that name.
    pub screen: String,
    /// `None`: an engine that isn't there is only waited for.
    pub engine: Option<Engine>,
}

enum Todo { Do { id: CommandId, command: Command, keep: bool }, Forget(CommandId), Show(Vec<ChatId>), Older(ChatId), Reach(ChatId, u64), Again, Git(ProjectId, Option<GitLine>), Finish(Instant) }

pub struct View { todo: UnboundedSender<Todo>, known: Arc<Mutex<Arc<Known>>>, thread: JoinHandle<()> }

impl View {
    /// `changed` is called on the view's thread whenever there is a new [`Known`]; it must not wait.
    pub fn start(options: Options, changed: impl Fn() + Send + 'static) -> io::Result<Self> {
        let (todo, rx) = unbounded_channel();
        let known: Arc<Mutex<Arc<Known>>> = Arc::default();
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let (tx, shared) = (todo.downgrade(), known.clone());
        let git = Git::new(Box::new(move |project, line| if let Some(t) = tx.upgrade() { t.send(Todo::Git(project, line)).ok(); }));
        let thread = std::thread::Builder::new().name("view".into()).spawn(move || {
            let w = Worker { o: options, shared, changed: Box::new(changed), known: Known::default(), dirty: false, list_dirty: false, shown: Instant::now(), todo: rx, follow: BTreeMap::new(), out: None, looks: HashMap::new(), follows: 0, sent: HashMap::new(), next_start: Instant::now(), again: false, since: Instant::now(), started: None, told_to_quit: false, pause: GRACE, finish: None, git };
            runtime.block_on(w.run());
        })?;
        Ok(Self { todo, known, thread })
    }

    /// The last picture. The lock is only ever held to swap a pointer.
    pub fn known(&self) -> Arc<Known> { self.known.lock().unwrap_or_else(PoisonError::into_inner).clone() }

    fn send(&self, t: Todo) { self.todo.send(t).ok(); }
    fn command(&self, command: Command, keep: bool) -> CommandId { let id = CommandId::new(); self.send(Todo::Do { id, command, keep }); id }
    /// Do this. It is in [`Known::asked`] until it is done; when it is refused, until [`View::forget`].
    pub fn tell(&self, command: Command) -> CommandId { self.command(command, false) }
    /// The same, and the answer stays there too.
    pub fn ask(&self, command: Command) -> CommandId { self.command(command, true) }
    /// The user or the screen has seen how it ended. One that hasn't gone out yet, because there is no engine, is taken back with this.
    pub fn forget(&self, id: CommandId) { self.send(Todo::Forget(id)); }
    /// The chats that are on the screen now, all of them. Of the others only the line in the list is known.
    pub fn show(&self, chats: impl IntoIterator<Item = ChatId>) { self.send(Todo::Show(chats.into_iter().collect())); }
    /// The next older events of a chat that is shown.
    pub fn older(&self, chat: ChatId) { self.send(Todo::Older(chat)); }
    /// Older events until this one is there, for example what a search found.
    pub fn reach(&self, chat: ChatId, seq: u64) { self.send(Todo::Reach(chat, seq)); }
    /// Try again now: to start the engine, and to read chats that couldn't be read.
    pub fn again(&self) { self.send(Todo::Again); }
    /// Ends the thread when all that was asked is answered, at the latest after this time. (A view that is only dropped ends at once.)
    pub fn finish(self, within: Duration) { self.send(Todo::Finish(Instant::now() + within)); self.thread.join().ok(); }
}

/// How far a chat that is shown is on this connection.
#[derive(Default)]
struct Follow { /** One that was left and is shown again is another one: old answers don't count for it. */ nr: u64, state: Step, older: bool, page: Option<u32>, /** So often in a row the connection was lost before a page came. */ lost: u8, /** Events are wanted from here on. */ reach: Option<u64>, holes: u8 }
#[derive(Default, PartialEq)]
enum Step { #[default] Not, Reading, All }

/// What the view itself asked on this connection.
#[derive(Clone, Copy, PartialEq)]
enum Look { Newest(ChatId), Older(ChatId), /** Is the last event we have still there? */ Check(ChatId), Watch(ChatId), Settings, Nothing }

impl Look { fn chat(self) -> Option<ChatId> { match self { Self::Newest(c) | Self::Older(c) | Self::Check(c) | Self::Watch(c) => Some(c), Self::Settings | Self::Nothing => None } } }

enum Next { Lost(Option<String>), End }

struct Worker {
    o: Options,
    shared: Arc<Mutex<Arc<Known>>>,
    changed: Box<dyn Fn() + Send>,
    known: Known,
    dirty: bool,
    list_dirty: bool,
    /// When the last picture was given out.
    shown: Instant,
    todo: UnboundedReceiver<Todo>,
    follow: BTreeMap<ChatId, Follow>,
    /// `None`: no connection.
    out: Option<UnboundedSender<ToEngine>>,
    /// With the `nr` of the chat, and until when the answer is waited for.
    looks: HashMap<CommandId, (Look, u64, Instant)>,
    follows: u64,
    /// Until when the answer is waited for, of what went out on this connection.
    sent: HashMap<CommandId, Instant>,
    next_start: Instant,
    /// The user wants to try again now, so nothing is waited for.
    again: bool,
    pause: Duration,
    /// Since when it is tried to get to an engine.
    since: Instant,
    /// When this view started one that hasn't said hello yet.
    started: Option<Instant>,
    /// An engine was told to quit, and the connection was lost before its answer.
    told_to_quit: bool,
    finish: Option<Instant>,
    git: Git,
}

impl Worker {
    async fn run(mut self) {
        loop {
            let Some((from, to, early)) = self.connect().await else { break };
            let since = Instant::now();
            let Next::Lost(why) = self.talk(from, to, early).await else { break };
            if since.elapsed() > MOST { self.pause = GRACE; }
            self.next_start = self.next_start.max(Instant::now() + GRACE);
            self.lost(why);
        }
        self.publish();
    }

    // The connection

    async fn connect(&mut self) -> Option<(Reader, Writer, VecDeque<FromEngine>)> {
        self.since = Instant::now();
        // Since when somebody listens and doesn't talk with us.
        let mut silent = None;
        loop {
            if self.known.link == Link::Ended { if !self.wait(None).await { return None; } continue; }
            let hello = ToEngine::Hello { protocol: PROTOCOL, screen: format!("{} {}", self.o.screen, env!("CARGO_PKG_VERSION")), have_pos: None, watch: vec![] };
            let pipe = self.o.pipe.clone();
            let mut greeting = pin!(greet(&pipe, hello, Instant::now(), HELLO, |what| tracing::info!("{what}")));
            let greeted = loop {
                tokio::select! { g = &mut greeting => break g, on = self.step() => if !on { return None; } }
                if self.known.link == Link::Ended { break Greeted::HungUp(None); }
            };
            if self.known.link == Link::Ended { continue; }
            let pause = match greeted {
                Greeted::Here { link, engine, picture } => { self.hello(engine, *picture); return Some((link.from, link.to, link.early)); }
                // It ends, can't run, or only can't tell this screen how things are. Which one is seen by whether it is still there, so it was one that listens.
                Greeted::HungUp(Some(why)) => { self.started = None; self.trouble(why); 1000 }
                Greeted::HungUp(None) => { if silent.get_or_insert_with(Instant::now).elapsed() > PATIENCE { self.trouble("the engine hangs up at once".into()); } 100 }
                Greeted::Failed(e) => { self.trouble(format!("{e:#}")); 2000 }
                Greeted::CannotReach(e) if e.kind() == io::ErrorKind::NotFound => {
                    // One that was just started may not listen yet.
                    let coming = self.started.is_some_and(|s| s.elapsed() < PATIENCE);
                    if !coming && self.quit() { continue; }
                    let nobody = || format!("the engine isn't running (nobody listens on {pipe})");
                    match &self.o.engine {
                        None => self.trouble(nobody()),
                        Some(engine) if Instant::now() >= self.next_start => {
                            self.next_start = Instant::now() + self.pause;
                            self.pause = (self.pause * 2).min(MOST);
                            match engine.start(&pipe) { Ok(()) => self.started = Some(Instant::now()), Err(e) => self.trouble(format!("the engine can't be started: {e}")) }
                        }
                        Some(_) if self.since.elapsed() > PATIENCE && self.known.link == Link::Coming => self.trouble(nobody()),
                        Some(_) => {}
                    }
                    if self.since.elapsed() > PATIENCE { 500 } else { 50 }
                }
                // For a moment it may only be letting somebody else in.
                Greeted::CannotReach(_) if silent.get_or_insert_with(Instant::now).elapsed() < GRACE => 50,
                Greeted::CannotReach(e) => { self.trouble(format!("can't reach the engine on {pipe}: {e}")); 1000 }
            };
            if !self.wait(Some(Duration::from_millis(pause))).await { return None; }
        }
    }

    /// There is no engine that could do it. `true`: the user wants it to quit, and that is so now. Nobody is started only for that, unless all chats are
    /// to be stopped and no engine was told so yet.
    fn quit(&mut self) -> bool {
        let quit: Vec<_> = self.known.asked.iter().filter(|(_, a)| a.how == How::OnItsWay).filter_map(|(id, a)| match a.command { Command::Quit { stop_chats } if !stop_chats || self.told_to_quit => Some((*id, stop_chats)), _ => None }).collect();
        for (id, stop_chats) in &quit { if *stop_chats { self.set_how(*id, How::NoAnswer); } else { self.drop_asked(*id); } }
        if !quit.is_empty() { self.end(); }
        !quit.is_empty()
    }

    fn trouble(&mut self, why: String) { let l = Link::Trouble { why }; if self.known.link != l { self.known.link = l; self.dirty = true; } }

    /// `false`: it is over. Ends early when the user wants to try again.
    async fn wait(&mut self, time: Option<Duration>) -> bool {
        let until = time.map(|t| Instant::now() + t);
        loop {
            let left = async { match until { Some(u) => sleep_until(u).await, None => std::future::pending().await } };
            tokio::select! { () = left => return true, on = self.step() => if !on { return false; } }
            if std::mem::take(&mut self.again) { return true; }
        }
    }

    /// One thing the screen wants, or a new picture for it. `false`: it is over.
    async fn step(&mut self) -> bool {
        if self.finish.is_some() && (self.known.link == Link::Ended || !self.known.asked.values().any(|a| a.how == How::OnItsWay)) { return false; }
        let (frame, finish) = (self.shown + FRAME, self.finish);
        tokio::select! {
            t = self.todo.recv() => match t { Some(t) => self.take(t), None => return self.finish.is_some() && { sleep(FRAME).await; true } },
            () = sleep_until(frame), if self.dirty => self.publish(),
            () = async { match finish { Some(f) => sleep_until(f).await, None => std::future::pending().await } } => return false,
        }
        true
    }

    async fn talk(&mut self, mut from: Reader, mut to: Writer, early: VecDeque<FromEngine>) -> Next {
        for m in early { self.told(m); }
        let (failed, mut too_long) = unbounded_channel();
        let Some(mut queue) = self.greeted() else { return Next::Lost(None) };
        // What it sends is never cut in the middle, because this isn't dropped before the connection is.
        let mut writing = pin!(async move {
            while let Some(m) = queue.recv().await {
                match to.send(&m).await {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::InvalidInput => if let ToEngine::Do { id, .. } = m { failed.send((id, e.to_string())).ok(); },
                    Err(_) => return,
                }
            }
        });
        loop {
            let late = self.looks.values().map(|l| l.2).chain(self.sent.values().copied()).min();
            tokio::select! {
                m = from.next::<FromEngine>() => match m {
                    Ok(Some(FromEngine::Bye { reason })) => return Next::Lost(Some(reason)),
                    Ok(Some(m)) => self.told(m),
                    Ok(None) => return Next::Lost(None),
                    Err(ReadError::NotUnderstood { why, line }) => {
                        tracing::warn!("a line of the engine isn't understood: {why}");
                        // Else its answer would be waited for in vain.
                        let of = self.looks.keys().chain(self.sent.keys()).copied().find(|id| line.contains(&id.to_string()));
                        if let Some(id) = of { self.answered(id, Err(Problem::Failed { text: format!("the engine's answer isn't understood: {why}") })); }
                    }
                    Err(e) => return Next::Lost(Some(e.to_string())),
                },
                () = &mut writing => return Next::Lost(None),
                Some((id, why)) = too_long.recv() => self.answered(id, Err(Problem::Failed { text: why })),
                () = async { match late { Some(l) => sleep_until(l).await, None => std::future::pending().await } } => {
                    let now = Instant::now();
                    if self.looks.values().any(|l| l.2 <= now) { return Next::Lost(Some("the engine doesn't answer".into())); }
                    for id in self.sent.extract_if(|_, until| *until <= now).map(|s| s.0).collect::<Vec<_>>() { self.set_how(id, How::NoAnswer); }
                }
                on = self.step() => if !on { return Next::End; },
            }
            if self.known.link == Link::Ended { return Next::Lost(None); }
        }
    }

    /// The whole picture anew.
    fn hello(&mut self, engine: String, p: Picture) {
        (self.started, self.told_to_quit) = (None, false);
        let k = &mut self.known;
        (k.link, k.told) = (Link::On { engine }, true);
        k.chats = Arc::new(p.chats.into_iter().map(|c| (c.id, Arc::new(c))).collect());
        k.projects = Arc::new(p.projects.into_iter().map(|p| (p.id, Arc::new(p))).collect());
        k.agents = Arc::new(p.agents);
        k.removed = Arc::new(p.removed);
        (self.dirty, self.list_dirty) = (true, true);
        for gone in self.follow.keys().copied().filter(|c| !self.known.chats.contains_key(c)).collect::<Vec<_>>() { self.leave(gone); }
    }

    /// First what the user asked, so that the history that is read after it has all of it.
    fn greeted(&mut self) -> Option<UnboundedReceiver<ToEngine>> {
        let (out, queue) = unbounded_channel();
        self.out = Some(out);
        for (id, a) in self.known.asked.clone().iter() { if a.how == How::OnItsWay { self.give(*id, a.command.clone()); } }
        self.look(Look::Settings, Command::ScreenSettings { screen: self.o.screen.clone() });
        for chat in self.follow.keys().copied().collect::<Vec<_>>() { self.read(chat); }
        Some(queue)
    }

    fn lost(&mut self, why: Option<String>) {
        if let Some(why) = why { tracing::info!("the engine is lost: {why}"); }
        self.out = None;
        // A page that never comes may be too much for one line.
        for (l, ..) in std::mem::take(&mut self.looks).into_values() {
            if let Look::Newest(c) | Look::Older(c) = l && let Some(f) = self.follow.get_mut(&c) {
                f.lost += 1;
                if f.lost > 1 { (f.page, f.lost) = (Some((f.page.unwrap_or(PAGE) / 4).max(1)), 0); }
            }
        }
        for f in self.follow.values_mut() { (f.state, f.older, f.holes) = (Step::Not, false, 0); }
        self.sent.clear();
        self.dirty = true;
        if self.known.link == Link::Ended { return; }
        self.known.link = Link::Coming;
        // Whether it did is seen when it is looked for. One that is still there is asked again, and a next one knows from the history that it isn't meant.
        self.told_to_quit = self.known.asked.values().any(|a| a.how == How::OnItsWay && matches!(a.command, Command::Quit { .. }));
    }

    /// This screen told the engine to quit, and it did.
    fn end(&mut self) {
        (self.known.link, self.told_to_quit) = (Link::Ended, false);
        for id in self.known.asked.iter().filter(|(_, a)| a.how == How::OnItsWay).map(|(id, _)| *id).collect::<Vec<_>>() { self.set_how(id, How::NoAnswer); }
        self.dirty = true;
    }

    fn give(&mut self, id: CommandId, command: Command) {
        let Some(out) = &self.out else { return };
        self.sent.insert(id, Instant::now() + command.answer_within(&self.known.agents));
        out.send(ToEngine::Do { id, command }).ok();
    }
    fn look(&mut self, look: Look, command: Command) {
        let (Some(out), id) = (&self.out, CommandId::new()) else { return };
        let nr = look.chat().and_then(|c| self.follow.get(&c)).map_or(0, |f| f.nr);
        self.looks.insert(id, (look, nr, Instant::now() + LOOK));
        out.send(ToEngine::Do { id, command }).ok();
    }

    fn publish(&mut self) {
        if std::mem::take(&mut self.list_dirty) {
            self.known.list = Arc::new(List::of(&self.known.chats, &self.known.projects));
            self.git.look(&self.known);
        }
        (self.dirty, self.shown) = (false, Instant::now());
        *self.shared.lock().unwrap_or_else(PoisonError::into_inner) = Arc::new(self.known.clone());
        (self.changed)();
    }

    // What the screen wants

    fn take(&mut self, t: Todo) {
        match t {
            Todo::Do { id, command, keep } => {
                if let Command::KeepSetting { screen, name, value } = &command && *screen == self.o.screen { self.set_setting(name, value.clone()); }
                let how = if self.known.link == Link::Ended { How::Refused(Problem::Failed { text: "the engine was told to quit".into() }) } else { How::OnItsWay };
                let on = how == How::OnItsWay;
                Arc::make_mut(&mut self.known.asked).insert(id, Arc::new(Asked { command: command.clone(), since: std::time::Instant::now(), how, keep, landed: false }));
                // Whether there is an engine to quit is looked at once more, and now.
                if matches!(command, Command::Quit { .. }) && self.out.is_none() { self.again = true; }
                if on { self.give(id, command); }
            }
            // One that went out already is done all the same.
            Todo::Forget(id) => { self.drop_asked(id); }
            Todo::Show(chats) => {
                for gone in self.follow.keys().copied().filter(|c| !chats.contains(c)).collect::<Vec<_>>() {
                    self.leave(gone);
                    self.look(Look::Nothing, Command::Unwatch { chat: gone });
                }
                // One that is gone isn't asked for: a screen may not have noticed yet.
                for chat in chats { if !self.follow.contains_key(&chat) && (!self.known.told || self.known.chats.contains_key(&chat)) {
                    self.follows += 1;
                    self.dirty = true;
                    self.follow.insert(chat, Follow { nr: self.follows, ..Follow::default() });
                    self.known.open.insert(chat, Arc::default());
                    self.read(chat);
                } }
                return;
            }
            Todo::Older(chat) => return self.older(chat),
            Todo::Reach(chat, seq) => { if let Some(f) = self.follow.get_mut(&chat) { f.reach = Some(seq); } return self.complete(chat); }
            Todo::Again => {
                (self.next_start, self.since, self.pause) = (Instant::now(), Instant::now(), GRACE);
                if self.out.is_none() { (self.known.link, self.again) = (Link::Coming, true); }
                if self.known.settings.is_none() { self.look(Look::Settings, Command::ScreenSettings { screen: self.o.screen.clone() }); }
                for (chat, f) in &mut self.follow { if f.state == Step::Not { f.holes = 0; if let Some(o) = self.known.open.get_mut(chat) { Arc::make_mut(o).trouble = None; } } }
                for chat in self.follow.iter().filter(|(_, f)| f.state == Step::Not).map(|(c, _)| *c).collect::<Vec<_>>() { self.read(chat); }
            }
            Todo::Git(project, line) => { let g = Arc::make_mut(&mut self.known.git); match line { Some(l) => g.insert(project, l), None => g.remove(&project) }; }
            Todo::Finish(at) => self.finish = Some(at),
        }
        self.dirty = true;
    }

    fn set_setting(&mut self, name: &str, value: Option<serde_json::Value>) {
        let Some(s) = &mut self.known.settings else { return };
        let s = Arc::make_mut(s);
        match value.filter(|v| !v.is_null()) { Some(v) => s.insert(name.into(), v), None => s.remove(name) };
        self.list_dirty = true;
    }
    fn set_how(&mut self, id: CommandId, how: How) { if let Some(a) = Arc::make_mut(&mut self.known.asked).get_mut(&id) { let a = Arc::make_mut(a); (a.how, a.landed) = (how, false); self.dirty = true; } }
    fn drop_asked(&mut self, id: CommandId) { self.sent.remove(&id); Arc::make_mut(&mut self.known.asked).remove(&id); self.dirty = true; }

    // Chats that are shown

    /// It isn't shown any more, or is gone.
    fn leave(&mut self, chat: ChatId) {
        self.follow.remove(&chat);
        self.known.open.remove(&chat);
        let saved: Vec<_> = self.known.asked.iter().filter(|(_, a)| matches!(a.how, How::Saved(_)) && matches!(a.command, Command::Send { chat: c, .. } if c == chat)).map(|(id, _)| *id).collect();
        for id in saved { self.drop_asked(id); }
        self.dirty = true;
    }

    /// Brings a chat up to now, from nothing or from where it is.
    fn read(&mut self, chat: ChatId) {
        let (Some(f), Some(o), true) = (self.follow.get_mut(&chat), self.known.open.get(&chat), self.out.is_some()) else { return };
        f.state = Step::Reading;
        let (look, before_seq, limit) = if o.events.is_empty() { (Look::Newest(chat), None, f.page.unwrap_or(PAGE)) } else { (Look::Check(chat), Some(o.last() + 1), 1) };
        self.look(look, Command::History { chat, before_seq, limit });
    }
    fn watch(&mut self, chat: ChatId) {
        let after_seq = self.known.open.get(&chat).map_or(0, |o| o.last());
        self.look(Look::Watch(chat), Command::Watch { chat, after_seq });
    }
    fn older(&mut self, chat: ChatId) {
        let (Some(f), Some(o), true) = (self.follow.get_mut(&chat), self.known.open.get(&chat), self.out.is_some()) else { return };
        if f.older || !o.ready || !o.more || f.state == Step::Not { return; }
        f.older = true;
        let (before_seq, limit) = (Some(o.first()), f.page.unwrap_or(PAGE));
        self.look(Look::Older(chat), Command::History { chat, before_seq, limit });
    }
    /// Reads older events as long as something is missing that must be seen.
    fn complete(&mut self, chat: ChatId) {
        let (Some(f), Some(o)) = (self.follow.get_mut(&chat), self.known.open.get(&chat)) else { return };
        if o.ready && f.reach.is_some_and(|r| o.first() <= r) { f.reach = None; }
        if f.reach.is_some() || o.needs_older(self.known.chats.get(&chat).map(|c| &**c)) { self.older(chat); }
    }
    fn with(&mut self, chat: ChatId, f: impl FnOnce(&mut OpenChat)) { if let Some(o) = self.known.open.get_mut(&chat) { f(Arc::make_mut(o)); self.dirty = true; } }

    fn event(&mut self, e: Event) {
        let chat = e.chat;
        let (Some(f), Some(o)) = (self.follow.get_mut(&chat), self.known.open.get_mut(&chat)) else { return };
        if f.state != Step::All { return; }
        let added = match &e.body { EventBody::MessageAdded { message, text, attachments } => Some((*message, text.clone(), attachments.clone())), _ => None };
        match Arc::make_mut(o).add(e) {
            Fit::Known => return,
            Fit::New => f.holes = 0,
            // It must never pass for a whole one. Three times in a row: the engine doesn't have them.
            Fit::Hole => {
                (f.state, f.holes) = (Step::Not, f.holes + 1);
                if f.holes < 3 { self.read(chat); } else { self.with(chat, |o| o.trouble = Some("the engine leaves out a part of this chat".into())); }
                return;
            }
        }
        self.dirty = true;
        if let Some((message, text, attachments)) = added { self.landed(chat, message, &text, &attachments); }
        self.complete(chat);
    }

    /// The event of a message comes before the answer that names it, and the two must not be shown side by side.
    fn landed(&mut self, chat: ChatId, message: MessageId, text: &str, attachments: &[Attachment]) {
        let is_this = |a: &Asked| matches!(&a.command, Command::Send { chat: c, text: t, attachments: x, .. } if *c == chat && t == text && x == attachments);
        if let Some(id) = self.known.asked.iter().find(|(_, a)| a.how == How::Saved(message)).map(|(id, _)| *id) { return self.saved(id, message); }
        // One without an answer may never have got there, so one that is on its way goes first.
        let first = [How::OnItsWay, How::NoAnswer].iter().find_map(|how| self.known.asked.iter().find(|(_, a)| a.how == *how && !a.landed && is_this(a)).map(|(id, _)| *id));
        if let Some(a) = first.and_then(|id| Arc::make_mut(&mut self.known.asked).get_mut(&id)) { Arc::make_mut(a).landed = true; }
    }
    /// The engine has this message, and it is among the events that are here, or its chat isn't shown.
    fn saved(&mut self, id: CommandId, message: MessageId) {
        if self.known.asked.get(&id).is_some_and(|a| a.keep) { self.set_how(id, How::Done(Reply::Accepted { message })); } else { self.drop_asked(id); }
    }

    // What the engine says

    fn told(&mut self, m: FromEngine) {
        match m {
            FromEngine::Event { event } => return self.event(event),
            FromEngine::Live { chat, live } => { if self.follow.get(&chat).is_some_and(|f| f.state == Step::All) { self.with(chat, |o| o.write(live)); } return; }
            FromEngine::Answer { id, result } => return self.answered(id, result),
            FromEngine::Chat { chat } => { let id = chat.id; Arc::make_mut(&mut self.known.chats).insert(id, Arc::new(*chat)); self.list_dirty = true; self.complete(id); }
            FromEngine::ChatDeleted { chat } => { Arc::make_mut(&mut self.known.chats).remove(&chat); self.leave(chat); self.list_dirty = true; }
            FromEngine::Project { project } => { Arc::make_mut(&mut self.known.projects).insert(project.id, Arc::new(project)); self.list_dirty = true; }
            FromEngine::Agent { agent } => { if self.known.removed.iter().any(|a| a.id == agent.id) { Arc::make_mut(&mut self.known.removed).retain(|a| a.id != agent.id); } let all = Arc::make_mut(&mut self.known.agents); match all.iter_mut().find(|a| a.id == agent.id) { Some(a) => *a = *agent, None => all.push(*agent) } }
            FromEngine::AgentRemoved { agent, was } => { Arc::make_mut(&mut self.known.agents).retain(|a| a.id != agent); let all = Arc::make_mut(&mut self.known.removed); all.retain(|a| a.id != agent); all.extend(was.map(|a| *a)); }
            // No screen shows areas (`docs/look/README.md`), a second hello says nothing new, and a goodbye is seen where it is read.
            FromEngine::Area { .. } | FromEngine::AreaRemoved { .. } | FromEngine::Hello { .. } | FromEngine::Bye { .. } => return,
        }
        self.dirty = true;
    }

    fn answered(&mut self, id: CommandId, result: Result<Reply, Problem>) {
        if let Some((look, nr, _)) = self.looks.remove(&id) { return self.seen(look, nr, result); }
        self.sent.remove(&id);
        let Some(a) = self.known.asked.get(&id).cloned() else { return };
        match (&a.command, result) {
            (Command::Send { chat, .. }, Ok(Reply::Accepted { message })) => if self.known.open.get(chat).is_none_or(|o| o.messages.contains_key(&message)) { self.saved(id, message); } else { self.set_how(id, How::Saved(message)); },
            (Command::Quit { .. }, Ok(reply)) => { if a.keep { self.set_how(id, How::Done(reply)); } else { self.drop_asked(id); } self.end(); }
            (_, Ok(reply)) => if a.keep { self.set_how(id, How::Done(reply)); } else { self.drop_asked(id); },
            (command, Err(p)) => {
                // What it is set to is what the engine has.
                if matches!(command, Command::KeepSetting { screen, .. } if *screen == self.o.screen) { self.look(Look::Settings, Command::ScreenSettings { screen: self.o.screen.clone() }); }
                self.set_how(id, How::Refused(p));
            }
        }
    }

    /// The answer to a look of the view itself.
    fn seen(&mut self, look: Look, nr: u64, result: Result<Reply, Problem>) {
        let Some(chat) = look.chat() else {
            if look == Look::Settings { match result {
                Ok(Reply::ScreenSettings { settings }) => {
                    self.known.settings = Some(Arc::new(settings));
                    let later: Vec<_> = self.known.asked.values().filter(|a| a.how == How::OnItsWay).filter_map(|a| match &a.command { Command::KeepSetting { screen, name, value } if *screen == self.o.screen => Some((name.clone(), value.clone())), _ => None }).collect();
                    for (name, value) in later { self.set_setting(&name, value); }
                    (self.dirty, self.list_dirty) = (true, true);
                }
                r => tracing::warn!("the settings of this screen can't be read: {r:?}"),
            } }
            return;
        };
        if self.follow.get(&chat).is_none_or(|f| f.nr != nr) { return; }
        match (look, result) {
            (Look::Newest(_), Ok(Reply::Events { events, more })) => {
                if let Some(f) = self.follow.get_mut(&chat) { f.lost = 0; }
                self.with(chat, |o| o.begin(events, more));
                // What was saved before this answer is in the history now, though maybe further back than this page.
                let there: Vec<_> = self.known.asked.iter().filter_map(|(id, a)| match (&a.how, &a.command) { (How::Saved(m), Command::Send { chat: c, .. }) if *c == chat => Some((*id, *m)), _ => None }).collect();
                for (id, m) in there { self.saved(id, m); }
                self.watch(chat);
                self.complete(chat);
            }
            (Look::Check(_), Ok(Reply::Events { events, .. })) => {
                // Another history, for example an older copy that was put back.
                if self.known.open.get(&chat).and_then(|o| o.events.last()).is_some_and(|ours| events.last().is_none_or(|e| (e.pos, e.seq, e.at, &e.origin) != (ours.pos, ours.seq, ours.at, &ours.origin))) { self.with(chat, |o| *o = OpenChat::default()); return self.read(chat); }
                self.watch(chat);
                self.complete(chat);
            }
            (Look::Older(_), Ok(Reply::Events { events, more })) => {
                let mut fits = true;
                self.with(chat, |o| { o.trouble = None; fits = o.add_older(events, more); });
                if let Some(f) = self.follow.get_mut(&chat) { (f.older, f.lost) = (false, 0); }
                if fits { self.complete(chat); }
            }
            (Look::Watch(_), Ok(_)) => { self.with(chat, |o| { o.trouble = None; o.writing_is_old(); }); if let Some(f) = self.follow.get_mut(&chat) { f.state = Step::All; } }
            (_, Err(Problem::NotThere { .. })) => self.leave(chat),
            (_, r) => {
                let why = match r { Err(p) => p.to_string(), Ok(r) => format!("the engine gave a strange answer: {r:?}") };
                if let Some(f) = self.follow.get_mut(&chat) { f.older = false; if look != Look::Older(chat) { f.state = Step::Not; } }
                self.with(chat, |o| o.trouble = Some(why));
            }
        }
    }
}
