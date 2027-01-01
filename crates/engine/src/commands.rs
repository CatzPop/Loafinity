//! What a screen can ask. The answer to a command that changes something is saved together with the change, so the same id twice does it once.

use crate::{heart::{Heart, mark_costs, now}, pause::GO_ON, runs::{Run, Want, busy, next_run, no_answer, sent_in, trusted}, screens::Seen};
use loaf_core::{command::*, event::*, ids::*, keeper::MAX_LINE, plugin::{Abilities, ImageData, ToAgent}, status::ChatState};
use loaf_store::{After, AskState, NewChat, Writer};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, time::Duration};

/// A longer first line is cut to be a title.
const TITLE: usize = 200;

pub(crate) fn failed(text: &str) -> Problem { Problem::Failed { text: text.into() } }

fn title(text: &str) -> Option<EventBody> {
    let title: String = text.lines().map(str::trim).find(|l| !l.is_empty())?.chars().take(TITLE).collect();
    Some(EventBody::TitleChanged { title, by: TitleBy::FirstMessage })
}

/// A name the user typed.
pub(crate) fn name(typed: &str) -> Result<String, Problem> {
    let name = typed.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() { Err(failed("the name is empty")) } else { Ok(name.chars().take(TITLE).collect()) }
}
/// The settings of a screen are small: so long a name, and so much of them together.
const SHORT: usize = 100;
const MANY: usize = 256 << 10;
/// Where the settings of this kind of screen are kept.
fn of_screen(screen: &str) -> Result<String, Problem> { if screen.is_empty() || screen.len() > SHORT { Err(failed("the screen needs a short name")) } else { Ok(format!("screen:{screen}")) } }
pub(crate) const STOPPING: &str = "all chats are being stopped, because the engine was told to quit";
const UNREACHABLE: &str = "the agent of this chat can't be reached; the engine's log says why";

impl Heart {
    pub(crate) fn command(&mut self, screen: u64, id: CommandId, command: Command, folder_there: bool) {
        if !matches!(command, Command::List | Command::History { .. } | Command::Search { .. } | Command::Usage { .. } | Command::Agents | Command::PublicAgents | Command::ScreenSettings { .. } | Command::Watch { .. } | Command::Unwatch { .. }) {
            // Asked again after a lost connection, and still being done.
            if let Some(who) = self.asking.get_mut(&id) { who.push(screen); return; }
            match self.store.command_answer(id) {
                Ok(None) => {}
                Ok(Some(answer)) => return self.tell(screen, FromEngine::Answer { id, result: answer }),
                Err(e) => return self.tell(screen, FromEngine::Answer { id, result: Err(e.into()) }),
            }
        }
        let result = match command {
            // Those that start an agent. The others may go on: what they ask of an agent that is ending is done, or answered, with its end.
            Command::Start { .. } | Command::Send { .. } | Command::Settle { .. } | Command::Resume { .. } | Command::GoOn | Command::AddAgent { .. } | Command::AskAgent { .. } | Command::AskSignIn { .. } if self.quitting.is_some() => Err(failed(STOPPING)),
            Command::Start { .. } | Command::TrustFolder { .. } | Command::AddProject { .. } if !folder_there => Err(Problem::NotThere { what: "folder".into() }),
            Command::Start { agent, folder, text, attachments, model, effort, permissions, folders } => {
                let message = text.or_else(|| (!attachments.is_empty()).then(String::new)).map(|t| (t, attachments));
                self.start(id, Want { chat: ChatId::new(), agent, folder, resume: None, model, effort, permissions, folders }, message)
            }
            Command::Send { chat, text, attachments, when } => self.send(id, chat, text, attachments, when),
            Command::TakeBack { chat, message } => self.take_back(id, chat, message),
            Command::Settle { chat, message, send_again } => self.settle_message(id, chat, message, send_again),
            command @ (Command::Stop { .. } | Command::Close { .. } | Command::Delete { .. } | Command::Set { .. } | Command::Answer { .. } | Command::Resume { .. }) => {
                let done = match command {
                    Command::Stop { chat } => self.stop(id, chat),
                    Command::Close { chat } => self.close(id, chat),
                    Command::Set { chat, setting } => self.set(id, chat, setting),
                    Command::Delete { chat } => self.delete(id, chat),
                    Command::Answer { chat, ask, answer } => self.answer_ask(id, chat, ask, answer),
                    Command::Resume { chat } => self.resume(id, chat),
                    _ => return,
                };
                match done { Ok(true) => Ok(Reply::Ok), Ok(false) => { self.asking.insert(id, vec![screen]); return } Err(e) => Err(e) }
            }
            Command::Rename { chat, title } => self.rename(id, chat, &title),
            Command::File { chat, area } => self.done(id, |w| w.file_chat(chat, area)).map(|()| { self.line_changed(chat); Reply::Ok }),
            Command::AddArea { project, name: typed, parent } => self.add_area(id, project, &typed, parent),
            Command::RenameArea { area, name: typed } => name(&typed).and_then(|n| self.done(id, |w| w.rename_area(area, &n))).and_then(|()| self.tell_areas(|a| a.id == area)),
            Command::RemoveArea { area } => self.remove_area(id, area),
            Command::AddImage { image } => self.add_image(id, &image),
            Command::AddAgent { agent, change, keep } => match self.add_agent(id, agent, change, keep) { Ok(()) => { self.asking.insert(id, vec![screen]); return } Err(e) => Err(e) },
            Command::AskAgent { agent } => match self.ask_agent(id, &agent) { Ok(()) => { self.asking.insert(id, vec![screen]); return } Err(e) => Err(e) },
            Command::AskSignIn { agent } => match self.ask_sign_in(id, &agent) { Ok(()) => { self.asking.insert(id, vec![screen]); return } Err(e) => Err(e) },
            Command::PublicAgents => return self.public_agents(screen, id),
            Command::TrustFolder { folder } => self.trust(id, &folder),
            Command::AddProject { folder } => self.add_project(id, &folder),
            Command::RenameProject { project, name: typed } => name(&typed).and_then(|n| self.done(id, |w| w.rename_project(project, &n))).map(|()| { self.project_changed(project); Reply::Ok }),
            Command::OrderProjects { projects } => self.done(id, |w| w.order_projects(&projects)).map(|moved| { for project in moved { self.tell_all(&FromEngine::Project { project }); } Reply::Ok }),
            Command::RemoveProject { project } => self.remove_project(id, project),
            Command::Looked { chat, seq } => self.done(id, |w| w.looked(chat, seq)).map(|()| { self.line_changed(chat); Reply::Ok }),
            Command::PauseAll => self.pause_all(id),
            Command::GoOn => self.go_on(id),
            Command::KeepSetting { screen, name, value } => self.keep_setting(id, &screen, name, value),
            Command::RemoveAgent { agent } => self.remove_agent(id, &agent),
            Command::SetTested { agent, tested } => self.set_tested(id, &agent, tested),
            Command::Agents if self.looks_for_the_first_time() => return self.agents_later(screen, id),
            Command::Watch { chat, after_seq } => match self.chat(chat) {
                Ok(_) => {
                    if let Some(s) = self.screens.get_mut(&screen) { s.watching.insert(chat, Seen::Older(After::Seq(after_seq))); }
                    self.tell(screen, FromEngine::Answer { id, result: Ok(Reply::Ok) });
                    return self.page(screen);
                }
                Err(e) => Err(e),
            },
            Command::Unwatch { chat } => { if let Some(s) = self.screens.get_mut(&screen) { s.watching.remove(&chat); } Ok(Reply::Ok) }
            command => self.look(command),
        };
        self.tell(screen, FromEngine::Answer { id, result });
    }

    /// What only looks at the history.
    fn look(&self, command: Command) -> Result<Reply, Problem> {
        let s = &self.store;
        Ok(match command {
            Command::List => Reply::Chats { chats: s.chats()? },
            Command::History { chat, before_seq, limit } => {
                self.chat(chat)?;
                let (events, more) = s.history(chat, before_seq, limit)?;
                Reply::Events { events, more }
            }
            Command::Search { text, chat, limit } => Reply::Found { hits: s.search(&text, chat, limit)? },
            Command::Usage { chat } => { let (total, by_agent) = s.usage(chat)?; Reply::Usage { total, by_agent } }
            Command::Agents => Reply::Agents { agents: self.agents()? },
            Command::ScreenSettings { screen } => Reply::ScreenSettings { settings: s.setting(&of_screen(&screen)?)?.unwrap_or_default() },
            _ => return Err(failed("the engine can't do this yet")),
        })
    }

    fn chat(&self, chat: ChatId) -> Result<loaf_store::SavedChat, Problem> { self.store.chat(chat)?.ok_or_else(|| Problem::NotThere { what: "chat".into() }) }

    /// An answer that comes later than the command. What it did isn't undone when the answer can't be kept.
    pub(crate) fn finish(&mut self, id: CommandId, result: Result<Reply, Problem>) {
        if let Err(e) = self.store.write(|w| w.command_done(id, now(), &result)) { tracing::warn!("the answer to a command isn't kept: {e}"); }
        self.answer(id, result);
    }
    pub(crate) fn answer(&mut self, id: CommandId, result: Result<Reply, Problem>) {
        for screen in self.asking.remove(&id).unwrap_or_default() { self.tell(screen, FromEngine::Answer { id, result: result.clone() }); }
    }

    /// The agent is started with the first message: an empty chat costs nothing.
    fn start(&mut self, id: CommandId, w: Want, message: Option<(String, Vec<Attachment>)>) -> Result<Reply, Problem> {
        let Some(a) = self.store.agent(&w.agent)? else { return Err(Problem::NotThere { what: "agent".into() }) };
        // Paid with a key the last time: so is this chat, until its own agent tells.
        let key = a.abilities.by_key.filter(|k| *k);
        // Also for an empty chat: the user is asked when it is made, not at its first message.
        for f in std::iter::once(&w.folder).chain(&w.folders) { trusted(&self.store, f)?; }
        if let Some((_, a)) = &message { self.can_send(&w.agent, a, When::Soon)?; }
        let (chat, agent, folder, at) = (w.chat, w.agent.clone(), w.folder.clone(), now());
        let mut events: Vec<EventBody> = [w.model.clone().map(Setting::Model), w.effort.clone().map(Setting::Effort), (w.permissions != Permissions::default()).then_some(Setting::Permissions(w.permissions)), (!w.folders.is_empty()).then(|| Setting::Folders(w.folders.clone()))]
            .into_iter().flatten().map(|setting| EventBody::SettingChanged { setting }).collect();
        let (mut reply, mut run) = (Reply::Started { chat, message: None }, None);
        if let Some((text, attachments)) = message {
            let (r, message) = (self.new_run(w)?, MessageId::new());
            events.extend(title(&text));
            events.extend([EventBody::MessageAdded { message, text, attachments }, EventBody::RunStarted { run: r.spec.run, resumed: false }]);
            (reply, run) = (Reply::Started { chat, message: Some(message) }, Some(r));
        }
        let events = self.store.write(|w| {
            let project = w.project_for(&folder)?;
            w.add_chat(&NewChat { id: chat, project: project.id, agent, at })?;
            if let Some(r) = &run { w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?; }
            let events = w.add_events(chat, at, events)?;
            mark_costs(w, chat, key)?;
            w.command_done(id, at, &Ok(reply.clone()))?;
            Ok(events)
        })?;
        if events.is_empty() { self.line_changed(chat); } else { self.saved(chat, events); }
        if let Some(r) = run { self.connect(r, Duration::ZERO); }
        Ok(reply)
    }

    /// The agent that is to take a message: `None` is the one that runs, else it is a new one that isn't saved yet.
    fn run_for_message(&mut self, c: &loaf_store::SavedChat) -> Result<Option<Run>, Problem> {
        match self.run_of(c.line.id) {
            Some(r) if r.ending_for_somebody() => Err(failed("the agent of this chat is just being ended; send it again in a moment")),
            // The chat shows why.
            Some(r) if r.given_up => Err(failed("the agent couldn't begin and is just being ended; send it again in a moment")),
            Some(_) => Ok(None),
            // Never a second agent beside one that may still work.
            None if c.status.running => Err(failed(UNREACHABLE)),
            None => next_run(&self.store, &self.folder, &self.keeper, c.clone()).map(Some),
        }
    }

    fn message_in(&self, chat: ChatId, message: MessageId) -> Result<MessageState, Problem> {
        self.chat(chat)?;
        self.store.message(message)?.filter(|m| m.chat == chat).map(|m| m.state).ok_or_else(|| Problem::NotThere { what: "message".into() })
    }

    /// Only one the engine still holds.
    fn take_back(&mut self, id: CommandId, chat: ChatId, message: MessageId) -> Result<Reply, Problem> {
        match self.message_in(chat, message)? {
            MessageState::Waiting => self.add(id, chat, vec![EventBody::MessageMoved { message, state: MessageState::TakenBack }]).map(|()| Reply::Ok),
            MessageState::TakenBack => self.add(id, chat, vec![]).map(|()| Reply::Ok),
            MessageState::Unclear => Err(failed("nobody can tell whether this message arrived; settle it instead")),
            _ => Err(failed("the message has gone to the agent already")),
        }
    }

    /// Unclear messages show a closed chat as "your turn", so it is asked how the chat would be without them.
    fn is_closed(&self, c: &loaf_store::SavedChat) -> Result<bool, Problem> {
        let mut without = c.status.clone();
        for m in self.store.messages(MessageState::Unclear)?.into_iter().filter(|m| m.chat == c.line.id) { without.apply(&EventBody::MessageMoved { message: m.id, state: MessageState::TakenBack }); }
        Ok(without.state() == ChatState::Closed)
    }

    /// The user has looked whether the message arrived. Sent again it takes its old place in the line.
    fn settle_message(&mut self, id: CommandId, chat: ChatId, message: MessageId, send_again: bool) -> Result<Reply, Problem> {
        if self.message_in(chat, message)? != MessageState::Unclear { return Err(Problem::AlreadyAnswered); }
        if !send_again { return self.add(id, chat, vec![EventBody::MessageMoved { message, state: MessageState::TakenBack }]).map(|()| Reply::Ok); }
        let (c, at) = (self.chat(chat)?, now());
        let run = self.run_for_message(&c)?;
        let mut events = vec![EventBody::MessageMoved { message, state: MessageState::Waiting }];
        if self.is_closed(&c)? { events.push(EventBody::Reopened); }
        if let Some(r) = &run { events.push(EventBody::RunStarted { run: r.spec.run, resumed: r.spec.resume.is_some() }); }
        let events = self.store.write(|w| {
            if let Some(r) = &run { w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?; }
            w.unpause(chat)?;
            let events = w.add_events(chat, at, events)?;
            w.command_done(id, at, &Ok(Reply::Ok))?;
            Ok(events)
        })?;
        self.saved(chat, events);
        match run { Some(r) => self.connect(r, Duration::ZERO), None => if let Some(r) = self.run_of(chat) { r.stir = true; } }
        Ok(Reply::Ok)
    }

    /// Also to a chat whose agent has ended: it is started again.
    pub(crate) fn send(&mut self, id: CommandId, chat: ChatId, text: String, attachments: Vec<Attachment>, when: When) -> Result<Reply, Problem> { self.send_after(id, chat, text, attachments, when, None) }
    /// `stop`: of a pause, and it is to go out all the same. Else a message takes it away with the pause.
    pub(crate) fn send_after(&mut self, id: CommandId, chat: ChatId, text: String, attachments: Vec<Attachment>, when: When, stop: Option<CommandId>) -> Result<Reply, Problem> {
        let (c, at, message) = (self.chat(chat)?, now(), MessageId::new());
        self.can_send(&c.line.agent, &attachments, when)?;
        let run = self.run_for_message(&c)?;
        let mut events: Vec<EventBody> = title(&text).filter(|_| c.line.title.is_empty()).into_iter().collect();
        events.push(EventBody::MessageAdded { message, text, attachments });
        if let Some(r) = &run { events.push(EventBody::RunStarted { run: r.spec.run, resumed: r.spec.resume.is_some() }); }
        let reply = Reply::Accepted { message };
        let events = self.store.write(|w| {
            if let Some(r) = &run { w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?; }
            if let Some(stop) = stop { w.stop(chat, stop)?; }
            let events = w.add_events(chat, at, events)?;
            if when != When::Soon { w.set_when(message, when)?; }
            w.command_done(id, at, &Ok(reply.clone()))?;
            Ok(events)
        })?;
        self.saved(chat, events);
        match run { Some(r) => self.connect(r, Duration::ZERO), None => if let Some(r) = self.run_of(chat) { r.stir = true; } }
        Ok(reply)
    }

    /// The agent is started again without a new message. What still waits goes to it. `false`: it isn't known yet whether the last one is still
    /// there; the answer comes when it is, or when the next one is started. It takes a pause away.
    pub(crate) fn resume(&mut self, id: CommandId, chat: ChatId) -> Result<bool, Problem> {
        let (c, at) = (self.chat(chat)?, now());
        match self.run_of(chat) {
            Some(r) if r.ending_for_somebody() || r.given_up => return Err(failed("the agent of this chat is just being ended; try again in a moment")),
            // First the pause, so that no answer says more than is saved.
            Some(r) if !r.is_open() || r.resting() => {
                self.store.write(|w| w.unpause(chat))?;
                if let Some(r) = self.run_of(chat) { r.resuming.push(id); r.stir = true; }
                self.line_changed(chat);
                return Ok(false);
            }
            Some(_) => {
                self.done(id, |w| w.unpause(chat))?;
                if let Some(r) = self.run_of(chat) { r.stir = true; }
                self.line_changed(chat);
                return Ok(true);
            }
            None if c.status.running => return Err(failed(UNREACHABLE)),
            None => {}
        }
        let mut events = if self.is_closed(&c)? { vec![EventBody::Reopened] } else { vec![] };
        let r = next_run(&self.store, &self.folder, &self.keeper, c)?;
        events.push(EventBody::RunStarted { run: r.spec.run, resumed: r.spec.resume.is_some() });
        let events = self.store.write(|w| {
            w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?;
            w.unpause(chat)?;
            let events = w.add_events(chat, at, events)?;
            w.command_done(id, at, &Ok(Reply::Ok))?;
            Ok(events)
        })?;
        self.saved(chat, events);
        self.connect(r, Duration::ZERO);
        Ok(true)
    }

    /// `false`: the answer comes when the agent has the user's, for which its log must have been read. Only the first one counts.
    fn answer_ask(&mut self, id: CommandId, chat: ChatId, ask: AskId, answer: Answer) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        let state = self.store.ask(chat, &ask)?.map(|a| a.state);
        if state != Some(AskState::Open) { return Err(no_answer(state)); }
        if let Some(r) = self.run_of(chat) { r.order(id, ToAgent::Answer { ask, answer }); return Ok(false); }
        Err(if c.status.running { failed(UNREACHABLE) } else { Problem::AskGone })
    }

    /// `false`: the answer comes when the agent has it.
    fn stop(&mut self, id: CommandId, chat: ChatId) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        // What an earlier agent was sent may go out again, as soon as this one has told that it isn't in its history.
        let left = match self.run_of(chat).map(|r| r.spec.run) {
            Some(run) => { let here = sent_in(&self.store, chat, run)?; self.store.messages(MessageState::Sent)?.iter().any(|m| m.chat == chat && !here.contains(&m.id)) }
            None => false,
        };
        if left || !busy(&c.status) && !matches!(c.line.need, Some(Need::Waiting(_))) {
            if left || self.store.messages(MessageState::Waiting)?.iter().any(|m| m.chat == chat) { return Err(failed("nothing is running yet: the message hasn't gone to the agent")); }
        } else if matches!(c.status.state(), ChatState::Waiting | ChatState::Stopped) && matches!(c.line.need, Some(Need::Waiting(_))) {
            // Seen with Claude and Grok: a stop between two turns doesn't end it.
            return Err(failed("only its work in the background still runs, and a stop doesn't end that: close the chat to end it"));
        } else if self.run_of(chat).is_some_and(|r| !r.stop_is_over(id)) {
            // First saved: a pause, and an engine that is started before the turn has ended, know then that it is the user's. Not a stop that only takes away
            // a question from the background: there is no turn it is meant for.
            if c.status.works() {
                // And it is the last word: what the engine still has to say after a pause isn't said.
                let gone = self.store.messages(MessageState::Waiting)?.into_iter().filter(|m| m.chat == chat && m.text == GO_ON).map(|m| EventBody::MessageMoved { message: m.id, state: MessageState::TakenBack }).collect();
                let events = self.store.write(|w| { w.stop(chat, id)?; w.add_events(chat, now(), gone) })?;
                self.saved(chat, events);
            }
            if let Some(r) = self.run_of(chat) { r.order(id, ToAgent::Stop { command: id }); }
            return Ok(false);
        }
        // Or it is one from before a restart, asked again.
        else if c.status.running && self.run_of(chat).is_none() { return Err(failed(UNREACHABLE)); }
        self.store.write(|w| w.command_done(id, now(), &Ok(Reply::Ok)))?;
        Ok(true)
    }

    /// `false`: the answer comes when the agent has ended.
    fn close(&mut self, id: CommandId, chat: ChatId) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        if let Some(r) = self.run_of(chat) { r.close(id); return Ok(false); }
        if c.status.running { return Err(failed(UNREACHABLE)); }
        let events = if c.line.state == ChatState::Closed { vec![] } else { vec![EventBody::Closed] };
        let events = self.store.write(|w| { let e = w.add_events(chat, now(), events)?; w.command_done(id, now(), &Ok(Reply::Ok))?; Ok(e) })?;
        self.saved(chat, events);
        Ok(true)
    }

    /// `false`: the answer comes when the agent has it. What it makes of it, it says itself: then the chat changes.
    pub(crate) fn set(&mut self, id: CommandId, chat: ChatId, setting: Setting) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        let l = &c.line;
        // Only new ones, so that one can always be taken out.
        if let Setting::Folders(all) = &setting { for f in all.iter().filter(|f| !l.folders.contains(f)) { trusted(&self.store, f)?; } }
        let same = match &setting { Setting::Model(m) => l.model.as_ref() == Some(m), Setting::Effort(e) => l.effort.as_ref() == Some(e), Setting::Permissions(p) => l.permissions == *p, Setting::Folders(f) => l.folders == *f };
        let Some(r) = self.run_of(chat) else {
            if c.status.running { return Err(failed(UNREACHABLE)); }
            let events = if same { vec![] } else { vec![EventBody::SettingChanged { setting }] };
            return self.add(id, chat, events).map(|()| true);
        };
        // One that is being ended leaves it to the next. And before its log is read it isn't known what would be lost with it.
        if r.ending() || r.given_up || !r.is_open() || !r.needs_new_start(id, &setting) { r.order(id, ToAgent::Set { command: id, setting }); return Ok(false); }
        if same { return self.add(id, chat, vec![]).map(|()| true); }
        let idle = r.idle() && !busy(&c.status);
        if !idle || self.waits(chat)? { return Err(failed("the agent is working, and can take this only between two turns")); }
        // It would begin again without knowing what was said.
        if !self.store.agent(&l.agent)?.is_some_and(|a| a.abilities.resume) { return Err(Problem::CannotDo); }
        // The user wants the setting, so it isn't refused. But what ends with the agent is said, and that is saved first.
        self.tell_lost(chat)?;
        if let Some(r) = self.run_of(chat) { r.restart(id, setting); }
        Ok(false)
    }

    /// `false`: the answer comes when the agent has ended. Without the chat nobody would know of its keeper any more.
    fn delete(&mut self, id: CommandId, chat: ChatId) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        if let Some(r) = self.run_of(chat) { r.delete(id); return Ok(false); }
        if c.status.running { return Err(failed(UNREACHABLE)); }
        self.remove(chat, &[id]).map(|_| true)
    }
    /// The logs hold the whole chat too. They go first: a chat without them can be deleted again, but nobody would find logs without a chat.
    pub(crate) fn remove(&mut self, chat: ChatId, commands: &[CommandId]) -> Result<Reply, Problem> {
        for r in self.store.runs(chat)? {
            for f in [r.log.with_extension("spec"), r.log.with_extension("failed"), r.log] {
                if let Err(e) = std::fs::remove_file(&f) && e.kind() != std::io::ErrorKind::NotFound { return Err(Problem::Failed { text: format!("{} can't be removed: {e}", f.display()) }); }
            }
        }
        self.store.write(|w| { w.delete_chat(chat)?; for c in commands { w.command_done(*c, now(), &Ok(Reply::Ok))?; } Ok(()) })?;
        self.forget(chat);
        Ok(Reply::Ok)
    }

    fn rename(&mut self, id: CommandId, chat: ChatId, title: &str) -> Result<Reply, Problem> {
        self.chat(chat)?;
        self.add(id, chat, vec![EventBody::TitleChanged { title: name(title)?, by: TitleBy::User }]).map(|()| Reply::Ok)
    }

    /// Saves events of a command that is done with that.
    fn add(&mut self, id: CommandId, chat: ChatId, events: Vec<EventBody>) -> Result<(), Problem> {
        let events = self.done(id, |w| { let e = w.add_events(chat, now(), events)?; mark_costs(w, chat, None)?; Ok(e) })?;
        self.saved(chat, events);
        Ok(())
    }
    /// A command that is answered with "ok" when `f` is saved.
    pub(crate) fn done<T>(&mut self, id: CommandId, f: impl FnOnce(&Writer) -> loaf_store::Result<T>) -> Result<T, Problem> {
        Ok(self.store.write(|w| { let t = f(w)?; w.command_done(id, now(), &Ok(Reply::Ok))?; Ok(t) })?)
    }
    pub(crate) fn waits(&self, chat: ChatId) -> Result<bool, Problem> { Ok(self.store.messages(MessageState::Waiting)?.iter().any(|m| m.chat == chat)) }

    // Projects

    /// It becomes a project with that, if it isn't one.
    fn trust(&mut self, id: CommandId, folder: &Path) -> Result<Reply, Problem> {
        let project = self.done(id, |w| { let p = w.project_for(folder)?; w.trust(p.id, true)?; Ok(p) })?;
        self.project_changed(project.id);
        Ok(Reply::Ok)
    }
    fn add_project(&mut self, id: CommandId, folder: &Path) -> Result<Reply, Problem> {
        let project = self.store.write(|w| { let p = w.project_for(folder)?.id; w.command_done(id, now(), &Ok(Reply::ProjectAdded { project: p }))?; Ok(p) })?;
        self.project_changed(project);
        Ok(Reply::ProjectAdded { project })
    }
    fn remove_project(&mut self, id: CommandId, project: ProjectId) -> Result<Reply, Problem> {
        // Else a question could be hidden with it.
        // And one whose message waits for its agent to start is about to work.
        let waiting = self.store.messages(MessageState::Waiting)?;
        if let Some(c) = self.store.chats()?.into_iter().find(|c| c.project == project && (c.state.is_open() || c.paused || c.running && waiting.iter().any(|m| m.chat == c.id))) { return Err(failed(&format!("\"{}\" in it still works, waits or needs you; close that chat first", c.title))); }
        self.done(id, |w| w.set_removed(project, true))?;
        self.project_changed(project);
        Ok(Reply::Ok)
    }

    // Settings of a screen

    fn keep_setting(&mut self, id: CommandId, screen: &str, name: String, value: Option<Value>) -> Result<Reply, Problem> {
        let key = of_screen(screen)?;
        if name.is_empty() || name.len() > SHORT { return Err(failed("the setting needs a short name")); }
        self.done(id, |w| {
            // One that can't be read is an error, and not written over.
            let mut all: BTreeMap<String, Value> = w.setting(&key)?.unwrap_or_default();
            match value { Some(v) if !v.is_null() => all.insert(name, v), _ => all.remove(&name) };
            if serde_json::to_string(&all).is_ok_and(|s| s.len() > MANY) { return Err(loaf_store::Error::Refused("too much for the settings of a screen".into())); }
            w.set_setting(&key, &all)
        }).map(|()| Reply::Ok)
    }

    // Areas

    fn add_area(&mut self, id: CommandId, project: ProjectId, typed: &str, parent: Option<AreaId>) -> Result<Reply, Problem> {
        let name = name(typed)?;
        let area = self.store.write(|w| { let a = w.add_area(project, &name, parent)?; w.command_done(id, now(), &Ok(Reply::AreaAdded { area: a.id }))?; Ok(a) })?;
        let reply = Reply::AreaAdded { area: area.id };
        self.tell_all(&FromEngine::Area { area });
        Ok(reply)
    }
    fn remove_area(&mut self, id: CommandId, area: AreaId) -> Result<Reply, Problem> {
        let inside: Vec<AreaId> = self.store.areas()?.into_iter().filter(|a| a.parent == Some(area)).map(|a| a.id).collect();
        let chats: Vec<ChatId> = self.store.chats()?.into_iter().filter(|c| c.area == Some(area)).map(|c| c.id).collect();
        self.done(id, |w| w.remove_area(area))?;
        // First what moved out of it, so that no screen has something in an area that is gone.
        self.tell_areas(|a| inside.contains(&a.id))?;
        for c in chats { self.line_changed(c); }
        self.tell_all(&FromEngine::AreaRemoved { area });
        Ok(Reply::Ok)
    }
    fn tell_areas(&mut self, which: impl Fn(&Area) -> bool) -> Result<Reply, Problem> {
        for area in self.store.areas()?.into_iter().filter(which) { self.tell_all(&FromEngine::Area { area }); }
        Ok(Reply::Ok)
    }

    // Pictures

    fn add_image(&mut self, id: CommandId, image: &ImageData) -> Result<Reply, Problem> {
        // An agent that was given nonsense may refuse every message after it, because it stays in its chat.
        // How each kind begins, as base64.
        let begins = match image.mime.as_str() { "image/png" => "iVBORw0KGgo", "image/jpeg" => "/9j/", "image/gif" => "R0lG", "image/webp" => "UklGR", _ => return Err(failed("only pictures of the kinds PNG, JPEG, GIF and WebP can be sent")) };
        let data = image.base64.strip_suffix("==").or(image.base64.strip_suffix('=')).unwrap_or(&image.base64);
        if !data.starts_with(begins) || !image.base64.len().is_multiple_of(4) || !data.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/') { return Err(failed("this is no such picture as it says")); }
        fits(image.base64.len())?;
        Ok(self.store.write(|w| { let reply = Reply::Image { name: w.add_image(image, now())? }; w.command_done(id, now(), &Ok(reply.clone()))?; Ok(reply) })?)
    }

    /// Refused before anything is saved.
    fn can_send(&self, agent: &AgentId, attachments: &[Attachment], when: When) -> Result<(), Problem> {
        // One that never ran has told nothing yet: then it goes out as the agent can.
        if when == When::Now && self.store.agent(agent)?.is_some_and(|a| a.abilities != Abilities::default() && !a.abilities.send_now) { return Err(Problem::CannotDo); }
        let names: Vec<_> = attachments.iter().filter_map(|a| match a { Attachment::Image { name, .. } => Some(name), Attachment::Path { .. } => None }).collect();
        if names.is_empty() { return Ok(()); }
        // One that never ran has told nothing yet: then its plug-in decides when the message goes out.
        if self.store.agent(agent)?.is_some_and(|a| a.abilities != Abilities::default() && !a.abilities.images) { return Err(Problem::CannotDo); }
        let mut size = 0;
        for name in names { size += self.store.image(name)?.ok_or_else(|| Problem::NotThere { what: "picture".into() })?.base64.len(); }
        fits(size)
    }
}

/// All pictures of a message travel in one line to its agent.
fn fits(size: usize) -> Result<(), Problem> { if size > MAX_LINE - (1 << 20) { Err(failed("too big: the pictures of a message can be 35 MB together")) } else { Ok(()) } }
