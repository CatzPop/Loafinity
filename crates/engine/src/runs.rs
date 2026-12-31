//! One start of an agent's program, as the heart sees it: what its plug-in made of the log, and the lines on their way to the agent.
//!
//! - A line for the agent waits in `undelivered` until the keeper has it, over any number of lost connections. Nothing goes out before the
//!   log was read as far as it went when the keeper said hello: until then the plug-in doesn't know how things are.
//! - What came from a record is saved by position. `saved`: everything up to there is in the history. `shown`: whoever watches was told
//!   everything up to there. Records without an event are not worth a write to the disk, so `shown` can be ahead.

use crate::{heart::{Heart, Msg, keep_stop, now}, link::{self, Says, Start}, pause::GO_ON};
use loaf_agent_acp::Acp;
use loaf_agent_claude::Claude;
use loaf_core::{Millis, command::*, event::*, ids::*, keeper::*, plugin::*, status::Status};
use loaf_store::{AskState, FromRecord, SavedAsk, SavedChat, Store, Writer};
use loaf_keeper::Program;
use std::{collections::{BTreeMap, HashSet, VecDeque}, env, path::{Path, PathBuf}, time::Duration};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

/// A full disk, or a keeper that can't take a line now.
const TRY_AGAIN: Duration = Duration::from_secs(1);
/// Longer, because the whole log is read again.
const AFTER_NOT_SAVED: Duration = Duration::from_secs(5);
/// Where Claude keeps its history, when it isn't the usual place.
const CLAUDE_FOLDER: &str = "CLAUDE_CONFIG_DIR";
const DAY: Millis = 24 * 60 * 60 * 1000;
/// Claude's tool that plans turns for later. The next agent of a chat takes up what an earlier one planned (seen with 2.1.358, though the tool's own words say
/// it is gone). But nothing comes while no agent runs.
const PLANS: &str = "CronCreate";
/// Until when such a turn may still come.
fn planned_until(input: &Value, at: Millis) -> Millis {
    // Again and again ends after 30 days. Once may be far ahead.
    if matches!(input["recurring"], Value::Null | Value::Bool(true)) { at.saturating_add(31 * DAY) } else { Millis::MAX }
}
/// Tools of Claude that make it begin a turn by itself later, or go on without telling it as work in the background. That ends with the agent. They last an
/// hour at most, but while the PC sleeps no time passes for them.
const WAKES: [&str; 2] = ["ScheduleWakeup", "Monitor"];
/// What the user allowed Claude with this line, an answer, that ends with this agent: a rule, and a way of working. The rest is in Claude's settings files.
/// `now`: how the chat lets it work already. The next agent works like that too, and Claude doesn't tell of it again.
fn allows_only_here(line: &str, now: Permissions) -> (bool, bool) {
    if !line.contains("updatedPermissions") { return (false, false); }
    let v: Value = serde_json::from_str(line).unwrap_or_default();
    let (mode, rules): (Vec<_>, Vec<_>) = v["response"]["response"]["updatedPermissions"].as_array().into_iter().flatten().partition(|p| p["type"] == "setMode");
    (rules.iter().any(|p| !matches!(p["destination"].as_str(), Some("userSettings" | "projectSettings" | "localSettings"))), mode.iter().any(|p| !(now == Permissions::EditsOk && p["mode"] == "acceptEdits")))
}
/// The stop that Claude answers with this line. `true`: with a no.
fn stop_answered(line: &str) -> Option<(CommandId, bool)> {
    if !line.contains("\"stop:") { return None; }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "control_response" { return None; }
    Some((v["response"]["request_id"].as_str()?.strip_prefix("stop:")?.parse().ok()?, v["response"]["subtype"] == "error"))
}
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
    /// Of our messages, those that are in the agent's own history, as it told while it opened the chat again. `true`: and it has told them all.
    history_has: (HashSet<MessageId>, bool),
    /// What an earlier run left behind as sent is looked up.
    looked_back: bool,
    /// It couldn't sign in or open its chat, and never gets ready. It is being ended, so that the next message starts a new one.
    pub given_up: bool,
    undelivered: Vec<SendLine>,
    /// All that is in the log as given to the agent.
    passed_on: HashSet<LineId>,
    /// The lines of a message or of stops that haven't come back in the log. Until then the plug-in doesn't know of them, and would let a
    /// second message go, or an answer to a question that is being stopped.
    not_back: HashSet<LineId>,
    /// Messages the agent was given and hasn't taken up. One for after the turn waits for them: they may be a turn that is about to begin.
    on_way: HashSet<MessageId>,
    /// Messages the agent has read and not answered yet, also before their turn begins: it is not idle then. One that Claude drops before its
    /// turn is told as `Unclear`. Should it ever say nothing, the end of the next turn clears it.
    taken: HashSet<MessageId>,
    /// After a restart: what was sent, but maybe never got to the keeper. `None`: not looked up yet.
    again: Option<VecDeque<MessageId>>,
    /// A `Stop`, a `Set` or an `Answer`, with the line that does it once it could be made. An answer leaves the list when it is saved, and has none.
    orders: Vec<(CommandId, ToAgent, Option<LineId>)>,
    /// Answers that are saved, also as done. Who gave one is told when its line is in the log: until then the question is still shown.
    answering: Vec<(CommandId, LineId)>,
    answered: Vec<CommandId>,
    /// These want the chat to go on, asked before it was known whether the agent is still there.
    pub resuming: Vec<CommandId>,
    /// These commands closed it.
    pub closing: Vec<CommandId>,
    /// These want its chat deleted, once it has ended.
    pub deleting: Vec<CommandId>,
    /// It is being ended because it can't take these while it runs. The next message starts one that has them.
    restarting: Vec<(CommandId, Setting)>,
    /// Settings that were made into a line and not answered by the agent. Also in the database, before the line goes out: see `UNANSWERED`.
    pub unanswered: Vec<(LineId, Setting)>,
    /// One of them is answered, and the database still has it.
    pub fewer_unanswered: bool,
    /// Its log couldn't be read to the end, so what isn't in it may have been there.
    unread: bool,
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
    /// Until when something may come by itself: by `WAKES`, and by `PLANS`. `looked_before`: what earlier runs of its chat planned is in it.
    wakes: Millis,
    planned: Millis,
    looked_before: bool,
    /// The user allowed it something that the next run wouldn't know. A way of working is one only until Claude tells of it: then the chat keeps it.
    allowed_here: (bool, bool),
    /// Of the open questions of an ACP agent: the answers that allow something for good. Grok forgets it with its end (seen with 2.0.25), of others nobody knows.
    for_good: HashSet<(AskId, String)>,
    /// As the chat has them, so far as this run's log tells.
    permissions: Permissions,
    /// Its program, when that began, and when it first began a turn and a tool.
    pid: u32,
    began: Millis,
    first_turn: Option<Millis>,
    first_tool: Option<Millis>,
    /// When it last did something or was given a line, by its log: so it stays the same when the engine is started again.
    last: Millis,
    /// It is being ended because it was idle, or with all others when the engine then stayed. The next message, or a resume, starts the next one.
    resting: bool,
    /// It is being ended together with all others. No next one is started for it, whatever waits.
    pub quitting: bool,
    /// Its keeper was told to end it, maybe over a connection that is lost now.
    told_to_end: bool,
    pub ended: bool,
    pub abilities: Option<Abilities>,
    /// Something changed that may let a line go out.
    pub stir: bool,
    timer: bool,
    in_turn: bool,
    /// The stops in the log behind which no turn has ended yet.
    pub given: Vec<CommandId>,
    /// Stops that did nothing, so their turn goes on. `true`: the agent said no. Else it had nothing to stop yet.
    pub refused: Vec<(CommandId, bool)>,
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
    pub fn new(chat: ChatId, (agent, talk): (AgentId, Talk), spec: RunSpec, log: PathBuf, pipe: String, program: Result<Program, String>, saved: u64) -> Self {
        let plugin = plugin_for(talk, spec.clone());
        let (file, permissions) = (log.with_extension("spec"), spec.permissions);
        let start = Start { program, spec: KeeperSpec { run: spec.run, chat, launch: plugin.launch(), log, pipe }, file, fresh: saved == 0 };
        Self {
            chat, agent, talk, spec, start, plugin, link: 0, to: None, goal: None, open: false, lost: 0, at: 0, saved, shown: saved, ready: Readiness::No, was_ready: false, history_has: (HashSet::new(), false), looked_back: false, given_up: false, undelivered: vec![], passed_on: HashSet::new(), not_back: HashSet::new(), on_way: HashSet::new(), taken: HashSet::new(),
            again: None, orders: vec![], answering: vec![], answered: vec![], resuming: vec![], closing: vec![], deleting: vec![], restarting: vec![], unanswered: vec![], fewer_unanswered: false, unread: false, had: vec![], records: vec![], extra: vec![], order: vec![], unfinished: vec![], tools: HashSet::new(), undone: None, wakes: 0, planned: 0, looked_before: false, allowed_here: (false, false), for_good: HashSet::new(), permissions, pid: 0, began: 0, first_turn: None, first_tool: None, last: 0, resting: false, quitting: false, told_to_end: false, ended: false, abilities: None, stir: false, timer: false, in_turn: false, given: vec![], refused: vec![],
        }
    }

    /// The same run from the start of its log, because something of it couldn't be saved. `saved`: up to there it is.
    fn anew(self, saved: u64) -> Self {
        let new = Self::new(self.chat, (self.agent, self.talk), self.spec, self.start.spec.log, self.start.spec.pipe, self.start.program, saved);
        Self { shown: self.shown.max(saved), undelivered: self.undelivered, orders: self.orders.into_iter().map(|(c, o, _)| (c, o, None)).collect(), closing: self.closing, deleting: self.deleting, restarting: self.restarting, had: self.had, answering: self.answering, answered: self.answered, resuming: self.resuming, unanswered: self.unanswered, fewer_unanswered: self.fewer_unanswered, given_up: self.given_up, resting: self.resting, quitting: self.quitting, told_to_end: self.told_to_end, ..new }
    }

    /// Whether the agent is still started like this one was.
    pub fn is_of(&self, s: &AgentSetup) -> bool { self.talk == s.talk && started_as(&self.spec.agent, s, env::var(CLAUDE_FOLDER).ok().as_deref()) }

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
            Says::Said(FromKeeper::Delivered { id, .. }) => self.arrived(&id, false),
            Says::Said(FromKeeper::NotDelivered { id, reason }) => { tracing::warn!(%run, %id, "a line didn't get to the agent: {reason}"); return Next::TryLater; }
            Says::Said(FromKeeper::Replaced) => tracing::error!(%run, "another engine talks with this keeper"),
            Says::Said(FromKeeper::Other) => {}
        }
        Next::Nothing
    }

    fn end(&mut self) { if let Some(to) = &self.to { to.send(ToKeeper::End { wait_ms: END_WITHIN_MS }).ok(); self.told_to_end = true; } }
    fn cut(&mut self) { (self.to, self.goal, self.open) = (None, None, false); }

    fn try_open(&mut self) {
        // A keeper takes lines from its first record on.
        if self.open || self.ended || self.at == 0 || self.to.is_none() || self.goal.is_none_or(|g| self.at < g) { return; }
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

    /// The same for a line without which nothing else may go.
    fn deliver_alone(&mut self, l: SendLine) {
        if self.passed_on.contains(&l.id) { return; }
        self.not_back.insert(l.id.clone());
        self.deliver(l);
    }

    /// The keeper has this line. `logged`: and it was read in the log.
    fn arrived(&mut self, id: &LineId, logged: bool) {
        self.undelivered.retain(|l| l.id != *id);
        let had = &mut self.had;
        self.orders.retain(|(c, what, line)| {
            // A stop takes the open questions away, and that is known only from the log.
            let has = line.as_ref() == Some(id) && (logged || !matches!(what, ToAgent::Stop { .. }));
            if has { had.push((*c, Ok(Reply::Ok))); }
            !has
        });
    }

    fn record(&mut self, r: Record) {
        self.at = r.pos;
        match &r.what {
            Said::Started { pid } => { (self.pid, self.began) = (*pid, r.at); for l in self.plugin.opening() { self.deliver(l); } }
            Said::Out { id, line } => {
                let new = if self.talk == Talk::Claude { allows_only_here(line, self.permissions) } else { (false, false) };
                self.allowed_here = (self.allowed_here.0 || new.0, self.allowed_here.1 || new.1);
                self.passed_on.insert(id.clone());
                // So Claude's and ACP's plug-in name it.
                self.given.extend(id.0.strip_prefix("stop").and_then(|i| i.get(1..)?.parse::<CommandId>().ok()));
                self.arrived(id, true);
                self.stir |= self.not_back.remove(id);
                let answered = &mut self.answered;
                self.answering.retain(|(c, line)| { if line == id { answered.push(*c); } line != id });
            }
            // Its answer carries the id of the line, a yes or a no.
            Said::In { line, .. } => {
                let before = self.unanswered.len();
                self.unanswered.retain(|(id, _)| !line.contains(&id.0));
                self.fewer_unanswered |= self.unanswered.len() < before;
                if self.talk == Talk::Claude && let Some((stop, no)) = stop_answered(line) && (no || !self.in_turn && self.given.contains(&stop)) {
                    self.given.retain(|g| *g != stop);
                    self.refused.push((stop, no));
                }
            }
            _ => {}
        }
        let mut out = self.plugin.on_record(r.at, &r.what);
        if matches!(r.what, Said::Out { .. }) || out.iter().any(|o| matches!(o, Out::Event(_) | Out::Live(_))) { self.last = r.at; }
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
                Out::Event(e) => { self.happened(r.at, &e); if r.pos > self.saved { events.push(e); self.order.push(None); } }
                Out::Live(l) => { self.written(&l); if r.pos > self.shown { self.order.push(Some(l)); } }
                // Also from records that are saved: the engine may have died between the saving and this.
                Out::Send(l) => self.deliver(l),
                Out::Ready(r) => (self.ready, self.was_ready, self.stir) = (r, self.was_ready || r != Readiness::No, true),
                // Old ones say how the agent was then, and it may have been updated since.
                Out::Abilities(a) => if r.pos > self.saved { self.abilities = Some(*a); },
                Out::HistoryHas(m) => { self.history_has.0.insert(m); }
                Out::HistoryDone => (self.history_has.1, self.stir) = (true, true),
            }
        }
        if !events.is_empty() { self.records.push(FromRecord { pos: r.pos, at: r.at, events }); }
    }

    fn gone(&mut self, why: Option<String>) {
        // It may have been in the middle of something that isn't in what could be read.
        if why.is_some() || self.at < self.saved { (self.undone, self.unread) = (Some(true), true); }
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
    fn happened(&mut self, at: Millis, e: &EventBody) {
        match e {
            EventBody::ToolStarted { tool, name, input, .. } => {
                self.tools.insert(tool.clone());
                self.first_tool.get_or_insert(at);
                if name == PLANS { self.planned = self.planned.max(planned_until(input, at)); }
                if WAKES.contains(&name.as_str()) { self.wakes = self.wakes.max(at.saturating_add(7 * DAY)); }
            }
            EventBody::ToolEnded { tool, .. } => { self.tools.remove(tool); }
            EventBody::MessageMoved { message, state } => {
                self.stir |= self.on_way.remove(message);
                if *state == MessageState::TakenUp { self.taken.insert(*message); } else { self.stir |= self.taken.remove(message); }
            }
            EventBody::TurnEnded { end: TurnEnd::Failed { .. }, .. } if !self.was_ready && !self.ended && !self.given_up => { self.given_up = true; self.end(); }
            _ => {}
        }
        match e {
            EventBody::Asked { ask } if self.talk == Talk::Acp => if let AskWhat::Approval { options, .. } = &ask.what { self.for_good.extend(options.iter().filter(|o| o.what == ChoiceKind::AllowAlways).map(|o| (ask.id.clone(), o.id.clone()))); },
            EventBody::AskAnswered { ask, answer: Answer::Choice { id, .. } } if self.for_good.contains(&(ask.clone(), id.clone())) => self.allowed_here.0 = true,
            EventBody::TurnStarted => { self.first_turn.get_or_insert(at); (self.undone, self.in_turn) = (Some(true), true); }
            EventBody::SettingChanged { setting: Setting::Permissions(p) } => (self.permissions, self.allowed_here.1) = (*p, false),
            EventBody::TurnEnded { end, need } => {
                self.undone = Some(*end == TurnEnd::CutOff || matches!(need, Some(Need::Waiting(_))));
                // Not when the last end is told again.
                if std::mem::take(&mut self.in_turn) { self.given.clear(); }
            }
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

    pub fn had(&mut self) -> Vec<(CommandId, Result<Reply, Problem>)> {
        // Only here, where what came last is saved: an end may have come right behind. One that is being ended is gone in a moment, and then
        // the next one is started.
        if self.open && !self.ended && !self.given_up && !self.ending() { self.had.extend(self.resuming.drain(..).map(|c| (c, Ok(Reply::Ok)))); }
        std::mem::take(&mut self.had)
    }
    /// The commands the agent has now, before they are answered.
    pub fn just_had(&self) -> Vec<CommandId> { self.had.iter().map(|h| h.0).collect() }
    /// This stop is in the log, and the turn it was for is over.
    pub fn stop_is_over(&self, stop: CommandId) -> bool { self.open && !self.given.contains(&stop) && self.passed_on.iter().any(|l| l.0.strip_prefix("stop").is_some_and(|i| i.ends_with(&stop.to_string()))) }
    /// Answers the agent has now. That they are done is saved already.
    pub fn answered(&mut self) -> Vec<CommandId> { std::mem::take(&mut self.answered) }
    /// The same at its end, when it has no more to say: they were saved, and that it ended the chat shows.
    pub fn all_answers(&mut self) -> Vec<CommandId> { self.answered.drain(..).chain(self.answering.drain(..).map(|a| a.0)).collect() }
    /// What its end answers. A `deleting` one isn't among them: it waits for more than that.
    pub fn answers(&self) -> Vec<(CommandId, Result<Reply, Problem>)> {
        let orders = self.orders.iter().map(|(c, what, _)| (*c, if matches!(what, ToAgent::Answer { .. }) { Err(Problem::AskGone) } else { Ok(Reply::Ok) }));
        self.closing.iter().chain(self.restarting.iter().map(|r| &r.0)).map(|c| (*c, Ok(Reply::Ok))).chain(orders).chain(self.had.iter().cloned()).collect()
    }
    /// It ended by itself while it had nothing to do, so a message that still waits may start the next one. Not if it never worked on anything:
    /// the next one might end the same way, and so on for good. One that was ended because it was idle did nothing wrong.
    pub fn may_go_on(&self) -> bool { (self.undone == Some(false) || self.undone.is_none() && self.resting) && self.taken.is_empty() && self.closing.is_empty() && self.deleting.is_empty() && !self.given_up && !self.quitting }
    /// It has ended: what became of a message that was sent to it. `None`: only the next run can tell, from what the agent says while it opens
    /// the chat again.
    fn fate(&self, m: MessageId) -> Option<MessageState> {
        // A keeper writes a line down before it passes it on. So what isn't in the whole log never got to the agent.
        if !self.unread && !self.in_log(m) { return Some(MessageState::Waiting); }
        match self.plugin.history() {
            HistoryWay::WhenResuming => None,
            HistoryWay::None => Some(MessageState::Unclear),
            HistoryWay::File { under, name } => {
                // The folder in between is named by the agent. More than one: a "yes" of any counts, and a "no" only of all.
                let files: Vec<_> = std::fs::read_dir(&under).into_iter().flatten().flatten().map(|d| d.path().join(&name)).filter(|f| f.is_file()).collect();
                let told: Vec<_> = files.iter().map(|f| match std::fs::read(f) {
                    Ok(text) => self.plugin.arrived(&String::from_utf8_lossy(&text), m),
                    Err(e) => { tracing::error!("{} can't be read: {e}", f.display()); Arrived::CannotTell }
                }).collect();
                Some(if told.contains(&Arrived::Yes) { MessageState::TakenUp } else if !told.is_empty() && told.iter().all(|t| *t == Arrived::No) { MessageState::Waiting } else { MessageState::Unclear })
            }
        }
    }
    /// The ids of its lines hold the message's, in every way of talking.
    fn in_log(&self, m: MessageId) -> bool { let m = m.to_string(); self.passed_on.iter().any(|l| l.0.contains(&m)) }

    /// It has ended: tells of each message it was sent and never took up what became of it, right before the end itself. `true`: one of them may
    /// have reached the agent, so what comes next is for the user to decide.
    pub fn tell_fates(&self, sent: impl IntoIterator<Item = MessageId>, new: &mut Unsaved) -> bool {
        let list = if new.extra.is_empty() { new.records.last_mut().map(|r| &mut r.events) } else { Some(&mut new.extra) };
        let Some(end) = list.filter(|l| matches!(l.last(), Some(EventBody::RunEnded { .. }))) else { return false };
        let (mut told, mut unsure, mut cut) = (vec![], false, !self.taken.is_empty() && self.undone != Some(true));
        for message in sent {
            unsure |= self.unread || self.in_log(message);
            let Some(state) = self.fate(message) else { continue };
            cut |= state != MessageState::Waiting;
            told.push(EventBody::MessageMoved { message, state });
        }
        // The agent had one, or may have had it, and never began with it or never got to say so: that is a turn cut off, not a chat that is done.
        if cut { told.push(EventBody::TurnEnded { end: TurnEnd::CutOff, need: None }); }
        new.order.extend(told.iter().map(|_| None));
        let at = end.len() - 1;
        end.splice(at..at, told);
        unsure
    }

    /// Settings it never got or never answered, for the next one. In the order they were given: a restart begins only when nothing is on its way.
    pub fn left_over(&self) -> Vec<EventBody> {
        let orders = self.orders.iter().filter_map(|o| match &o.1 { ToAgent::Set { setting, .. } => Some(setting), _ => None });
        // One that never got to it, and that nobody waits for: the engine ended before it could hand it over.
        self.unanswered.iter().filter(|u| self.unread || self.passed_on.contains(&u.0)).map(|u| &u.1).chain(self.restarting.iter().map(|r| &r.1)).chain(orders).map(|s| EventBody::SettingChanged { setting: s.clone() }).collect()
    }

    /// It is there, and all it did is read.
    pub fn is_open(&self) -> bool { self.open }
    /// Its end was asked for, so it takes no more lines.
    pub fn ending(&self) -> bool { self.resting || self.ending_for_somebody() }
    /// And by a command. Else it was only idle, and what comes for it now goes to the next one.
    pub fn ending_for_somebody(&self) -> bool { self.quitting || !(self.closing.is_empty() && self.deleting.is_empty() && self.restarting.is_empty()) }
    pub fn resting(&self) -> bool { self.resting }
    /// Whether it has done nothing since `since`, and has nothing left to do as far as this run knows. Any doubt is a no.
    fn quiet(&self, since: Millis) -> bool {
        // One that only opened its chat again has nothing to do either.
        let done = self.undone == Some(false) || self.undone.is_none() && self.spec.resume.is_some();
        self.open && !self.ended && !self.given_up && !self.ending() && self.last < since && self.idle() && done && self.wakes.max(self.planned) < since && self.allowed_here == (false, false) && self.tools.is_empty()
            && self.undelivered.is_empty() && self.not_back.is_empty() && self.unanswered.is_empty() && self.answering.is_empty() && self.resuming.is_empty() && self.again.as_ref().is_some_and(VecDeque::is_empty)
    }
    /// A program it seems to have started for the user, that ends with it. An error: it can't be told.
    fn left_running(&self) -> std::io::Result<Option<String>> {
        // Without a turn nobody asked it for anything yet: what it started is its own.
        loaf_keeper::left_running(self.spec.run, (self.pid, self.began), self.first_turn.or_else(|| self.undone.is_none().then(now)), self.first_tool)
    }
    /// What is lost when it is ended now and its chat goes on with another one, in words for the user.
    fn lost_with_it(&self) -> Option<String> {
        let lost: Vec<_> = [
            match self.left_running() {
                Ok(p) => p.map(|p| format!("a program it started ({p}) ends too")),
                Err(e) => { tracing::debug!(run = %self.spec.run, "its programs can't be told: {e}"); Some("a program it started may end too".into()) }
            },
            (self.allowed_here != (false, false)).then(|| if self.talk == Talk::Acp { "it may ask again for what you allowed for good" } else { "it asks again for what you allowed only for this session" }.into()),
            (self.wakes >= now()).then(|| "if it was to wake up by itself soon, it doesn't".into()),
            (self.planned >= now()).then(|| "what it planned for later doesn't come while no agent runs".into()),
        ].into_iter().flatten().collect();
        (!lost.is_empty()).then(|| format!("The agent is ended for a new setting, and started again when the chat goes on: {}.", lost.join("; ")))
    }
    /// Nothing is on its way to it, as far as this run knows.
    pub fn idle(&self) -> bool { self.ready == Readiness::ForTurn && self.on_way.is_empty() && self.taken.is_empty() && self.orders.is_empty() }
    /// The first answer that isn't behind a stop: that may take the question away.
    fn next_answer(&self) -> Option<usize> { self.orders.iter().take_while(|o| !matches!(o.1, ToAgent::Stop { .. })).position(|o| matches!(o.1, ToAgent::Answer { .. })) }
    pub fn needs_new_start(&self, command: CommandId, setting: &Setting) -> bool {
        // Before it is ready, "not now" means something else.
        matches!(setting, Setting::Folders(_)) || self.was_ready && matches!(self.plugin.compose(&ToAgent::Set { command, setting: setting.clone() }), Err(Refused::NotNow(_)))
    }
    /// Once: after a restart a saved stop is ordered here, and by a screen that asks again.
    pub fn order(&mut self, command: CommandId, what: ToAgent) { if !self.orders.iter().any(|o| o.0 == command) { self.orders.push((command, what, None)); self.stir = true; } }
    /// This saved stop has still to go out: it isn't in the log, nobody has ordered it here, and there is something to stop.
    fn owes(&self, stop: CommandId) -> bool {
        !self.orders.iter().any(|o| matches!(o.1, ToAgent::Stop { command } if command == stop)) && self.plugin.compose(&ToAgent::Stop { command: stop }).is_ok_and(|l| !l.iter().any(|l| self.passed_on.contains(&l.id)))
    }
    pub fn close(&mut self, command: CommandId) { self.end_once(); self.closing.push(command); }
    pub fn delete(&mut self, command: CommandId) { self.end_once(); self.deleting.push(command); }
    pub fn quit(&mut self) { self.end_once(); self.quitting = true; }
    /// The engine doesn't quit after all. A keeper that was told to end its agent can't be told otherwise: then it is as with an idle one, and
    /// the next message starts the next. One that wasn't goes on.
    pub fn stay(&mut self) { if self.quitting { (self.quitting, self.resting, self.stir) = (false, self.resting || self.told_to_end, true); } }
    pub fn restart(&mut self, command: CommandId, setting: Setting) { self.end_once(); self.restarting.push((command, setting)); }
    fn end_once(&mut self) { if !self.ending() { self.end(); } }
    /// It is new, so nothing was sent to it before.
    pub fn nothing_sent(mut self) -> Self { self.again = Some(VecDeque::new()); self }
}

/// A line the keeper would refuse for good. Its length counts as JSON text, which is six times as long at most.
fn too_long(l: &SendLine) -> bool { l.line.len() > MAX_LINE / 6 && serde_json::to_string(&l.line).is_ok_and(|j| j.len() > MAX_LINE) }

/// The settings its agent hasn't answered, by run. Only those of runs without an end.
const UNANSWERED: &str = "unanswered";

/// Writes down what of this run is unanswered.
pub(crate) fn keep_unanswered(w: &Writer, run: RunId, list: &[(LineId, Setting)]) -> loaf_store::Result<()> {
    let mut all: BTreeMap<String, Vec<(LineId, Setting)>> = match w.setting(UNANSWERED) {
        Ok(all) => all.unwrap_or_default(),
        // Not written over. Then only an engine that is ended at the wrong moment forgets one.
        Err(loaf_store::Error::Unreadable(why)) => { tracing::error!("the settings without an answer can't be read: {why}"); return Ok(()) }
        Err(e) => return Err(e),
    };
    let changed = if list.is_empty() { all.remove(&run.to_string()).is_some() } else { all.insert(run.to_string(), list.to_vec()).is_none_or(|old| old != list) };
    if changed { w.set_setting(UNANSWERED, &all)?; }
    Ok(())
}

/// The lines for a message. `Err(None)`: not now; `Err(Some(why))`: never. `now`: break into the turn, if the agent can.
fn lines_for(store: &loaf_store::Store, plugin: &dyn Plugin, m: &loaf_store::SavedMessage, now: bool) -> loaf_store::Result<Result<Vec<SendLine>, Option<String>>> {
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
    let compose = |now| plugin.compose(&ToAgent::Message { message: m.id, text: m.text.clone(), images: images.clone(), paths: paths.clone(), now });
    // Accepted before it was known that the agent can't: then it goes like any other.
    Ok(match compose(now) { Err(Refused::CannotDo) if now => compose(false), r => r }.map_err(|e| match e {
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
        let mut unanswered: BTreeMap<String, Vec<(LineId, Setting)>> = match self.store.setting(UNANSWERED) {
            Ok(all) => all.unwrap_or_default(),
            Err(e) => { tracing::error!("the settings without an answer can't be read: {e}"); BTreeMap::new() }
        };
        // Chat by chat, so one that can't be read doesn't keep the others from going on. It still counts as running, and gets no second agent.
        for c in self.store.chats()?.into_iter().filter(|c| c.running) {
            let runs = match self.store.runs(c.id) { Ok(r) => r, Err(e) => { tracing::error!(chat = %c.id, "the agent of this chat is left alone: {e}"); continue } };
            let Some(talk) = agents.iter().find(|a| a.setup.id == c.agent).map(|a| a.setup.talk) else { tracing::error!(chat = %c.id, "nobody knows how to talk with \"{}\" now, so it is left alone", c.agent); continue };
            for r in runs.into_iter().filter(|r| !r.ended) {
                let mut run = Run::new(c.id, (c.agent.clone(), talk), r.spec, r.log, r.pipe, self.keeper.clone(), r.read_pos);
                run.unanswered = unanswered.remove(&run.spec.run.to_string()).unwrap_or_default();
                self.connect(run, Duration::ZERO);
            }
        }
        Ok(())
    }

    /// Ends the agents that have been idle for long, to free their memory. Their chats stay as they are.
    pub(crate) fn rest_idle(&mut self) {
        let since = now().saturating_sub(self.idle.as_millis() as Millis);
        for id in self.runs.iter().filter(|(_, r)| r.quiet(since)).map(|(id, _)| *id).collect::<Vec<_>>() {
            match self.may_rest(id, since) {
                Ok(true) => if let Some(r) = self.runs.get_mut(&id) {
                    tracing::info!(run = %id, "ended, it was idle");
                    r.end_once();
                    r.resting = true;
                },
                Ok(false) => {}
                Err(e) => tracing::warn!(run = %id, "whether it is idle can't be read: {e}"),
            }
        }
    }

    /// What the history says of a run that is quiet: nothing is lost with its end, and the next one can go on.
    fn may_rest(&mut self, id: RunId, since: Millis) -> loaf_store::Result<bool> {
        let Some(run) = self.runs.get(&id) else { return Ok(false) };
        let chat = run.chat;
        // One that doesn't tell of work in the background may have some.
        if !self.store.agent(&run.agent)?.is_some_and(|a| a.abilities.resume && a.abilities.tells_background) { return Ok(false); }
        let Some(c) = self.store.chat(chat)? else { return Ok(false) };
        if c.session.is_none() || busy(&c.status) { return Ok(false); }
        for state in [MessageState::Waiting, MessageState::Sent] { if self.store.messages(state)?.iter().any(|m| m.chat == chat) { return Ok(false); } }
        self.look_before(id)?;
        let Some(run) = self.runs.get(&id).filter(|r| r.planned < since) else { return Ok(false) };
        // Last, because it asks the system. One that isn't known of may be there: then the agent stays.
        match run.left_running() {
            Ok(left) => Ok(left.inspect(|p| tracing::debug!(run = %id, "not ended, {p} still runs")).is_none()),
            Err(e) => { tracing::debug!(run = %id, "not ended, its programs can't be told: {e}"); Ok(false) }
        }
    }

    /// Claude may take up again what an earlier run of the chat planned. Looked at once per run.
    fn look_before(&mut self, id: RunId) -> loaf_store::Result<()> {
        let Some(run) = self.runs.get_mut(&id).filter(|r| r.spec.resume.is_some() && !r.looked_before) else { return Ok(()) };
        let planned = self.store.uses_of(run.chat, PLANS)?.iter().map(|(at, input)| planned_until(input, *at)).max();
        (run.planned, run.looked_before) = (run.planned.max(planned.unwrap_or(0)), true);
        Ok(())
    }

    /// Before an agent is ended for a setting: its chat shows what is lost with it.
    pub(crate) fn tell_lost(&mut self, chat: ChatId) -> loaf_store::Result<()> {
        let Some(id) = self.run_of(chat).map(|r| r.spec.run) else { return Ok(()) };
        self.look_before(id)?;
        let Some(text) = self.runs.get(&id).and_then(Run::lost_with_it) else { return Ok(()) };
        let events = self.store.write(|w| w.add_events(chat, now(), vec![EventBody::Notice { level: NoticeLevel::Warning, text }]))?;
        self.saved(chat, events);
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
        let Some(mut run) = self.runs.remove(&id) else { return };
        let saved = match self.store.run(id) {
            Ok(Some(r)) => r.read_pos,
            Ok(None) => {
                for c in run.all_answers() { self.answer(c, Ok(Reply::Ok)); }
                for c in run.answers().into_iter().map(|a| a.0).chain(run.deleting).chain(run.resuming) { self.finish(c, Err(Problem::NotThere { what: "chat".into() })); }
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
            if !run.open || run.ending() || run.given_up || !run.not_back.is_empty() { return Ok(()); }
            // Before the stops: one may be meant for such a message, and must come behind it.
            if run.again.is_none() {
                let sent = sent_in(&self.store, chat, id)?;
                // The engine may have died between saving an answer and handing it over. All is read before anything is noted as done: when
                // one can't be, all of this comes again.
                let asks: Vec<AskId> = self.store.chat(chat)?.map(|c| c.status.open_asks().cloned().collect()).unwrap_or_default();
                let mut given = vec![];
                for ask in asks {
                    match self.store.ask(chat, &ask) {
                        Ok(Some(SavedAsk { state: AskState::Given, answer: Some(answer), .. })) => given.push((ask, answer)),
                        Ok(_) => {}
                        // It stays so, and nothing else is to wait for it.
                        Err(loaf_store::Error::Unreadable(why)) => tracing::error!(run = %id, "an answer isn't given again, it can't be read: {why}"),
                        Err(e) => return Err(e),
                    }
                }
                let Some(run) = self.runs.get_mut(&id) else { return Ok(()) };
                run.on_way = sent.iter().copied().collect();
                run.again = Some(sent);
                for (ask, answer) in given {
                    match run.plugin.compose(&ToAgent::Answer { ask, answer }) { Ok(lines) => for l in lines { run.deliver(l); }, Err(e) => tracing::warn!(run = %id, "an answer isn't given again: {e}") }
                }
                continue;
            }
            // What an earlier agent was sent and nobody could tell of. Before anything new goes out: it comes first.
            if !run.looked_back && (run.history_has.1 || run.ready != Readiness::No) {
                let here = sent_in(&self.store, chat, id)?;
                let moves: Vec<_> = self.store.messages(MessageState::Sent)?.into_iter().filter(|m| m.chat == chat && !here.contains(&m.id)).map(|m| {
                    let (has, all) = &run.history_has;
                    EventBody::MessageMoved { message: m.id, state: if has.contains(&m.id) { MessageState::TakenUp } else if *all { MessageState::Waiting } else { MessageState::Unclear } }
                }).collect();
                let events = self.store.write(|w| w.add_events(chat, now(), moves))?;
                run.looked_back = true;
                self.saved(chat, events);
                continue;
            }
            let mut at_work = false;
            if let Some(m) = run.again.as_ref().and_then(|a| a.front().copied()) {
                let lines = match self.store.message(m)?.filter(|m| m.state == MessageState::Sent).map(|m| lines_for(&self.store, &*run.plugin, &m, m.when == When::Now)).transpose()? {
                    Some(Ok(lines)) => Some(lines),
                    // The agent works on it. Asked again when that changes. It holds up nothing that could go now: as long as it is on its way,
                    // one that is to break in has to wait as well.
                    Some(Err(None)) => { at_work = true; None }
                    Some(Err(Some(e))) => { tracing::error!(run = %id, message = %m, "a message can't be sent again: {e}"); run.on_way.remove(&m); Some(vec![]) }
                    None => { run.on_way.remove(&m); Some(vec![]) }
                };
                if let Some(lines) = lines {
                    run.again.as_mut().map(VecDeque::pop_front);
                    for l in lines { run.deliver_alone(l); }
                    continue;
                }
            }

            // One of a pause, or one the engine died with before it got there. Now that the whole log is read it is known whether it did, and whether the
            // agent asks something: with a stop for a pause that would be gone, unseen.
            if let Some(c) = self.store.chat(chat)? && let Some(stop) = c.stop && run.owes(stop) {
                if !c.line.asks.is_empty() && (c.to_stop || self.store.messages(MessageState::Waiting)?.iter().any(|m| m.chat == chat && m.text == GO_ON)) {
                    self.store.write(|w| w.keep_turn(chat, stop))?;
                    continue;
                }
                run.order(stop, ToAgent::Stop { command: stop });
            }

            // One at a time, so that the second answer to a question finds the first one.
            if let Some(i) = run.next_answer() {
                let (command, what, _) = run.orders[i].clone();
                let ToAgent::Answer { ask, answer } = &what else { continue };
                let lines = match self.store.ask(chat, ask)?.map(|a| a.state) {
                    Some(AskState::Open) => run.plugin.compose(&what).map_err(|e| match e { Refused::CannotDo => Problem::CannotDo, Refused::NotNow(text) => Problem::Failed { text }, Refused::NoSuchAsk(_) => Problem::AskGone })
                        // Saved, it would use the question up and never arrive.
                        .and_then(|lines| if lines.iter().any(too_long) { Err(Problem::Failed { text: "the answer is too long for the agent".into() }) } else { Ok(lines) }),
                    state => Err(no_answer(state)),
                };
                // First saved: an engine that dies now hands it over again, and nobody else can answer meanwhile.
                if lines.is_ok() { self.store.write(|w| { w.give_answer(chat, ask, answer)?; w.command_done(command, now(), &Ok(Reply::Ok)) })?; }
                run.orders.remove(i);
                match lines {
                    Ok(lines) => match lines.last().filter(|l| !run.passed_on.contains(&l.id)).map(|l| l.id.clone()) {
                        Some(last) => { run.answering.push((command, last)); for l in lines { run.deliver(l); } }
                        None => self.answer(command, Ok(Reply::Ok)),
                    },
                    Err(e) => self.finish(command, Err(e)),
                }
                continue;
            }

            let (mut not_now, mut failed) = (vec![], None);
            'orders: for i in 0..run.orders.len() {
                let (command, what, None) = run.orders[i].clone() else { continue };
                // Behind a stop, and looked at again when that is in the log.
                if matches!(what, ToAgent::Answer { .. }) { continue; }
                let setting = matches!(what, ToAgent::Set { .. });
                if setting && !run.was_ready { continue; }
                // Given while the log was read.
                let composed = if matches!(what, ToAgent::Set { setting: Setting::Folders(_), .. }) { Err(Refused::NotNow("folders".into())) } else { run.plugin.compose(&what) };
                match composed {
                    Ok(lines) => for l in lines {
                        // It was on its way before a restart.
                        if run.passed_on.contains(&l.id) {
                            // A stop for a turn that is over isn't one of the turn that goes on now, unless it met that.
                            if matches!(what, ToAgent::Stop { .. }) && let Err(e) = if run.given.contains(&command) { keep_stop(&mut self.store, chat, command) } else { self.store.write(|w| w.stopped_nothing(chat, command)) } { failed = Some(e); break 'orders; }
                            run.had.push((command, Ok(Reply::Ok)));
                            continue;
                        }
                        if let ToAgent::Set { setting, .. } = &what && !run.unanswered.iter().any(|u| u.0 == l.id) {
                            let mut list = run.unanswered.clone();
                            list.push((l.id.clone(), setting.clone()));
                            // First saved: an engine that is ended before the agent answers still knows it for the next one.
                            if let Err(e) = self.store.write(|w| keep_unanswered(w, id, &list)) { failed = Some(e); break 'orders; }
                            run.unanswered = list;
                        }
                        run.orders[i].2 = Some(l.id.clone());
                        if setting { run.deliver(l); } else { run.deliver_alone(l); }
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
            // Not before what is done is off the list, or it would be done again.
            if let Some(e) = failed { return Err(e); }
            if at_work || !run.not_back.is_empty() { return Ok(()); }
            // The stop had nothing to stop.
            if run.next_answer().is_some() { continue; }

            let ready = run.ready;
            let after = ready == Readiness::ForTurn && run.on_way.is_empty() && run.taken.is_empty();
            // In a turn that takes nothing in, one can still break in. One at a time: until the first has begun, the agent's own line isn't known.
            let (takes, breaks_in) = (ready != Readiness::No, ready != Readiness::No || run.was_ready && run.on_way.is_empty());
            let waiting: Vec<_> = self.store.messages(MessageState::Waiting)?.into_iter().filter(|m| m.chat == chat).collect();
            if !waiting.is_empty() && self.store.chat(chat)?.is_some_and(|c| c.line.paused) { return Ok(()); }
            let Some(m) = waiting.iter().find(|m| m.when == When::Now && breaks_in).or_else(|| waiting.iter().find(|m| takes && (m.when != When::After || after))) else { return Ok(()) };
            let moved = |state| EventBody::MessageMoved { message: m.id, state };
            let (events, lines) = match lines_for(&self.store, &*run.plugin, m, m.when == When::Now && !after)? {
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
            for l in lines { run.deliver_alone(l); }
        }
    }
}

pub(crate) fn plugin_for(talk: Talk, spec: RunSpec) -> Box<dyn Plugin> { match talk { Talk::Claude => Box::new(Claude::new(spec)), Talk::Acp => Box::new(Acp::new(spec)) } }

/// Agents run things a project sets up, so the user is asked about each folder once. An extra folder too: by its docs (December 2026) Claude loads
/// skills, commands, helpers and plugins from one, which can run programs, and asks nobody when it is started with `-p`.
pub(crate) fn trusted(store: &Store, folder: &Path) -> Result<(), Problem> {
    if store.project_of(folder)?.is_some_and(|p| p.trusted) { Ok(()) } else { Err(Problem::NotTrusted { folder: folder.into() }) }
}

/// `folder`: the engine's own `CLAUDE_CONFIG_DIR`, which `new_run` adds. Another one is the user's, and another account.
fn started_as(a: &Launch, s: &AgentSetup, folder: Option<&str>) -> bool {
    let own = a.env.0.iter().filter(|(k, v)| s.env.0.contains_key(*k) || !k.eq_ignore_ascii_case(CLAUDE_FOLDER) || folder != Some(v.as_str()));
    a.program == s.program && a.args == s.args && own.eq(&s.env.0)
}

/// A run that isn't saved yet, and not started. `logs`: their folder.
pub(crate) fn new_run(store: &Store, logs: &Path, keeper: &Result<Program, String>, w: Want) -> Result<Run, Problem> {
    let setup = store.agent(&w.agent)?.ok_or_else(|| Problem::NotThere { what: "agent".into() })?.setup;
    for f in std::iter::once(&w.folder).chain(&w.folders) { trusted(store, f)?; }
    let mut agent = setup.launch(w.folder);
    // The agent gets the engine's own environment, but its plug-in sees only this one, and must know where Claude keeps its history.
    if setup.talk == Talk::Claude && !agent.env.0.keys().any(|k| k.eq_ignore_ascii_case(CLAUDE_FOLDER)) && let Some(d) = env::var(CLAUDE_FOLDER).ok().filter(|d| !d.is_empty()) { agent.env.0.insert(CLAUDE_FOLDER.into(), d); }
    let run = RunId::new();
    let spec = RunSpec {
        run, agent, resume: w.resume, new_session: SessionId(uuid::Uuid::new_v4().to_string()), folders: w.folders, model: w.model, effort: w.effort, permissions: w.permissions, note: None,
        home: dirs::home_dir().ok_or_else(|| Problem::Failed { text: "the system names no folder of the user".into() })?,
    };
    Ok(Run::new(w.chat, (setup.id, setup.talk), spec, logs.join(format!("{run}.log")), format!("loaf-keeper-{run}"), keeper.clone(), 0).nothing_sent())
}

/// The agent of a chat started again, to go on with it.
pub(crate) fn next_run(store: &Store, logs: &Path, keeper: &Result<Program, String>, c: SavedChat) -> Result<Run, Problem> {
    let l = c.line;
    let folder = store.projects()?.into_iter().find(|p| p.id == l.project).map(|p| p.folder).ok_or_else(|| Problem::NotThere { what: "project".into() })?;
    new_run(store, logs, keeper, Want { chat: l.id, agent: l.agent, folder, resume: c.session, model: l.model, effort: l.effort, permissions: l.permissions, folders: l.folders })
}

/// The messages that were sent to this run and nothing more is known of. Those of an earlier run are not simply sent again: nobody knows whether
/// its agent had them.
pub(crate) fn sent_in(store: &loaf_store::Store, chat: ChatId, run: RunId) -> loaf_store::Result<VecDeque<MessageId>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_of_another_account_is_not_of_the_agent_as_it_is_now() {
        let env = |all: &[(&str, &str)]| Env(all.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        let run = |all: &[(&str, &str)]| Launch { program: "claude".into(), args: vec![], env: env(all), cwd: "C:/work".into() };
        let now = |all: &[(&str, &str)]| AgentSetup { id: "x".into(), name: "X".into(), talk: Talk::Claude, program: "claude".into(), args: vec![], env: env(all) };
        let (a, b) = ([(CLAUDE_FOLDER, "C:/a")], [(CLAUDE_FOLDER, "C:/b")]);
        // The engine put it there.
        assert!(started_as(&run(&a), &now(&[]), Some("C:/a")) && started_as(&run(&a), &now(&a), None));
        // The user did.
        assert!(!started_as(&run(&a), &now(&[]), None) && !started_as(&run(&a), &now(&[]), Some("C:/b")) && !started_as(&run(&a), &now(&b), None));
        assert!(!started_as(&run(&[]), &now(&[("KEY", "made-up")]), None));
    }

    /// The engine was to quit with all chats, and stays. Only an agent whose keeper was told to end it can't be used any more.
    #[test]
    fn a_chat_goes_on_when_the_engine_stays_after_all() {
        let agent = Launch { program: "agent".into(), args: vec![], env: Default::default(), cwd: "C:/work".into() };
        let spec = RunSpec { run: RunId::new(), agent, resume: None, new_session: SessionId("s".into()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None, home: "C:/home".into() };
        for told in [false, true] {
            let mut r = Run::new(ChatId::new(), ("a".into(), Talk::Claude), spec.clone(), "x.log".into(), "p".into(), Err("none".into()), 0);
            let (to, mut keeper) = tokio::sync::mpsc::unbounded_channel();
            if told { r.hear(Says::Up(to.clone())); }
            r.quit();
            // Lost, as by one that can't be ended.
            r.cut();
            r.stay();
            assert!(!r.ending_for_somebody() && r.resting() == told);
            if !told { r.hear(Says::Up(to)); }
            assert_eq!(keeper.try_recv().is_ok(), told);
        }
    }

    /// The turn goes on, so the next pause has to stop it again.
    #[test]
    fn a_stop_that_claude_refuses_is_known() {
        let agent = Launch { program: "agent".into(), args: vec![], env: Default::default(), cwd: "C:/work".into() };
        let spec = RunSpec { run: RunId::new(), agent, resume: None, new_session: SessionId("s".into()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None, home: "C:/home".into() };
        let mut r = Run::new(ChatId::new(), ("a".into(), Talk::Claude), spec, "x.log".into(), "p".into(), Err("none".into()), 0);
        let stops = [CommandId::new(), CommandId::new()];
        let mut pos = 0;
        let mut record = |r: &mut Run, what| { pos += 1; r.record(Record { pos, at: 1, what }); };
        for stop in stops {
            let line = r.plugin.compose(&ToAgent::Stop { command: stop }).unwrap().remove(0);
            assert!(r.owes(stop));
            record(&mut r, Said::Out { id: line.id, line: line.line });
            assert!(!r.owes(stop), "it is in the log");
        }
        for (stop, subtype) in [(format!("stop:{}", stops[0]), "success"), (format!("set:{}", stops[0]), "error"), (format!("stop:{}", stops[1]), "error")] {
            let line = serde_json::json!({ "type": "control_response", "response": { "subtype": subtype, "request_id": stop, "error": "made up" } }).to_string();
            record(&mut r, Said::In { line, cut: false });
        }
        assert_eq!(r.refused, [(stops[0], false), (stops[1], true)], "no turn runs, so a yes stopped nothing");

        // In a turn a yes is one, also when it comes behind the end.
        let stop = CommandId::new();
        let line = r.plugin.compose(&ToAgent::Stop { command: stop }).unwrap().remove(0);
        let yes = || Said::In { line: serde_json::json!({ "type": "control_response", "response": { "subtype": "success", "request_id": format!("stop:{stop}") } }).to_string(), cut: false };
        let mut record = |r: &mut Run, what| { pos += 1; r.record(Record { pos, at: 1, what }); };
        r.refused.clear();
        (r.open, r.given) = (true, vec![]);
        assert_eq!((r.stop_is_over(stops[0]), r.stop_is_over(stop)), (true, false));
        record(&mut r, Said::In { line: serde_json::json!({ "type": "command_lifecycle", "command_uuid": MessageId::new(), "state": "started" }).to_string(), cut: false });
        record(&mut r, Said::Out { id: line.id, line: line.line });
        assert_eq!(r.given, [stop]);
        record(&mut r, yes());
        assert_eq!((&r.given[..], r.refused.len()), (&[stop][..], 0));
        record(&mut r, Said::In { line: serde_json::json!({ "type": "result", "subtype": "error_during_execution" }).to_string(), cut: false });
        record(&mut r, yes());
        assert_eq!((r.given.len(), r.refused.len()), (0, 0));

        // Given again by a screen, it is one.
        for _ in 0..2 { r.order(stop, ToAgent::Stop { command: stop }); }
        assert_eq!(r.orders.len(), 1);
    }

    /// Two edits asked at once, and both answered with "always all edits". Claude tells of its new way of working only once.
    #[test]
    fn a_way_of_working_the_chat_has_already_is_nothing_that_ends_with_the_agent() {
        let agent = Launch { program: "agent".into(), args: vec![], env: Default::default(), cwd: "C:/work".into() };
        let spec = RunSpec { run: RunId::new(), agent, resume: None, new_session: SessionId("s".into()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None, home: "C:/home".into() };
        let mut r = Run::new(ChatId::new(), ("a".into(), Talk::Claude), spec, "x.log".into(), "p".into(), Err("none".into()), 0);
        let always = |mode: &str| serde_json::json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "q", "response": { "behavior": "allow", "updatedPermissions": [{ "type": "setMode", "mode": mode, "destination": "session" }] } } });
        let tells = serde_json::json!({ "type": "system", "subtype": "status", "status": null, "permissionMode": "acceptEdits" });
        let mut pos = 0;
        for (line, out, only_here) in [(always("acceptEdits"), true, true), (tells, false, false), (always("acceptEdits"), true, false), (always("something new"), true, true)] {
            pos += 1;
            let line = line.to_string();
            r.record(Record { pos, at: 1, what: if out { Said::Out { id: format!("answer:{pos}").as_str().into(), line } } else { Said::In { line, cut: false } } });
            assert_eq!(r.allowed_here, (false, only_here), "after record {pos}");
        }
    }

    /// Grok asked again after its chat was opened anew, so it isn't ended just for being idle, and the user is told when it has to be.
    #[test]
    fn what_an_acp_agent_may_do_for_good_ends_with_it() {
        let agent = Launch { program: "agent".into(), args: vec![], env: Default::default(), cwd: "C:/work".into() };
        let spec = RunSpec { run: RunId::new(), agent, resume: None, new_session: SessionId("s".into()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None, home: "C:/home".into() };
        let choice = |id: &str, what| Choice { id: id.into(), what, label: id.into() };
        let options = vec![choice("once", ChoiceKind::AllowOnce), choice("always", ChoiceKind::AllowAlways)];
        let ask = Ask { id: "q".into(), tool: None, title: "t".into(), details: String::new(), what: AskWhat::Approval { options, deny_with_reason: false } };
        for (talk, id, lost) in [(Talk::Acp, "once", false), (Talk::Acp, "always", true), (Talk::Claude, "always", false)] {
            let mut r = Run::new(ChatId::new(), ("a".into(), talk), spec.clone(), "x.log".into(), "p".into(), Err("none".into()), 0);
            r.happened(1, &EventBody::Asked { ask: ask.clone() });
            r.happened(2, &EventBody::AskAnswered { ask: ask.id.clone(), answer: Answer::Choice { id: id.into(), reason: None } });
            assert_eq!(r.allowed_here.0, lost, "{talk:?} {id}");
        }
    }

    /// Both come in one batch when the engine reads the log of an agent that is dead. The next one is started for the resume, not this one.
    #[test]
    fn a_resume_is_not_done_by_an_agent_whose_end_came_right_behind() {
        let run = RunId::new();
        let agent = Launch { program: "agent".into(), args: vec![], env: Default::default(), cwd: "C:/work".into() };
        let spec = RunSpec { run, agent, resume: None, new_session: SessionId("s".into()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None, home: "C:/home".into() };
        let record = |pos, what| Says::Said(FromKeeper::Record { record: Record { pos, at: 1, what } });
        for dies in [false, true] {
            let mut r = Run::new(ChatId::new(), ("a".into(), Talk::Claude), spec.clone(), "x.log".into(), "p".into(), Err("none".into()), 0);
            let resume = CommandId::new();
            r.resuming.push(resume);
            let (to, _keeper) = tokio::sync::mpsc::unbounded_channel();
            r.hear(Says::Up(to));
            r.hear(Says::Said(FromKeeper::Hello { protocol: loaf_core::keeper::PROTOCOL, run, chat: r.chat, last: 1, running: !dies }));
            r.hear(record(1, Said::Started { pid: 1 }));
            assert!(r.is_open());
            if dies { r.hear(record(2, Said::Ended { code: Some(0), asked: false })); }
            let had = r.had();
            if dies { assert_eq!((had, r.resuming), (vec![], vec![resume])); } else { assert_eq!((had, r.resuming), (vec![(resume, Ok(Reply::Ok))], vec![])); }
        }
    }
}
