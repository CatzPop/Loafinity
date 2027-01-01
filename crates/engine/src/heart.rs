//! The one place that decides. One message at a time, and the only one that uses the database.
//!
//! What agents do is taken from the queue as it comes and saved together, one write per run. Everything else waits for that write, so whatever a
//! screen asks or is told, the history is as far as the plug-ins are. Commands are in `commands`, what goes to the agents in `runs`.

use crate::{Options, agents::{Asked, For, Told}, before, link::Says, logs, quit::Quitting, runs::{Run, keep_unanswered, next_run, sent_in}, screens::{self, Screen, Seen}, search::{is_path, search_path}};
use loaf_core::{Millis, command::*, event::*, ids::*};
use loaf_pipe::Listener;
use loaf_store::{After, SavedAgent, Store, Writer};
use loaf_keeper::Program;
use std::{collections::{HashMap, HashSet}, env, ffi::OsString, path::PathBuf, time::{Duration, SystemTime, UNIX_EPOCH}};
use tokio::sync::{mpsc::{Sender, channel}, watch};

/// So many messages are taken together at most.
const TOGETHER: usize = 500;
/// So many older events at once for a screen.
const PAGE: u32 = 500;
/// `loaf` waits a minute for an answer.
const LOOK_WITHIN: Duration = Duration::from_secs(10);
/// A phone that lost its connection asks again with the same id, maybe days later. 30 days.
const KEEP_ANSWERS: Millis = 30 * 24 * 60 * 60 * 1000;

pub(crate) enum Msg {
    Screen { id: u64, screen: Screen },
    /// `folder_there`: the folder of a `Start` or a `TrustFolder` is one.
    Do { screen: u64, id: CommandId, command: Command, folder_there: bool },
    /// Everything it was told is on its way: there is room for older events.
    Drained(u64),
    Left(u64),
    Keeper { run: RunId, link: u64, says: Says },
    /// Try the lines of this run again.
    Again(RunId),
    /// What an agent said it can do, or why it didn't.
    Asked { id: CommandId, setup: Box<AgentSetup>, told: Result<Told, String>, what: For },
    /// What an agent's own program said of the sign-in. `None`: it didn't say.
    SignIn { id: CommandId, setup: Box<AgentSetup>, says: Option<bool> },
    /// Nothing is left of one that was asked, or (`false`) it may still run.
    AskOver(RunId, bool),
    /// The public list, for the screen that asked.
    Public { screen: u64, id: CommandId, list: Result<Vec<PublicAgent>, String> },
    /// Which agents' programs are there.
    Found(HashMap<AgentId, bool>),
    /// Time to look for agents that are idle.
    LookForIdle,
    /// Files of runs in which nothing was written for long.
    OldLogs(Vec<(RunId, PathBuf)>),
    /// Time to look whether all chats are stopped.
    LookForQuit,
    /// This screen has waited long enough for the agents.
    LooksOn(u64, CommandId),
}

pub(crate) struct Heart {
    pub store: Store,
    pub tx: Sender<Msg>,
    /// Of the logs.
    pub folder: PathBuf,
    /// The keeper's program, and what its agents share.
    pub keeper: Result<Program, String>,
    pub screens: HashMap<u64, Screen>,
    pub runs: HashMap<RunId, Run>,
    /// Commands that are answered later, and who wants to know.
    pub asking: HashMap<CommandId, Vec<u64>>,
    /// The chats as the screens know them.
    lines: HashMap<ChatId, ChatLine>,
    /// Projects the user took out of the list, as the screens know them.
    pub removed: HashSet<ProjectId>,
    /// Those not in it weren't looked for yet.
    pub found: HashMap<AgentId, bool>,
    /// Whether the user is signed in, of those whose program said so.
    pub signed: HashMap<AgentId, bool>,
    /// All that were there at the start were looked for.
    looked: bool,
    pub(crate) looking: bool,
    /// Agents that ran or were removed since that look began: it can't tell of them.
    pub news: HashSet<AgentId>,
    /// Who asked for the agents before that. A list that is wrong for a moment would be all that `loaf agents` ever sees.
    want_agents: Vec<(u64, CommandId)>,
    /// An agent that did nothing for so long is ended.
    pub idle: Duration,
    /// Counts the connections to keepers.
    pub links: u64,
    /// All chats are being stopped, and then the engine ends.
    pub quitting: Option<Quitting>,
    /// How long that may take.
    pub stop_within: Duration,
    /// Agents that are asked what they can do, until nothing is left of them.
    pub asked: HashMap<RunId, Asked>,
    /// `true`: those are to end now.
    pub stop_asking: watch::Sender<bool>,
    version: String,
}

pub(crate) fn now() -> Millis { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis) }

pub(crate) async fn run(store: Store, options: Options, keeper: Result<Program, String>, listener: Listener) -> loaf_store::Result<()> {
    let (tx, mut rx) = channel(256);
    let mut h = Heart::new(store, tx.clone(), &options, keeper);
    let Options { idle, keep_logs, .. } = options;
    h.removed = h.store.projects()?.into_iter().filter(|p| p.removed).map(|p| p.id).collect();
    h.take_over()?;
    if let Err(e) = h.give_known_agents() { tracing::error!("Claude and Grok can't be put in the list of agents: {e}"); }
    h.end_left_over();
    h.look_for_agents();
    if let Err(e) = h.store.write(|w| w.tidy(now().saturating_sub(KEEP_ANSWERS))) { tracing::warn!("old answers to commands are still kept: {e}"); }
    let every = (idle / 30).clamp(Duration::from_millis(100), Duration::from_secs(60));
    let look = tx.clone();
    tokio::spawn(async move { loop { tokio::time::sleep(every).await; if look.send(Msg::LookForIdle).await.is_err() { return; } } });
    tokio::spawn(logs::look(h.folder.clone(), keep_logs, tx.clone()));
    tokio::spawn(screens::listen(listener, tx));
    while let Some(m) = rx.recv().await {
        let mut next = Some(m);
        for _ in 0..TOGETHER {
            match next {
                Some(Msg::Keeper { run, link, says }) => h.keeper(run, link, says),
                Some(m) => { h.settle(); if h.take(m) { h.hang_up(rx).await; return Ok(()); } }
                None => break,
            }
            next = rx.try_recv().ok();
        }
        // The last one taken is not dropped when there were too many.
        match next { Some(Msg::Keeper { run, link, says }) => h.keeper(run, link, says), Some(m) => { h.settle(); if h.take(m) { h.hang_up(rx).await; return Ok(()); } } None => {} }
        h.settle();
        if h.all_stopped() { h.hang_up(rx).await; return Ok(()); }
    }
    Ok(())
}

impl Heart {
    pub(crate) fn new(store: Store, tx: Sender<Msg>, o: &Options, keeper: Result<Program, String>) -> Self {
        Self { store, tx, folder: o.data.join("runs"), keeper, screens: HashMap::new(), runs: HashMap::new(), asking: HashMap::new(), lines: HashMap::new(), removed: HashSet::new(), found: HashMap::new(), signed: HashMap::new(), looked: false, looking: false, news: HashSet::new(), want_agents: vec![], idle: o.idle, links: 0, quitting: None, stop_within: o.stop_within, asked: HashMap::new(), stop_asking: watch::Sender::new(false), version: o.version.clone() }
    }

    /// `true`: the engine is to end.
    fn take(&mut self, m: Msg) -> bool {
        match m {
            // Not "I run already": then it would end too, and in a moment there would be none. It tries again until this one is gone.
            Msg::Screen { screen, .. } if screen.engine && self.quitting.is_some() => { screen.tell(FromEngine::Bye { reason: "all chats are being stopped, and then this engine ends".into() }); }
            Msg::Screen { id, screen } => {
                // Not "nothing there" when it can't be read, and no reason to end for everybody else.
                let hello = match self.picture() {
                    Ok(picture) => FromEngine::Hello { protocol: PROTOCOL, engine: before::called(&self.version), picture: Box::new(picture) },
                    Err(e) => { tracing::error!("a screen can't be told how things are: {e}"); screen.tell(FromEngine::Bye { reason: e.to_string() }); return false }
                };
                self.screens.insert(id, screen);
                self.tell(id, hello);
                self.page(id);
                self.look_for_agents();
            }
            Msg::Do { screen, id, command: Command::Quit { stop_chats }, .. } => return self.quit(screen, id, stop_chats),
            // That is asked behind every batch.
            Msg::LookForQuit => {}
            Msg::OldLogs(found) => self.remove_logs(found),
            Msg::Do { screen, id, command, folder_there } => self.command(screen, id, command, folder_there),
            Msg::Drained(id) => self.page(id),
            Msg::Left(id) => { self.screens.remove(&id); }
            Msg::Keeper { run, link, says } => self.keeper(run, link, says),
            Msg::Again(run) => self.again(run),
            Msg::Asked { id, setup, told, what: For::Add { change, was } } => self.agent_asked(id, *setup, (change, was), told),
            Msg::Asked { id, setup, told, what: For::News } => self.agent_asked_again(id, &setup, told),
            Msg::SignIn { id, setup, says } => self.sign_in_asked(id, &setup, says),
            Msg::AskOver(run, over) => self.ask_over(run, over),
            Msg::Public { screen, id, list } => self.tell(screen, FromEngine::Answer { id, result: list.map(|agents| Reply::PublicAgents { agents }).map_err(|text| Problem::Failed { text }) }),
            Msg::Found(found) => self.programs_found(found),
            Msg::LookForIdle => self.rest_idle(),
            Msg::LooksOn(screen, id) => if let Some(i) = self.want_agents.iter().position(|w| *w == (screen, id)) {
                self.want_agents.remove(i);
                let text = "the agents are still being looked for; maybe a drive in the search path (PATH) doesn't answer".into();
                self.tell(screen, FromEngine::Answer { id, result: Err(Problem::Failed { text }) });
            },
        }
        false
    }

    // Saving, and telling who watches

    /// Saves what is new, tells it, and lets out what can go now.
    fn settle(&mut self) {
        for id in self.runs.keys().copied().collect::<Vec<_>>() {
            self.save(id);
            // Before anything new goes out: a turn that begins behind a stop isn't stopped by it.
            for c in self.runs.get(&id).map(Run::just_had).unwrap_or_default() { self.still_stops(id, c); }
            if self.runs.get(&id).is_some_and(|r| r.stir) { self.advance(id); }
            for (c, result) in self.runs.get_mut(&id).map(Run::had).unwrap_or_default() { self.finish(c, result); }
            for c in self.runs.get_mut(&id).map(Run::answered).unwrap_or_default() { self.answer(c, Ok(Reply::Ok)); }
        }
    }

    /// The turn that the user stopped with this command may have ended by itself just before the stop got there. Then it meets the next one, if that has begun.
    fn still_stops(&mut self, id: RunId, command: CommandId) {
        // Somebody waits for it, so it is none of a pause.
        let Some(run) = self.runs.get(&id).filter(|r| r.given.contains(&command) && self.asking.contains_key(&command)) else { return };
        let chat = run.chat;
        if let Err(e) = keep_stop(&mut self.store, chat, command) { tracing::warn!(%chat, "whose stop it is isn't kept: {e}"); }
    }

    fn save(&mut self, id: RunId) {
        let Some(run) = self.runs.get_mut(&id) else { return };
        let (chat, agent, ended, closed) = (run.chat, run.agent.clone(), run.ended, run.ended && !run.closing.is_empty());
        let (may_go_on, deleted, resuming) = (run.may_go_on(), !run.deleting.is_empty() || run.quitting, run.resuming.clone());
        let mut new = run.unsaved();
        let mut unsure = false;
        if ended {
            // Those of which this very batch tells more are not among them.
            let told: Vec<_> = new.records.iter().flat_map(|r| &r.events).chain(&new.extra).filter_map(|e| match e { EventBody::MessageMoved { message, .. } => Some(*message), _ => None }).collect();
            match sent_in(&self.store, chat, id) {
                Ok(sent) => unsure = run.tell_fates(sent.into_iter().filter(|m| !told.contains(m)), &mut new),
                Err(e) => return self.not_saved(id, &e),
            }
        }
        // Told again each time a log is played.
        let told = run.abilities.take();
        // Of this agent only: another chat may be paid otherwise.
        let key = told.as_ref().and_then(|a| a.by_key);
        let abilities = match (told, self.store.agent(&agent)) {
            // Its start command was changed since: what the old program can do says nothing of the new one.
            (Some(_), Ok(Some(a))) if !run.is_of(&a.setup) => None,
            (Some(new), Ok(Some(a))) => Some(new.after(&a.abilities)).filter(|new| *new != a.abilities),
            (new, _) => new,
        };
        // Its end is what those wait for.
        let (answers, left_over) = if ended { (run.answers(), run.left_over()) } else { (vec![], vec![]) };
        let limits = new.records.iter().flat_map(|r| &r.events).any(|e| matches!(e, EventBody::LimitsSeen { .. }));
        // Else one that was refused could come back for the next agent.
        let unanswered = if ended { Some(vec![]) } else { run.fewer_unanswered.then(|| run.unanswered.clone()) };
        let (mut events, mut next, mut marked) = (vec![], None, vec![]);
        // The user asked for the next one, and only a later close or delete takes that back.
        let go_on = !resuming.is_empty() && !closed && !deleted;
        let mut resumed = if go_on { Ok(Reply::Ok) } else { Err(Problem::Failed { text: "the agent of this chat was just being ended".into() }) };
        let to_save = !new.records.is_empty() || !new.extra.is_empty();
        // Known again each time the log is played, so nothing is lost when this can't be saved now.
        let (refused, given) = (std::mem::take(&mut run.refused), run.given.last().copied());
        if to_save || abilities.is_some() || key.is_some() || !refused.is_empty() {
            let (folder, keeper) = (&self.folder, &self.keeper);
            let saved = self.store.write(|w| {
                // First, because its turn may have ended by itself right behind.
                for (stop, no) in &refused {
                    let was = w.chat(chat)?.is_some_and(|c| c.stop == Some(*stop) && !c.to_stop);
                    if *no { w.keep_turn(chat, *stop)?; } else { w.stopped_nothing(chat, *stop)?; }
                    // The user stopped it more than once, and an earlier one holds.
                    if was && let Some(earlier) = given { w.stop(chat, earlier)?; }
                }
                let mut events = w.add_records(id, new.records)?;
                // With the records it came from: those are not looked at again after a restart. An agent the user has removed keeps nothing.
                if let Some(a) = &abilities && let Err(e) = w.set_abilities(&agent, a) && !matches!(e, loaf_store::Error::NotThere(_)) { return Err(e); }
                let at = now();
                events.extend(w.add_events(chat, at, new.extra)?);
                events.extend(w.add_events(chat, at, left_over)?);
                if let Some(list) = &unanswered { keep_unanswered(w, id, list)?; }
                let waits = ended && w.messages(MessageState::Waiting)?.iter().any(|m| m.chat == chat);
                // Also when the chat is to be deleted, because that may fail: who watches waits for the one or the other.
                if ended && (waits || go_on) {
                    // A message that came just as the agent ended by itself: the next one is saved together with that end, or it would seem
                    // that nothing more comes. After a crash in the middle of something the user decides.
                    let go_on = go_on || may_go_on && !unsure && !w.chat(chat)?.is_some_and(|c| c.line.paused) && !w.messages(MessageState::Sent)?.iter().any(|m| m.chat == chat);
                    if go_on && let Some(c) = w.chat(chat)? {
                        match next_run(w, folder, keeper, c) { Ok(r) => next = Some(r), Err(e) => { tracing::error!(%chat, "no new agent to go on: {e}"); if !resuming.is_empty() { resumed = Err(e); } } }
                    }
                    let what = match &next {
                        None if !waits => None,
                        Some(r) => { w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?; Some(EventBody::RunStarted { run: r.spec.run, resumed: r.spec.resume.is_some() }) }
                        None => Some(EventBody::Notice { level: NoticeLevel::Warning, text: "A message still waits. It goes to the agent when the chat is resumed, or together with the next message.".into() }),
                    };
                    events.extend(w.add_events(chat, at, what.into_iter().collect())?);
                }
                if closed { events.extend(w.add_events(chat, at, vec![EventBody::Closed])?); }
                mark_costs(w, chat, key)?;
                if abilities.is_some() { marked = mark_chats(w, &agent)?; }
                for (c, result) in &answers { w.command_done(*c, at, result)?; }
                if ended { for c in &resuming { w.command_done(*c, at, &resumed)?; } }
                Ok(events)
            });
            events = match saved { Ok(e) => e, Err(e) => return self.not_saved(id, &e) };
        }
        let behind = {
            let Some(run) = self.runs.get_mut(&id) else { return };
            run.all_shown(to_save);
            if to_save { run.fewer_unanswered = false; }
            run.behind()
        };
        let changed = !events.is_empty();
        let mut events = events.into_iter().map(|event| FromEngine::Event { event });
        let mut told: Vec<FromEngine> = new.order.into_iter().filter_map(|o| match o { Some(live) => Some(FromEngine::Live { chat, live }), None => events.next() }).collect();
        told.extend(events);
        self.show(chat, &told);
        if changed || abilities.is_some() || key.is_some() { self.line_changed(chat); }
        for c in marked { self.line_changed(c); }
        // They have every event, but came before it was known what is being written.
        if !behind { for screen in self.screens.iter().filter(|(_, s)| matches!(s.watching.get(&chat), Some(Seen::Events))).map(|(id, _)| *id).collect::<Vec<_>>() { self.unfinished(screen, chat); } }
        if limits || abilities.is_some() { self.agent_changed(&agent); }
        if ended {
            let (deleting, given) = self.runs.remove(&id).map(|mut r| (std::mem::take(&mut r.deleting), r.all_answers())).unwrap_or_default();
            for (c, result) in answers { self.answer(c, result); }
            for c in given { self.answer(c, Ok(Reply::Ok)); }
            for c in resuming { self.answer(c, resumed.clone()); }
            if !deleting.is_empty() {
                let result = self.remove(chat, &deleting);
                for c in deleting { self.answer(c, result.clone()); }
            }
            if let Some(r) = next { self.connect(r, Duration::ZERO); }
        }
    }

    /// Tells what was saved without a run's log.
    pub(crate) fn saved(&mut self, chat: ChatId, events: Vec<Event>) {
        if events.is_empty() { return; }
        self.show(chat, &events.into_iter().map(|event| FromEngine::Event { event }).collect::<Vec<_>>());
        self.line_changed(chat);
    }

    fn show(&mut self, chat: ChatId, told: &[FromEngine]) {
        self.screens.retain(|_, s| {
            let live = match s.watching.get(&chat) { Some(Seen::All) => true, Some(Seen::Events) => false, Some(Seen::Older(_)) | None => return true };
            told.iter().filter(|m| live || !matches!(m, FromEngine::Live { .. })).all(|m| s.tell(m.clone()))
        });
    }

    /// Tells every screen how the chat stands in a list, unless only its time is new.
    pub(crate) fn line_changed(&mut self, chat: ChatId) {
        match self.store.chat(chat) {
            Ok(Some(c)) => {
                // It came back with what is new in this chat, maybe with something that doesn't show in its line.
                let project = c.line.project;
                if self.removed.contains(&project) && self.store.project(project).is_ok_and(|p| p.is_some_and(|p| !p.removed)) { self.project_changed(project); }
                if self.lines.get(&chat).is_some_and(|old| ChatLine { changed: c.line.changed, ..old.clone() } == c.line) { return; }
                self.tell_all(&FromEngine::Chat { chat: Box::new(c.line.clone()) });
                self.lines.insert(chat, c.line);
            }
            Ok(None) => {}
            Err(e) => tracing::error!(%chat, "the chat can't be read: {e}"),
        }
    }

    pub(crate) fn project_changed(&mut self, project: ProjectId) {
        match self.store.project(project) {
            Ok(Some(project)) => {
                if project.removed { self.removed.insert(project.id); } else { self.removed.remove(&project.id); }
                self.tell_all(&FromEngine::Project { project });
            }
            Ok(None) => {}
            Err(e) => tracing::error!(%project, "the project can't be read: {e}"),
        }
    }

    /// The chat is gone.
    pub(crate) fn forget(&mut self, chat: ChatId) {
        self.lines.remove(&chat);
        for s in self.screens.values_mut() { s.watching.remove(&chat); }
        self.tell_all(&FromEngine::ChatDeleted { chat });
    }

    pub(crate) fn tell(&mut self, screen: u64, m: FromEngine) { if self.screens.get(&screen).is_some_and(|s| !s.tell(m)) { self.screens.remove(&screen); } }
    pub(crate) fn tell_all(&mut self, m: &FromEngine) { self.screens.retain(|_, s| s.tell(m.clone())); }

    /// The next older events for a screen. When it has them all: what is being written now, and from then on everything that is new.
    pub(crate) fn page(&mut self, screen: u64) {
        loop {
            let Some(s) = self.screens.get_mut(&screen) else { return };
            let Some((chat, after)) = s.watching.iter().find_map(|(c, seen)| match seen { Seen::Older(a) => Some((*c, *a)), _ => None }) else { return };
            let (events, more) = match self.store.events_after(chat, after, PAGE) {
                Ok(e) => e,
                Err(e) => { tracing::error!(%chat, "the history can't be read: {e}"); s.tell(FromEngine::Bye { reason: e.to_string() }); self.screens.remove(&screen); return }
            };
            let last = events.last().map(|e| e.seq);
            let next = match last.filter(|_| more) { Some(seq) => Seen::Older(After::Seq(seq)), None => Seen::Events };
            s.watching.insert(chat, next);
            for event in events { if !s.tell(FromEngine::Event { event }) { self.screens.remove(&screen); return; } }
            if !more && self.run_of(chat).is_none_or(|r| !r.behind()) { self.unfinished(screen, chat); }
            // Goes on when it has these.
            if last.is_some() { return; }
        }
    }

    fn unfinished(&mut self, screen: u64, chat: ChatId) {
        let live = self.run_of(chat).map(|r| r.unfinished.clone()).unwrap_or_default();
        if let Some(s) = self.screens.get_mut(&screen) { s.watching.insert(chat, Seen::All); }
        for live in live { self.tell(screen, FromEngine::Live { chat, live }); }
    }

    fn picture(&self) -> loaf_store::Result<Picture> { let s = &self.store; Ok(Picture { pos: s.last_pos()?, projects: s.projects()?, areas: s.areas()?, chats: s.chats()?, agents: self.agents()?, removed: self.gone() }) }

    // Agents

    pub(crate) fn agents(&self) -> loaf_store::Result<Vec<AgentLine>> {
        Ok(self.store.agents()?.into_iter().map(|SavedAgent { setup: s, tested, abilities, limits }| AgentLine {
            found: self.found.get(&s.id).copied(), signed_in: self.signed.get(&s.id).copied(), id: s.id, name: s.name, talk: s.talk, program: s.program, args: s.args, env_names: s.env.0.into_keys().collect(), tested, abilities, limits,
        }).collect())
    }
    pub(crate) fn agent_changed(&mut self, agent: &AgentId) {
        match self.agents() {
            Ok(all) => if let Some(a) = all.into_iter().find(|a| a.id == *agent) { self.tell_all(&FromEngine::Agent { agent: Box::new(a) }); },
            Err(e) => tracing::error!("the agents can't be read: {e}"),
        }
    }
    pub(crate) fn looks_for_the_first_time(&self) -> bool { self.looking && !self.looked }
    /// Answers when it is known which are there. When that takes too long it says so: "not looked yet" is not "not there".
    pub(crate) fn agents_later(&mut self, screen: u64, id: CommandId) {
        self.want_agents.push((screen, id));
        let tx = self.tx.clone();
        tokio::spawn(async move { tokio::time::sleep(LOOK_WITHIN).await; tx.send(Msg::LooksOn(screen, id)).await.ok(); });
    }
    /// Beside the heart: a folder in the search path may be on a sleeping network drive, and the user's shell is asked for that path first.
    pub(crate) fn look_for_agents(&mut self) {
        if self.looking { return; }
        let Ok(agents) = self.store.agents() else { return };
        self.looking = true;
        self.news.clear();
        let tx = self.tx.clone();
        tokio::spawn(async move { tx.send(Msg::Found(tokio::task::spawn_blocking(move || look_for(&agents)).await.unwrap_or_default())).await.ok(); });
    }
    /// What such a look found.
    pub(crate) fn programs_found(&mut self, mut found: HashMap<AgentId, bool>) {
        (self.looking, self.looked) = (false, true);
        let any = !found.is_empty();
        found.retain(|a, _| !self.news.contains(a));
        let changed: Vec<_> = found.iter().filter(|(a, f)| self.found.get(*a) != Some(f)).map(|(a, _)| a.clone()).collect();
        self.found.extend(found);
        for a in changed { self.agent_changed(&a); }
        // One that was saved meanwhile without having run.
        if any && self.store.agents().is_ok_and(|all| all.iter().any(|a| !self.found.contains_key(&a.setup.id))) { self.look_for_agents(); }
        for (screen, id) in std::mem::take(&mut self.want_agents) {
            let result = self.agents().map(|agents| Reply::Agents { agents }).map_err(Problem::from);
            self.tell(screen, FromEngine::Answer { id, result });
        }
    }
    /// It has just run.
    pub(crate) fn is_found(&mut self, agent: &AgentId) { self.found.insert(agent.clone(), true); self.news.insert(agent.clone()); }
}

/// Saves this stop of the user's for the turn that goes on now. One that a pause gave meanwhile doesn't count: the user's is the last word. But that one stays
/// as long as only a message is on its way, because the user's may find nothing to stop.
pub(crate) fn keep_stop(store: &mut Store, chat: ChatId, stop: CommandId) -> loaf_store::Result<()> {
    match store.chat(chat)? { Some(c) if c.stop.is_none() && c.status.works() || c.to_stop && c.status.in_turn() => store.write(|w| w.stop(chat, stop)), _ => Ok(()) }
}

/// Marks a chat that costs extra money. `key`: whether its own agent told just now that it is paid with an API key. `true`: the mark is another one now.
pub(crate) fn mark_costs(w: &Writer, chat: ChatId, key: Option<bool>) -> loaf_store::Result<bool> {
    let Some(c) = w.chat(chat)? else { return Ok(false) };
    let extra = match (key, w.agent(&c.line.agent)) {
        (Some(key), _) => Some(key),
        // Claude has no models that cost extra by themselves, and its list says how the last chat was paid that told, not this one. (Of its key it
        // tells only when a turn begins.)
        (None, Ok(Some(a))) if a.setup.talk != Talk::Claude => c.line.model.as_deref().and_then(|m| a.abilities.costs_extra(m)),
        // Or it is removed, or can't be read.
        _ => None,
    };
    // Not known: the mark stays as it is.
    let Some(extra) = extra.filter(|e| *e != c.line.costs_extra) else { return Ok(false) };
    w.set_costs_extra(chat, extra)?;
    Ok(true)
}

/// The same for all chats of an agent, after it told of its models. Gives those with another mark.
pub(crate) fn mark_chats(w: &Writer, agent: &AgentId) -> loaf_store::Result<Vec<ChatId>> {
    let chats = match w.chats() {
        Ok(c) => c,
        // What the agent told is saved all the same.
        Err(loaf_store::Error::Unreadable(why)) => { tracing::error!("the chats can't be marked by what they cost: {why}"); return Ok(vec![]) }
        Err(e) => return Err(e),
    };
    let mut marked = vec![];
    for c in chats.into_iter().filter(|c| c.agent == *agent) { if mark_costs(w, c.id, None)? { marked.push(c.id); } }
    Ok(marked)
}

fn look_for(agents: &[SavedAgent]) -> HashMap<AgentId, bool> {
    let usual = search_path().ok().flatten().map(OsString::from).or_else(|| env::var_os("PATH"));
    agents.iter().map(|a| {
        let own = a.setup.env.0.iter().find(|(k, _)| is_path(k)).map(|(_, v)| v.into());
        (a.setup.id.clone(), loaf_keeper::find(&a.setup.program, own.or_else(|| usual.clone())).is_some())
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use loaf_core::plugin::{Abilities, Env, Model};
    use loaf_store::NewChat;

    #[test]
    fn only_its_own_agent_tells_whether_a_chat_of_claude_costs_extra() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path().join("history.db")).unwrap();
        let (chat, agent) = (ChatId::new(), AgentId::from("claude"));
        store.write(|w| {
            w.save_agent(&AgentSetup { id: agent.clone(), name: "Claude".into(), talk: Talk::Claude, program: "claude".into(), args: vec![], env: Env::default() })?;
            let project = w.project_for(dir.path())?.id;
            w.add_chat(&NewChat { id: chat, project, agent: agent.clone(), at: 1 })?;
            w.add_events(chat, 1, vec![EventBody::SettingChanged { setting: Setting::Model("small".into()) }])
        }).unwrap();
        // `list`: how the agent's models are marked.
        let mut after = |list: bool, key: Option<bool>| {
            let models = vec![Model { id: "small".into(), costs_extra: list, ..Model::default() }];
            store.write(|w| { w.set_abilities(&agent, &Abilities { models, ..Abilities::default() })?; w.add_events(chat, 1, vec![EventBody::TurnStarted])?; mark_costs(w, chat, key)?; mark_chats(w, &agent) }).unwrap();
            store.chat(chat).unwrap().unwrap().line.costs_extra
        };
        for (list, key, extra) in [(false, None, false), (true, None, false), (true, Some(true), true), (false, None, true), (true, Some(false), false), (false, Some(true), true)] { assert_eq!(after(list, key), extra, "{list} {key:?}"); }
        // An agent that is gone says nothing.
        store.write(|w| { w.remove_agent(&agent)?; mark_costs(w, chat, None) }).unwrap();
        assert!(store.chat(chat).unwrap().unwrap().line.costs_extra);
    }
}
