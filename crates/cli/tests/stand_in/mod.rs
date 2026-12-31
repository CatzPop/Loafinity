//! A small stand-in for the engine: chats in memory, no agents, no files. It keeps to `loaf_core::command` and nothing more.
//! A test looks at what came in, adds events, and can cut connections.

#![allow(dead_code)] // every test file uses another part of it

use loaf_core::{command::*, event::*, ids::*, plugin::*, status::*};
use loaf_pipe::{Listener, Writer};
use std::{collections::{BTreeMap, HashMap}, process::{Command as Program, Output, Stdio}, sync::{Arc, Mutex, MutexGuard}, time::Duration};
use tokio::{sync::{Notify, mpsc}, task::JoinHandle};

#[derive(Default)]
pub struct State {
    pub picture: Picture,
    pub events: Vec<Event>,
    /// Commands done, each once.
    pub done: Vec<Command>,
    /// Every hello, as it came in.
    pub hellos: Vec<ToEngine>,
    /// Commands that came in, also the repeated ones.
    pub asked: usize,
    answers: HashMap<CommandId, Result<Reply, Problem>>,
    /// Give this answer to the next command that isn't a look.
    pub refuse: Option<Problem>,
    /// Do the next command, but hang up instead of answering.
    pub hang_up_before_answer: bool,
    /// Hang up after this many events, once.
    pub cut_after: Option<usize>,
    /// Leave out the event with this `seq`.
    pub skip_seq: Option<u64>,
    /// Take this long to say the next hello.
    pub slow_hello: Option<Duration>,
    /// It can't run, and tells everybody this instead of hello.
    pub bye: Option<String>,
    pub public: Vec<PublicAgent>,
    settings: BTreeMap<String, serde_json::Value>,
    screens: Vec<Screen>,
}

struct Screen { watching: Vec<ChatId>, to: mpsc::UnboundedSender<Option<FromEngine>> }

pub struct Engine { pub pipe: String, state: Arc<Mutex<State>>, serving: Option<JoinHandle<()>>, stop: Arc<Notify> }

impl State {
    pub fn line(&mut self, chat: ChatId) -> &mut ChatLine { self.picture.chats.iter_mut().find(|c| c.id == chat).unwrap() }

    /// Something happened: saves it, and tells who watches.
    pub fn add(&mut self, chat: ChatId, body: EventBody) {
        let seq = self.events.iter().filter(|e| e.chat == chat).count() as u64 + 1;
        let event = Event { pos: self.events.len() as u64 + 1, chat, seq, at: 1_798_342_463_000 + seq, origin: None, body };
        self.events.push(event.clone());
        self.picture.pos = event.pos;
        let state = Status::of(self.events.iter().filter(|e| e.chat == chat).map(|e| &e.body)).state();
        let line = self.line(chat);
        line.state = state;
        match &event.body {
            EventBody::Asked { ask } => line.asks.push(ask.clone()),
            EventBody::AskAnswered { ask, .. } | EventBody::AskGone { ask } => line.asks.retain(|a| a.id != *ask),
            EventBody::SettingChanged { setting } => match setting.clone() { Setting::Model(m) => line.model = Some(m), Setting::Effort(e) => line.effort = Some(e), Setting::Permissions(p) => line.permissions = p, Setting::Folders(f) => line.folders = f },
            EventBody::TitleChanged { title, .. } => line.title = title.clone(),
            _ => {}
        }
        for i in 0..self.screens.len() { if self.screens[i].watching.contains(&chat) { self.tell(i, event.clone()); } }
        self.screens.retain(|s| !s.to.is_closed());
    }

    pub fn live(&mut self, chat: ChatId, live: Live) {
        for s in self.screens.iter().filter(|s| s.watching.contains(&chat)) { s.to.send(Some(FromEngine::Live { chat, live: live.clone() })).ok(); }
    }

    fn tell(&mut self, screen: usize, event: Event) {
        if self.skip_seq == Some(event.seq) { return; }
        let to = &self.screens[screen].to;
        to.send(Some(FromEngine::Event { event })).ok();
        if let Some(n) = &mut self.cut_after {
            *n -= 1;
            if *n == 0 { self.cut_after = None; to.send(None).ok(); }
        }
    }

    fn catch_up(&mut self, screen: usize, wanted: impl Fn(&Event) -> bool) {
        for e in self.events.clone() { if wanted(&e) { self.tell(screen, e); } }
    }

    fn make_chat(&mut self, agent: AgentId, folder: std::path::PathBuf) -> ChatId {
        let project = self.picture.projects.iter().find(|p| p.folder == folder).map(|p| p.id).unwrap_or_else(|| {
            let id = ProjectId::new();
            self.picture.projects.push(Project { id, name: folder.file_name().unwrap().to_string_lossy().into(), folder, trusted: true, place: 0, removed: false });
            id
        });
        let id = ChatId::new();
        self.picture.chats.push(ChatLine { id, project, area: None, agent, title: "New chat".into(), state: ChatState::New, need: None, asks: vec![], running: true, model: None, effort: None, permissions: Permissions::AskFirst, folders: vec![], tokens: Tokens::default(), costs_extra: false, unseen: false, paused: false, made: 1, changed: 1 });
        id
    }

    fn message(&mut self, chat: ChatId, text: String, attachments: Vec<Attachment>) -> MessageId {
        let message = MessageId::new();
        self.add(chat, EventBody::MessageAdded { message, text, attachments });
        message
    }

    fn carry_out(&mut self, screen: usize, command: Command) -> Result<Reply, Problem> {
        use Command as C;
        let looks = matches!(command, C::List | C::Agents | C::PublicAgents | C::Usage { .. } | C::Search { .. } | C::History { .. } | C::Watch { .. });
        if !looks && let Some(p) = self.refuse.take() { return Err(p); }
        let of = match &command { C::Send { chat, .. } | C::TakeBack { chat, .. } | C::Settle { chat, .. } | C::Answer { chat, .. } | C::Stop { chat } | C::Resume { chat } | C::Close { chat } | C::Delete { chat } | C::Set { chat, .. } | C::Rename { chat, .. } | C::File { chat, .. } | C::Looked { chat, .. } | C::Watch { chat, .. } | C::History { chat, .. } => Some(*chat), _ => None };
        if of.is_some_and(|of| !self.picture.chats.iter().any(|c| c.id == of)) { return Err(Problem::NotThere { what: "chat".into() }); }
        self.done.push(command.clone());
        Ok(match command {
            C::Start { agent, folder, text, attachments, model, effort, permissions, folders } => {
                let chat = self.make_chat(agent, folder);
                let line = self.line(chat);
                (line.model, line.effort, line.permissions, line.folders) = (model, effort, permissions, folders);
                Reply::Started { chat, message: text.map(|t| self.message(chat, t, attachments)) }
            }
            C::Send { chat, text, attachments, .. } => Reply::Accepted { message: self.message(chat, text, attachments) },
            C::AddImage { image } => Reply::Image { name: format!("picture-1.{}", image.mime.trim_start_matches("image/")) },
            C::TakeBack { chat, message } => { self.add(chat, EventBody::MessageMoved { message, state: MessageState::TakenBack }); Reply::Ok }
            C::Settle { chat, message, .. } => { self.add(chat, EventBody::MessageMoved { message, state: MessageState::Waiting }); Reply::Ok }
            C::Answer { chat, ask, answer } => {
                let asked = |e: &Event| matches!(&e.body, EventBody::Asked { ask: a } if a.id == ask);
                if !self.line(chat).asks.iter().any(|a| a.id == ask) { return Err(if self.events.iter().any(asked) { Problem::AlreadyAnswered } else { Problem::NotThere { what: "question".into() } }); }
                self.add(chat, EventBody::AskAnswered { ask, answer });
                Reply::Ok
            }
            C::Stop { chat } => { self.add(chat, EventBody::TurnEnded { end: TurnEnd::Stopped, need: None }); Reply::Ok }
            C::Resume { chat } => { self.add(chat, EventBody::RunStarted { run: RunId::new(), resumed: true }); Reply::Ok }
            C::Close { chat } => { self.add(chat, EventBody::Closed); Reply::Ok }
            C::Delete { chat } => {
                self.picture.chats.retain(|c| c.id != chat);
                for s in &self.screens { s.to.send(Some(FromEngine::ChatDeleted { chat })).ok(); }
                Reply::Ok
            }
            C::Set { chat, setting } => { self.add(chat, EventBody::SettingChanged { setting }); Reply::Ok }
            C::Rename { chat, title } => { self.add(chat, EventBody::TitleChanged { title, by: TitleBy::User }); Reply::Ok }
            C::File { chat, area } => { self.line(chat).area = area; Reply::Ok }
            C::AddArea { project, name, parent } => { let id = AreaId::new(); self.picture.areas.push(Area { id, project, parent, name }); Reply::AreaAdded { area: id } }
            C::RenameArea { area, name } => { self.picture.areas.iter_mut().find(|a| a.id == area).unwrap().name = name; Reply::Ok }
            C::RemoveArea { area } => { self.picture.areas.retain(|a| a.id != area); Reply::Ok }
            C::Watch { chat, after_seq } => { self.screens[screen].watching.push(chat); self.catch_up(screen, |e| e.chat == chat && e.seq > after_seq); Reply::Ok }
            C::List => Reply::Chats { chats: self.picture.chats.clone() },
            C::History { chat, before_seq, limit } => {
                let all: Vec<Event> = self.events.iter().filter(|e| e.chat == chat && before_seq.is_none_or(|b| e.seq < b)).cloned().collect();
                let from = all.len().saturating_sub(limit as usize);
                Reply::Events { more: from > 0, events: all[from..].to_vec() }
            }
            C::Search { text, chat, .. } => Reply::Found { hits: self.events.iter().filter(|e| chat.is_none_or(|c| c == e.chat)).filter_map(|e| match &e.body {
                EventBody::Text { text: t, .. } | EventBody::MessageAdded { text: t, .. } if t.contains(&text) => Some(Hit { chat: e.chat, seq: e.seq, at: e.at, text: t.clone() }),
                _ => None,
            }).collect() },
            C::Usage { .. } => {
                let tokens = Tokens { input: Some(40415), output: Some(116), ..Default::default() };
                Reply::Usage { total: tokens.clone(), by_agent: vec![AgentUsage { agent: "fake".into(), tokens, limits: vec![Limit { window: "five_hour".into(), used_percent: 41.6, resets_at: None }] }] }
            }
            C::Agents => Reply::Agents { agents: self.picture.agents.clone() },
            C::PublicAgents => Reply::PublicAgents { agents: self.public.clone() },
            C::AddProject { folder } => {
                let project = ProjectId::new();
                self.picture.projects.push(Project { id: project, name: folder.file_name().unwrap().to_string_lossy().into(), folder, trusted: false, place: 0, removed: false });
                Reply::ProjectAdded { project }
            }
            C::RenameProject { project, name } => { self.picture.projects.iter_mut().find(|p| p.id == project).unwrap().name = name; Reply::Ok }
            C::OrderProjects { projects } => { self.picture.projects.sort_by_key(|p| projects.iter().position(|x| *x == p.id).unwrap_or(usize::MAX)); Reply::Ok }
            C::RemoveProject { project } => { self.picture.projects.iter_mut().find(|p| p.id == project).unwrap().removed = true; Reply::Ok }
            C::Looked { chat, .. } => { self.line(chat).unseen = false; Reply::Ok }
            pause @ (C::PauseAll | C::GoOn) => {
                let pause = pause == C::PauseAll;
                let (chats, left) = self.picture.chats.iter_mut().filter(|c| c.paused != pause).partition::<Vec<_>, _>(|c| c.asks.is_empty());
                let left = left.into_iter().map(|c| c.id).collect();
                Reply::Did { chats: chats.into_iter().map(|c| { c.paused = pause; c.id }).collect(), left }
            }
            C::KeepSetting { name, value, .. } => { match value { Some(v) => self.settings.insert(name, v), None => self.settings.remove(&name) }; Reply::Ok }
            C::ScreenSettings { .. } => Reply::ScreenSettings { settings: self.settings.clone() },
            C::TrustFolder { .. } | C::Unwatch { .. } | C::AskAgent { .. } | C::AddAgent { .. } | C::RemoveAgent { .. } | C::SetTested { .. } | C::Quit { .. } => Reply::Ok,
        })
    }
}

impl Engine {
    pub fn start() -> Self {
        let mut e = Self { pipe: format!("loaf-test-{}", CommandId::new()), state: Arc::default(), serving: None, stop: Arc::default() };
        let model = Model { id: "small".into(), name: "Small".into(), about: String::new(), efforts: vec!["low".into()], costs_extra: false };
        e.state().picture.agents.push(AgentLine { id: "fake".into(), name: "Fake".into(), talk: Talk::Acp, program: "fake.exe".into(), args: vec![], env_names: vec![], found: Some(true), tested: true, abilities: Abilities { models: vec![model], ..Default::default() }, limits: vec![] });
        e.up();
        e
    }

    pub fn state(&self) -> MutexGuard<'_, State> { self.state.lock().unwrap() }

    /// Listen (again). The chats are the same as before.
    pub fn up(&mut self) {
        let (mut listener, state, stop) = (Listener::bind(&self.pipe).unwrap(), self.state.clone(), self.stop.clone());
        self.serving = Some(tokio::spawn(async move {
            let mut screens = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    c = listener.accept() => { let (r, w) = c.unwrap(); screens.spawn(serve(r, w, state.clone())); }
                    _ = stop.notified() => return,
                }
            }
        }));
    }

    /// Gone, with all its connections.
    pub async fn down(&mut self) {
        self.stop.notify_one();
        self.serving.take().unwrap().await.unwrap();
        self.state().screens.iter_mut().for_each(|s| s.watching.clear());
    }

    pub fn chat(&self, folder: &str) -> ChatId { self.state().make_chat("fake".into(), folder.into()) }

    pub fn program(&self, args: &[&str]) -> Program {
        let mut p = Program::new(env!("CARGO_BIN_EXE_loaf"));
        p.args(args).env("LOAF_PIPE", &self.pipe).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut p, 0x0800_0000); // no window
        p
    }

    /// Runs `loaf` to its end.
    pub async fn loaf(&self, args: &[&str]) -> Ran {
        let mut p = self.program(args);
        let run = tokio::task::spawn_blocking(move || p.output().unwrap());
        Ran::of(tokio::time::timeout(Duration::from_secs(60), run).await.unwrap_or_else(|_| panic!("loaf {args:?} hangs")).unwrap())
    }

    /// The same with `--json`: the lines it gave.
    pub async fn json(&self, args: &[&str]) -> Vec<serde_json::Value> {
        let r = self.loaf(&[args, &["--json"]].concat()).await;
        r.out.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect()
    }

    /// Runs `loaf`, which must work, and gives the last command the engine did.
    #[track_caller]
    pub fn does(&self, args: &[&str]) -> impl Future<Output = Command> {
        let at = std::panic::Location::caller();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        async move {
            let r = self.loaf(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
            assert_eq!(r.code, 0, "{at}: {args:?}: {}", r.err);
            self.state().done.last().unwrap().clone()
        }
    }

    pub async fn until(&self, what: &str, f: impl Fn(&State) -> bool) {
        for _ in 0..3000 { if f(&self.state()) { return; } tokio::time::sleep(Duration::from_millis(10)).await; }
        panic!("never: {what}");
    }

    pub fn watched(s: &State, chat: ChatId) -> bool { s.screens.iter().any(|s| s.watching.contains(&chat) && !s.to.is_closed()) }
}

#[derive(Debug)]
pub struct Ran { pub code: i32, pub out: String, pub err: String }
impl Ran {
    pub fn of(o: Output) -> Self { Self { code: o.status.code().unwrap(), out: String::from_utf8(o.stdout).unwrap(), err: String::from_utf8(o.stderr).unwrap() } }
}

async fn serve(mut from: loaf_pipe::Reader, to: Writer, state: Arc<Mutex<State>>) {
    let (tell, mut told) = mpsc::unbounded_channel::<Option<FromEngine>>();
    let writing = async move {
        let mut to = to;
        while let Some(Some(m)) = told.recv().await { if to.send(&m).await.is_err() { return; } }
    };
    let reading = async move {
        let mut me = None;
        while let Ok(Some(m)) = from.next::<ToEngine>().await {
            let slow = state.lock().unwrap().slow_hello.take();
            if let Some(t) = slow { tokio::time::sleep(t).await; }
            let mut s = state.lock().unwrap();
            match m {
                ToEngine::Hello { have_pos, ref watch, .. } => {
                    s.hellos.push(m.clone());
                    if let Some(reason) = s.bye.clone() { tell.send(Some(FromEngine::Bye { reason })).ok(); continue; }
                    tell.send(Some(FromEngine::Hello { protocol: PROTOCOL, engine: "stand-in".into(), picture: Box::new(s.picture.clone()) })).ok();
                    s.screens.push(Screen { watching: watch.clone(), to: tell.clone() });
                    let i = s.screens.len() - 1;
                    me = Some(tell.clone());
                    if let Some(have) = have_pos { s.catch_up(i, |e| watch.contains(&e.chat) && e.pos > have); }
                }
                ToEngine::Do { id, command } => {
                    let mine = me.as_ref().expect("a command before the hello");
                    let i = s.screens.iter().position(|x| x.to.same_channel(mine)).unwrap();
                    s.asked += 1;
                    let result = match s.answers.get(&id) { Some(r) => r.clone(), None => { let r = s.carry_out(i, command); s.answers.insert(id, r.clone()); r } };
                    if std::mem::take(&mut s.hang_up_before_answer) { return; }
                    tell.send(Some(FromEngine::Answer { id, result })).ok();
                }
            }
        }
    };
    tokio::select! { _ = writing => {} _ = reading => {} }
}
