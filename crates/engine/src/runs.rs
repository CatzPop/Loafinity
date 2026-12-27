//! One start of an agent's program, as the heart sees it: what its plug-in made of the log, and the lines on their way to the agent.
//!
//! - A line for the agent waits in `undelivered` until the keeper has it, over any number of lost connections. Nothing goes out before the
//!   log was read as far as it went when the keeper said hello: until then the plug-in doesn't know how things are.
//! - What came from a record is saved by position. `saved`: everything up to there is in the history. `shown`: whoever watches was told
//!   everything up to there. Records without an event are not worth a write to the disk, so `shown` can be ahead.

use crate::{heart::{Heart, Msg, now}, link::{self, Says, Start}};
use loaf_agent_acp::Acp;
use loaf_agent_claude::Claude;
use loaf_core::{command::*, event::*, ids::*, keeper::*, plugin::*, status::Status};
use loaf_store::{AskState, FromRecord, SavedChat, Store};
use std::{collections::{HashSet, VecDeque}, env, path::{Path, PathBuf}, time::Duration};
use tokio::sync::mpsc::UnboundedSender;

/// A full disk, or a keeper that can't take a line now.
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// Longer, because the whole log is read again.
const AFTER_NOT_SAVED: Duration = Duration::from_secs(5);
/// How long an agent gets to end by itself.
const END_WITHIN_MS: u64 = 5000;

pub(crate) struct Run {
    pub chat: ChatId,
    pub agent: AgentId,
    talk: Talk,
    pub spec: RunSpec,
    pub start: Start,
    plugin: Box<dyn Plugin>,
    /// The newest connection. What older ones still say doesn't count.
    pub link: u64,
    to: Option<UnboundedSender<ToKeeper>>,
    /// How far the log went when the keeper said hello.
    goal: Option<u64>,
    /// Lines may go out: connected, and the log is read up to `goal`.
    open: bool,
    /// How often in a row it couldn't be reached.
    lost: u32,
    /// The last record the plug-in was given.
    at: u64,
    pub saved: u64,
    pub shown: u64,
    ready: Readiness,
    was_ready: bool,
    /// It couldn't sign in or open its chat, and never gets ready. It is being ended, so that the next message starts a new one.
    pub given_up: bool,
    undelivered: Vec<SendLine>,
    /// All that is in the log as given to the agent.
    passed_on: HashSet<LineId>,
    /// The line of a message or a stop that hasn't come back in the log. Until then the plug-in doesn't know of it, and would let a second
    /// message go, or an answer to a question that is being stopped.
    line_out: Option<LineId>,
    /// Messages the agent was given and hasn't taken up. One for after the turn waits for them: they may be a turn that is about to begin.
    on_way: HashSet<MessageId>,
    /// After a restart: what was sent, but maybe never got to the keeper. `None`: not looked up yet.
    again: Option<VecDeque<MessageId>>,
    /// A `Stop`, a `Set` or an `Answer`, with the line that does it once it could be made. An answer is done when it is saved, and has none.
    orders: Vec<(CommandId, ToAgent, Option<LineId>)>,
    /// These commands closed it.
    pub closing: Vec<CommandId>,
    /// These want its chat deleted, once it has ended.
    pub deleting: Vec<CommandId>,
    /// It is being ended because it can't take these while it runs. The next message starts one that has them.
    restarting: Vec<(CommandId, Setting)>,
    /// Settings the agent was given and hasn't answered.
    unanswered: Vec<(LineId, Setting)>,
    /// What came of orders: the agent has them, or can't take them.
    had: Vec<(CommandId, Result<Reply, Problem>)>,
    records: Vec<FromRecord>,
    /// Events without a record, behind those of the records.
    extra: Vec<EventBody>,
    /// What is new, in order. `None`: the next event.
    order: Vec<Option<Live>>,
    /// What is being written now, for whoever comes in the middle of it.
    pub unfinished: Vec<Live>,
    /// Running tools.
    tools: HashSet<ToolId>,
    /// Whether the last turn of this run left something undone: it is still going, was cut off, or waits for work in the background. `None`: there was none.
    undone: Option<bool>,
    pub ended: bool,
    pub abilities: Option<Abilities>,
    /// Something changed that may let a line go out.
    pub stir: bool,
    timer: bool,
}

/// What to do after something the keeper said.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Next { Nothing, Connect, TryLater }

/// All of a run that isn't saved.
pub(crate) struct Unsaved { pub records: Vec<FromRecord>, pub extra: Vec<EventBody>, pub order: Vec<Option<Live>> }

/// Whose run it is, and how it is to be.
pub(crate) struct Want { pub chat: ChatId, pub agent: AgentId, pub folder: PathBuf, pub resume: Option<SessionId>, pub model: Option<String>, pub effort: Option<String>, pub permissions: Permissions, pub folders: Vec<PathBuf> }

impl Run {
    /// `saved`: up to there its log is in the history already.
    pub fn new(chat: ChatId, (agent, talk): (AgentId, Talk), spec: RunSpec, log: PathBuf, pipe: String, program: Result<PathBuf, String>, saved: u64) -> Self {
        let plugin: Box<dyn Plugin> = match talk { Talk::Claude => Box::new(Claude::new(spec.clone())), Talk::Acp => Box::new(Acp::new(spec.clone())) };
        let file = log.with_extension("spec");
        let start = Start { program, spec: KeeperSpec { run: spec.run, chat, launch: plugin.launch(), log, pipe }, file, fresh: saved == 0 };
        Self {
            chat, agent, talk, spec, start, plugin, link: 0, to: None, goal: None, open: false, lost: 0, at: 0, saved, shown: saved, ready: Readiness::No, was_ready: false, given_up: false, undelivered: vec![], passed_on: HashSet::new(), line_out: None, on_way: HashSet::new(),
            again: None, orders: vec![], closing: vec![], deleting: vec![], restarting: vec![], unanswered: vec![], had: vec![], records: vec![], extra: vec![], order: vec![], unfinished: vec![], tools: HashSet::new(), undone: None, ended: false, abilities: None, stir: false, timer: false,
        }
    }

    /// The same run from the start of its log, because something of it couldn't be saved. `saved`: up to there it is.
    fn anew(self, saved: u64) -> Self {
        let new = Self::new(self.chat, (self.agent, self.talk), self.spec, self.start.spec.log, self.start.spec.pipe, self.start.program, saved);
        Self { shown: self.shown.max(saved), undelivered: self.undelivered, orders: self.orders.into_iter().map(|(c, o, _)| (c, o, None)).collect(), closing: self.closing, deleting: self.deleting, restarting: self.restarting, had: self.had, given_up: self.given_up, ..new }
    }

    /// The plug-in isn't yet where the screens are, so what is being written now isn't known.
    pub fn behind(&self) -> bool { self.at < self.shown }

    pub fn hear(&mut self, says: Says) -> Next {
        if self.ended { return Next::Nothing; }
        let run = self.spec.run;
        match says {
            Says::Up(to) => {
                (self.goal, self.open) = (None, false);
                self.to = Some(to);
                if self.ending() || self.given_up { self.end(); }
            }
            Says::Down => { self.lost += 1; return Next::Connect; }
            Says::Gone(why) => self.gone(why),
            Says::Said(FromKeeper::Hello { last, .. }) => { (self.goal, self.lost) = (Some(last), 0); self.try_open(); }
            Says::Said(FromKeeper::Record { record }) => {
                if record.pos > self.at + 1 { tracing::error!(%run, "after record {} came {}", self.at, record.pos); return Next::Connect; }
                if record.pos == self.at + 1 { self.record(record); self.try_open(); }
            }
            Says::Said(FromKeeper::Delivered { id, .. }) => self.arrived(&id),
            Says::Said(FromKeeper::NotDelivered { id, reason }) => { tracing::warn!(%run, %id, "a line didn't get to the agent: {reason}"); return Next::TryLater; }
            Says::Said(FromKeeper::Replaced) => tracing::error!(%run, "another engine talks with this keeper"),
            Says::Said(FromKeeper::Other) => {}
        }
        Next::Nothing
    }

    fn end(&self) { if let Some(to) = &self.to { to.send(ToKeeper::End { wait_ms: END_WITHIN_MS }).ok(); } }
    fn cut(&mut self) { (self.to, self.goal, self.open) = (None, None, false); }

    fn try_open(&mut self) {
        // A keeper takes lines from its first record on.
        if self.open || self.at == 0 || self.to.is_none() || self.goal.is_none_or(|g| self.at < g) { return; }
        (self.open, self.stir) = (true, true);
        self.lines_out();
    }

    /// Lines the keeper has already are ignored there.
    fn lines_out(&self) {
        let Some(to) = self.to.as_ref().filter(|_| self.open) else { return };
        for l in &self.undelivered { to.send(ToKeeper::Deliver { id: l.id.clone(), line: l.line.clone() }).ok(); }
    }

    fn deliver(&mut self, l: SendLine) {
        if self.passed_on.contains(&l.id) || self.undelivered.iter().any(|u| u.id == l.id) { return; }
        if let Some(to) = self.to.as_ref().filter(|_| self.open) { to.send(ToKeeper::Deliver { id: l.id.clone(), line: l.line.clone() }).ok(); }
        self.undelivered.push(l);
    }

    /// The keeper has this line.
    fn arrived(&mut self, id: &LineId) {
        self.undelivered.retain(|l| l.id != *id);
        let (had, unanswered) = (&mut self.had, &mut self.unanswered);
        self.orders.retain(|(c, what, line)| {
            let has = line.as_ref() == Some(id);
            if has { had.push((*c, Ok(Reply::Ok))); if let ToAgent::Set { setting, .. } = what { unanswered.push((id.clone(), setting.clone())); } }
            !has
        });
    }

    fn record(&mut self, r: Record) {
        self.at = r.pos;
        match &r.what {
            Said::Started { .. } => for l in self.plugin.opening() { self.deliver(l); },
            Said::Out { id, .. } => {
                self.passed_on.insert(id.clone());
                self.arrived(id);
                if self.line_out.as_ref() == Some(id) { (self.line_out, self.stir) = (None, true); }
            }
            // Its answer carries the id of the line, a yes or a no.
            Said::In { line, .. } => self.unanswered.retain(|(id, _)| !line.contains(&id.0)),
            _ => {}
        }
        let mut out = self.plugin.on_record(r.at, &r.what);
        let end = match r.what {
            Said::Ended { asked: true, .. } => Some(RunEnd::Asked),
            Said::Ended { code, .. } => Some(RunEnd::Died { code }),
            Said::CouldNotStart { reason } => Some(RunEnd::CouldNotStart { reason }),
            _ => None,
        };
        if let Some(end) = end { self.ended = true; out.push(Out::Event(EventBody::RunEnded { run: self.spec.run, end })); }
        let mut events = vec![];
        for o in out {
            match o {
                Out::Event(e) => { self.happened(&e); if r.pos > self.saved { events.push(e); self.order.push(None); } }
                Out::Live(l) => { self.written(&l); if r.pos > self.shown { self.order.push(Some(l)); } }
                // Also from records that are saved: the engine may have died between the saving and this.
                Out::Send(l) => self.deliver(l),
                Out::Ready(r) => (self.ready, self.was_ready, self.stir) = (r, self.was_ready || r != Readiness::No, true),
                // Old ones say how the agent was then, and it may have been updated since.
                Out::Abilities(a) => if r.pos > self.saved { self.abilities = Some(*a); },
                // For a resume after a crash (board step 15).
                Out::HistoryHas(_) | Out::HistoryDone => {}
            }
        }
        if !events.is_empty() { self.records.push(FromRecord { pos: r.pos, at: r.at, events }); }
    }

    fn gone(&mut self, why: Option<String>) {
        let mut events = vec![];
        let end = match why {
            Some(reason) if self.at == 0 && self.saved == 0 => RunEnd::CouldNotStart { reason },
            Some(reason) => { events.push(EventBody::Notice { level: NoticeLevel::Error, text: format!("What the agent did last can't be read: {reason}") }); RunEnd::Lost }
            None => RunEnd::Lost,
        };
        events.extend(self.plugin.on_lost().into_iter().filter_map(|o| match o { Out::Event(e) => Some(e), _ => None }));
        events.push(EventBody::RunEnded { run: self.spec.run, end });
        self.order.extend(events.iter().map(|_| None));
        self.extra = events;
        self.unfinished.clear();
        self.ended = true;
    }

    fn written(&mut self, l: &Live) {
        for u in &mut self.unfinished {
            match (u, l) {
                (Live::Text { block: a, piece }, Live::Text { block: b, piece: more }) | (Live::Thinking { block: a, piece }, Live::Thinking { block: b, piece: more }) if a == b => return piece.push_str(more),
                (Live::Tool { tool: a, piece }, Live::Tool { tool: b, piece: more }) if a == b => return piece.push_str(more),
                _ => {}
            }
        }
        self.unfinished.push(l.clone());
    }
    fn happened(&mut self, e: &EventBody) {
        match e {
            EventBody::ToolStarted { tool, .. } => { self.tools.insert(tool.clone()); }
            EventBody::ToolEnded { tool, .. } => { self.tools.remove(tool); }
            EventBody::MessageMoved { message, .. } => self.stir |= self.on_way.remove(message),
            EventBody::TurnEnded { end: TurnEnd::Failed { .. }, .. } if !self.was_ready && !self.ended && !self.given_up => { self.given_up = true; self.end(); }
            _ => {}
        }
        match e {
            EventBody::TurnStarted => self.undone = Some(true),
            EventBody::TurnEnded { end, need } => self.undone = Some(*end == TurnEnd::CutOff || matches!(need, Some(Need::Waiting(_)))),
            _ => {}
        }
        match e {
            EventBody::Text { block: of, .. } | EventBody::Thinking { block: of, .. } => self.unfinished.retain(|u| !matches!(u, Live::Text { block, .. } | Live::Thinking { block, .. } if block == of)),
            EventBody::ToolStarted { tool: of, .. } | EventBody::ToolEnded { tool: of, .. } => self.unfinished.retain(|u| !matches!(u, Live::Tool { tool, .. } if tool == of)),
            // Some thinking never becomes a finished block, and what a tool was to be given may be cut off by a stop. Tools in the background go on.
            EventBody::TurnEnded { .. } => { let tools = &self.tools; self.unfinished.retain(|u| matches!(u, Live::Tool { tool, .. } if tools.contains(tool))); }
            EventBody::RunEnded { .. } => self.unfinished.clear(),
            _ => {}
        }
    }

    /// Takes what is new. With "read up to here", also when the last records led to nothing.
    pub fn unsaved(&mut self) -> Unsaved {
        let mut records = std::mem::take(&mut self.records);
        if records.last().is_some_and(|r| r.pos < self.at) || !self.extra.is_empty() && self.at > self.saved { records.push(FromRecord { pos: self.at, at: now(), events: vec![] }); }
        Unsaved { records, extra: std::mem::take(&mut self.extra), order: std::mem::take(&mut self.order) }
    }
    pub fn all_shown(&mut self, saved: bool) {
        self.shown = self.shown.max(self.at);
        if saved { self.saved = self.saved.max(self.at); }
    }

    pub fn had(&mut self) -> Vec<(CommandId, Result<Reply, Problem>)> { std::mem::take(&mut self.had) }
    /// What its end answers. A `deleting` one isn't among them: it waits for more than that.
    pub fn answers(&self) -> Vec<(CommandId, Result<Reply, Problem>)> {
        let orders = self.orders.iter().map(|(c, what, _)| (*c, if matches!(what, ToAgent::Answer { .. }) { Err(Problem::AskGone) } else { Ok(Reply::Ok) }));
        self.closing.iter().chain(self.restarting.iter().map(|r| &r.0)).map(|c| (*c, Ok(Reply::Ok))).chain(orders).chain(self.had.iter().cloned()).collect()
    }
    /// It ended by itself while it had nothing to do, so a message that still waits may start the next one. Not if it never worked on anything:
    /// the next one might end the same way, and so on for good.
    pub fn may_go_on(&self) -> bool { self.undone == Some(false) && self.closing.is_empty() && self.deleting.is_empty() && !self.given_up }
    /// Settings it never got or never answered, for the next one. In the order they were given: a restart begins only when nothing is on its way.
    pub fn left_over(&self) -> Vec<EventBody> {
        let orders = self.orders.iter().filter_map(|o| match &o.1 { ToAgent::Set { setting, .. } => Some(setting), _ => None });
        self.unanswered.iter().map(|u| &u.1).chain(self.restarting.iter().map(|r| &r.1)).chain(orders).map(|s| EventBody::SettingChanged { setting: s.clone() }).collect()
    }

    /// Somebody asked for its end, so it takes no more messages.
    pub fn ending(&self) -> bool { !(self.closing.is_empty() && self.deleting.is_empty() && self.restarting.is_empty()) }
    /// Nothing is on its way to it, as far as this run knows.
    pub fn idle(&self) -> bool { self.ready == Readiness::ForTurn && self.on_way.is_empty() && self.orders.is_empty() }
    pub fn needs_new_start(&self, command: CommandId, setting: &Setting) -> bool {
        // Before it is ready, "not now" means something else.
        matches!(setting, Setting::Folders(_)) || self.was_ready && matches!(self.plugin.compose(&ToAgent::Set { command, setting: setting.clone() }), Err(Refused::NotNow(_)))
    }
    pub fn order(&mut self, command: CommandId, what: ToAgent) { self.orders.push((command, what, None)); self.stir = true; }
    pub fn close(&mut self, command: CommandId) { self.end_once(); self.closing.push(command); }
    pub fn delete(&mut self, command: CommandId) { self.end_once(); self.deleting.push(command); }
    pub fn restart(&mut self, command: CommandId, setting: Setting) { self.end_once(); self.restarting.push((command, setting)); }
    fn end_once(&self) { if !self.ending() { self.end(); } }
    /// It is new, so nothing was sent to it before.
    pub fn nothing_sent(mut self) -> Self { self.again = Some(VecDeque::new()); self }
}

/// A line the keeper would refuse for good. Its length counts as JSON text, which is six times as long at most.
fn too_long(l: &SendLine) -> bool { l.line.len() > MAX_LINE / 6 && serde_json::to_string(&l.line).is_ok_and(|j| j.len() > MAX_LINE) }

/// The lines for a message. `Err(None)`: not now; `Err(Some(why))`: never.
fn lines_for(store: &loaf_store::Store, plugin: &dyn Plugin, m: &loaf_store::SavedMessage) -> loaf_store::Result<Result<Vec<SendLine>, Option<String>>> {
    let (mut images, mut paths) = (vec![], vec![]);
    for a in &m.attachments {
        match a {
            Attachment::Path { path } => paths.push(path.clone()),
            Attachment::Image { name, .. } => match store.image(name) {
                Ok(Some(i)) => images.push(i),
                Ok(None) => return Ok(Err(Some(format!("its picture {name} isn't there any more")))),
                Err(loaf_store::Error::Unreadable(why)) => return Ok(Err(Some(why))),
                Err(e) => return Err(e),
            },
        }
    }
    let pictures = !images.is_empty();
    Ok(plugin.compose(&ToAgent::Message { message: m.id, text: m.text.clone(), images, paths, now: false }).map_err(|e| match e {
        Refused::NotNow(_) => None,
        Refused::CannotDo if pictures => Some("this agent takes no pictures".into()),
        e => Some(e.to_string()),
    }))
}

impl Heart {
    pub(crate) fn run_of(&mut self, chat: ChatId) -> Option<&mut Run> { self.runs.values_mut().find(|r| r.chat == chat) }

    /// After a start of the engine: the runs without an end. Their keepers may still be there.
    pub(crate) fn take_over(&mut self) -> loaf_store::Result<()> {
        let agents = self.store.agents()?;
        // Chat by chat, so one that can't be read doesn't keep the others from going on. It still counts as running, and gets no second agent.
        for c in self.store.chats()?.into_iter().filter(|c| c.running) {
            let runs = match self.store.runs(c.id) { Ok(r) => r, Err(e) => { tracing::error!(chat = %c.id, "the agent of this chat is left alone: {e}"); continue } };
            let Some(talk) = agents.iter().find(|a| a.setup.id == c.agent).map(|a| a.setup.talk) else { tracing::error!(chat = %c.id, "nobody knows how to talk with \"{}\" now, so it is left alone", c.agent); continue };
            for r in runs.into_iter().filter(|r| !r.ended) {
                let run = Run::new(c.id, (c.agent.clone(), talk), r.spec, r.log, r.pipe, self.keeper.clone(), r.read_pos);
                self.connect(run, Duration::ZERO);
            }
        }
        Ok(())
    }

    pub(crate) fn new_run(&self, w: Want) -> Result<Run, Problem> { new_run(&self.store, &self.folder, &self.keeper, w) }

    /// Starts its keeper if there was none, or connects to it, and reads on.
    pub(crate) fn connect(&mut self, mut run: Run, wait: Duration) {
        self.links += 1;
        run.cut();
        run.link = self.links;
        run.start.fresh = run.at == 0 && run.saved == 0;
        tokio::spawn(link::follow(run.start.clone(), run.at + 1, run.link, wait, self.tx.clone()));
        self.runs.insert(run.spec.run, run);
    }

    pub(crate) fn keeper(&mut self, id: RunId, link: u64, says: Says) {
        let Some(run) = self.runs.get_mut(&id).filter(|r| r.link == link) else { return };
        match run.hear(says) {
            Next::Nothing => {}
            Next::TryLater => self.try_later(id),
            Next::Connect => {
                let wait = Duration::from_millis(100 << run.lost.min(7));
                if let Some(run) = self.runs.remove(&id) { self.connect(run, wait); }
            }
        }
    }

    fn try_later(&mut self, id: RunId) {
        let Some(run) = self.runs.get_mut(&id).filter(|r| !r.timer) else { return };
        run.timer = true;
        let tx = self.tx.clone();
        tokio::spawn(async move { tokio::time::sleep(TRY_AGAIN).await; tx.send(Msg::Again(id)).await.ok(); });
    }
    pub(crate) fn again(&mut self, id: RunId) {
        let Some(run) = self.runs.get_mut(&id) else { return };
        (run.timer, run.stir) = (false, true);
        run.lines_out();
    }

    /// What came from its log couldn't be saved, so it is as if it was never read.
    pub(crate) fn not_saved(&mut self, id: RunId, why: &loaf_store::Error) {
        tracing::error!(run = %id, "what an agent did isn't saved yet: {why}");
        let Some(run) = self.runs.remove(&id) else { return };
        let saved = match self.store.run(id) {
            Ok(Some(r)) => r.read_pos,
            Ok(None) => {
                for c in run.answers().into_iter().map(|a| a.0).chain(run.deleting) { self.finish(c, Err(Problem::NotThere { what: "chat".into() })); }
                return;
            }
            Err(_) => run.saved,
        };
        self.connect(run.anew(saved), AFTER_NOT_SAVED);
    }

    /// Lets out what can go to the agent now: a stop or a setting, and else the next message.
    pub(crate) fn advance(&mut self, id: RunId) {
        if let Err(e) = self.try_advance(id) {
            tracing::error!(run = %id, "a message has to wait: {e}");
            self.try_later(id);
        }
    }

    fn try_advance(&mut self, id: RunId) -> loaf_store::Result<()> {
        loop {
            let Some(run) = self.runs.get_mut(&id) else { return Ok(()) };
            run.stir = false;
            let chat = run.chat;
            if !run.open || run.ending() || run.given_up || run.line_out.is_some() { return Ok(()); }
            // Before the stops: one may be meant for such a message, and must come behind it.
            if run.again.is_none() {
                let sent = sent_in(&self.store, chat, id)?;
                if let Some(run) = self.runs.get_mut(&id) { run.on_way = sent.iter().copied().collect(); run.again = Some(sent); }
                // The engine may have died between saving an answer and handing it over.
                for (_, ask, answer) in self.store.answers_given()?.into_iter().filter(|a| a.0 == chat) {
                    let Some(run) = self.runs.get_mut(&id) else { return Ok(()) };
                    match run.plugin.compose(&ToAgent::Answer { ask, answer }) { Ok(lines) => for l in lines { run.deliver(l); }, Err(e) => tracing::warn!(run = %id, "an answer isn't given again: {e}") }
                }
                continue;
            }
            let mut at_work = false;
            if let Some(m) = run.again.as_ref().and_then(|a| a.front().copied()) {
                let lines = match self.store.message(m)?.filter(|m| m.state == MessageState::Sent).map(|m| lines_for(&self.store, &*run.plugin, &m)).transpose()? {
                    Some(Ok(lines)) => Some(lines),
                    // The agent works on it. Asked again when that changes.
                    Some(Err(None)) => { at_work = true; None }
                    Some(Err(Some(e))) => { tracing::error!(run = %id, message = %m, "a message can't be sent again: {e}"); run.on_way.remove(&m); Some(vec![]) }
                    None => { run.on_way.remove(&m); Some(vec![]) }
                };
                if let Some(lines) = lines {
                    run.again.as_mut().map(VecDeque::pop_front);
                    for l in lines.into_iter().filter(|l| !run.passed_on.contains(&l.id)).collect::<Vec<_>>() { run.line_out = Some(l.id.clone()); run.deliver(l); }
                    continue;
                }
            }

            // One at a time, so that the second answer to a question finds the first one. Not past a stop: that may take the question away.
            if let Some(i) = run.orders.iter().take_while(|o| !matches!(o.1, ToAgent::Stop { .. })).position(|o| matches!(o.1, ToAgent::Answer { .. })) {
                let (command, what, _) = run.orders[i].clone();
                let ToAgent::Answer { ask, answer } = &what else { continue };
                let lines = match self.store.ask(chat, ask)?.map(|a| a.state) {
                    Some(AskState::Open) => run.plugin.compose(&what).map_err(|e| match e { Refused::CannotDo => Problem::CannotDo, Refused::NotNow(text) => Problem::Failed { text }, Refused::NoSuchAsk(_) => Problem::AskGone }),
                    state => Err(no_answer(state)),
                };
                // First saved: an engine that dies now hands it over again, and nobody else can answer meanwhile.
                if lines.is_ok() { self.store.write(|w| { w.give_answer(chat, ask, answer)?; w.command_done(command, now(), &Ok(Reply::Ok)) })?; }
                run.orders.remove(i);
                match lines {
                    Ok(lines) => { for l in lines { run.deliver(l); } self.answer(command, Ok(Reply::Ok)); }
                    Err(e) => self.finish(command, Err(e)),
                }
                continue;
            }

            let mut not_now = vec![];
            for i in 0..run.orders.len() {
                let (command, what, None) = run.orders[i].clone() else { continue };
                // Behind a stop, and looked at again when that is in the log.
                if matches!(what, ToAgent::Answer { .. }) { continue; }
                let setting = matches!(what, ToAgent::Set { .. });
                if setting && !run.was_ready { continue; }
                match run.plugin.compose(&what) {
                    Ok(lines) => for l in lines {
                        // It was on its way before a restart.
                        if run.passed_on.contains(&l.id) { run.had.push((command, Ok(Reply::Ok))); } else { run.orders[i].2 = Some(l.id.clone()); if !setting { run.line_out = Some(l.id.clone()); } run.deliver(l); }
                    },
                    Err(Refused::CannotDo) if setting => run.had.push((command, Err(Problem::CannotDo))),
                    Err(_) if setting => if let ToAgent::Set { setting, .. } = what { not_now.push((command, setting)); },
                    // Nothing runs any more, which is what was wanted.
                    Err(e) => { tracing::info!(run = %id, "nothing to stop: {e}"); run.had.push((command, Ok(Reply::Ok))); }
                }
            }
            let had: Vec<_> = run.had.iter().map(|h| h.0).collect();
            run.orders.retain(|o| !had.contains(&o.0) && !not_now.iter().any(|n| n.0 == o.0));
            // Given before it was ready, and now it shows that the agent must be started again for it.
            if !not_now.is_empty() {
                run.stir = true;
                for (command, setting) in not_now {
                    match self.set(command, chat, setting) { Ok(false) => {} Ok(true) => self.answer(command, Ok(Reply::Ok)), Err(e) => self.finish(command, Err(e)) }
                }
                continue;
            }
            if at_work || run.line_out.is_some() { return Ok(()); }
            // The stop had nothing to stop.
            if run.orders.iter().any(|o| matches!(o.1, ToAgent::Answer { .. })) { continue; }

            let ready = run.ready;
            if ready == Readiness::No { return Ok(()); }
            let after = ready == Readiness::ForTurn && run.on_way.is_empty();
            let Some(m) = self.store.messages(MessageState::Waiting)?.into_iter().find(|m| m.chat == chat && (m.when != When::After || after)) else { return Ok(()) };
            let moved = |state| EventBody::MessageMoved { message: m.id, state };
            let (events, lines) = match lines_for(&self.store, &*run.plugin, &m)? {
                Ok(lines) if !lines.iter().any(too_long) => (vec![moved(MessageState::Sent)], lines),
                Err(None) => return Ok(()),
                // It would hold up everything behind it for good.
                no => {
                    let why = no.err().flatten().unwrap_or_else(|| "it is too long".into());
                    (vec![EventBody::Notice { level: NoticeLevel::Error, text: format!("A message was not sent: {why}") }, moved(MessageState::TakenBack)], vec![])
                }
            };
            // First saved as sent: an engine that dies now hands it over again, and the keeper knows whether it had it.
            let events = self.store.write(|w| w.add_events(chat, now(), events))?;
            self.saved(chat, events);
            let Some(run) = self.runs.get_mut(&id) else { return Ok(()) };
            if !lines.is_empty() { run.on_way.insert(m.id); }
            for l in lines { run.line_out = Some(l.id.clone()); run.deliver(l); }
        }
    }
}

/// A run that isn't saved yet, and not started. `logs`: their folder.
pub(crate) fn new_run(store: &Store, logs: &Path, keeper: &Result<PathBuf, String>, w: Want) -> Result<Run, Problem> {
    let setup = store.agent(&w.agent)?.ok_or_else(|| Problem::NotThere { what: "agent".into() })?.setup;
    let mut agent = setup.launch(w.folder);
    // The agent gets the engine's own environment, but its plug-in sees only this one, and must know where Claude keeps its history.
    const FOLDER: &str = "CLAUDE_CONFIG_DIR";
    if setup.talk == Talk::Claude && !agent.env.0.keys().any(|k| k.eq_ignore_ascii_case(FOLDER)) && let Some(d) = env::var(FOLDER).ok().filter(|d| !d.is_empty()) { agent.env.0.insert(FOLDER.into(), d); }
    let run = RunId::new();
    let spec = RunSpec {
        run, agent, resume: w.resume, new_session: SessionId(uuid::Uuid::new_v4().to_string()), folders: w.folders, model: w.model, effort: w.effort, permissions: w.permissions, note: None,
        home: dirs::home_dir().ok_or_else(|| Problem::Failed { text: "Windows names no folder of the user".into() })?,
    };
    Ok(Run::new(w.chat, (setup.id, setup.talk), spec, logs.join(format!("{run}.log")), format!("loaf-keeper-{run}"), keeper.clone(), 0).nothing_sent())
}

/// The agent of a chat started again, to go on with it.
pub(crate) fn next_run(store: &Store, logs: &Path, keeper: &Result<PathBuf, String>, c: SavedChat) -> Result<Run, Problem> {
    let l = c.line;
    let folder = store.projects()?.into_iter().find(|p| p.id == l.project).map(|p| p.folder).ok_or_else(|| Problem::NotThere { what: "project".into() })?;
    new_run(store, logs, keeper, Want { chat: l.id, agent: l.agent, folder, resume: c.session, model: l.model, effort: l.effort, permissions: l.permissions, folders: l.folders })
}

/// The messages that were sent to this run and nothing more is known of. Those of an earlier run are not simply sent again: nobody knows whether
/// its agent had them.
fn sent_in(store: &loaf_store::Store, chat: ChatId, run: RunId) -> loaf_store::Result<VecDeque<MessageId>> {
    let mut sent: VecDeque<_> = store.messages(MessageState::Sent)?.into_iter().filter(|m| m.chat == chat).map(|m| m.id).collect();
    let (mut here, mut before) = (HashSet::new(), None);
    while !sent.is_empty() {
        let (events, more) = store.history(chat, before, 1000)?;
        let start = events.iter().rposition(|e| matches!(e.body, EventBody::RunStarted { run: r, .. } if r == run));
        here.extend(events[start.unwrap_or(0)..].iter().filter_map(|e| match e.body { EventBody::MessageMoved { message, state: MessageState::Sent } => Some(message), _ => None }));
        if start.is_some() || !more { break; }
        before = events.first().map(|e| e.seq);
    }
    sent.retain(|m| here.contains(m));
    Ok(sent)
}

/// Why a question that isn't open takes no answer.
pub(crate) fn no_answer(state: Option<AskState>) -> Problem {
    match state { None => Problem::NotThere { what: "question".into() }, Some(AskState::Gone) => Problem::AskGone, Some(_) => Problem::AlreadyAnswered }
}

/// Whether a stop has anything to stop.
pub(crate) fn busy(s: &Status) -> bool { s.in_turn() || s.open_asks().next().is_some() || matches!(s.state(), loaf_core::status::ChatState::Working | loaf_core::status::ChatState::Waiting) }
