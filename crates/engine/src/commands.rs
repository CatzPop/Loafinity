//! What a screen can ask. The answer to a command that changes something is saved together with the change, so the same id twice does it once.

use crate::{heart::{Heart, now}, runs::{Run, Want, busy}, screens::Seen};
use loaf_core::{command::*, event::*, ids::*, status::ChatState};
use loaf_store::{After, NewChat};
use std::{path::PathBuf, time::Duration};

/// A longer first line is cut to be a title.
const TITLE: usize = 200;

fn failed(text: &str) -> Problem { Problem::Failed { text: text.into() } }

fn title(text: &str) -> Option<EventBody> {
    let title: String = text.lines().map(str::trim).find(|l| !l.is_empty())?.chars().take(TITLE).collect();
    Some(EventBody::TitleChanged { title, by: TitleBy::FirstMessage })
}

/// Refused before anything is saved.
fn can_send(attachments: &[Attachment], when: When) -> Result<(), Problem> {
    if attachments.iter().any(|a| matches!(a, Attachment::Image { .. })) || when == When::Now { return Err(failed("the engine can't do this yet")); }
    Ok(())
}

impl Heart {
    pub(crate) fn command(&mut self, screen: u64, id: CommandId, command: Command, folder_there: bool) {
        if matches!(command, Command::Start { .. } | Command::Send { .. } | Command::Stop { .. } | Command::Close { .. }) {
            // Asked again after a lost connection, and still being done.
            if let Some(who) = self.asking.get_mut(&id) { who.push(screen); return; }
            match self.store.command_answer(id) {
                Ok(None) => {}
                Ok(Some(answer)) => return self.tell(screen, FromEngine::Answer { id, result: answer }),
                Err(e) => return self.tell(screen, FromEngine::Answer { id, result: Err(e.into()) }),
            }
        }
        let result = match command {
            Command::Start { .. } if !folder_there => Err(Problem::NotThere { what: "folder".into() }),
            Command::Start { agent, folder, text, attachments, model, effort, permissions, folders } => {
                let message = text.or_else(|| (!attachments.is_empty()).then(String::new)).map(|t| (t, attachments));
                self.start(id, Want { chat: ChatId::new(), agent, folder, resume: None, model, effort, permissions, folders }, message)
            }
            Command::Send { chat, text, attachments, when } => self.send(id, chat, text, attachments, when),
            Command::Stop { chat } => match self.stop(id, chat) { Ok(true) => Ok(Reply::Ok), Ok(false) => { self.asking.insert(id, vec![screen]); return } Err(e) => Err(e) },
            Command::Close { chat } => match self.close(id, chat) { Ok(true) => Ok(Reply::Ok), Ok(false) => { self.asking.insert(id, vec![screen]); return } Err(e) => Err(e) },
            Command::Agents if self.looks_for_the_first_time() => { self.want_agents.push((screen, id)); return }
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
        if let Some((_, a)) = &message { can_send(a, When::Soon)?; }
        if self.store.agent(&w.agent)?.is_none() { return Err(Problem::NotThere { what: "agent".into() }); }
        let (chat, agent, folder, at) = (w.chat, w.agent.clone(), w.folder.clone(), now());
        let new_folder = self.store.project_of(&folder)?.is_none();
        let mut events: Vec<EventBody> = [w.model.clone().map(Setting::Model), w.effort.clone().map(Setting::Effort), (w.permissions != Permissions::default()).then_some(Setting::Permissions(w.permissions)), (!w.folders.is_empty()).then(|| Setting::Folders(w.folders.clone()))]
            .into_iter().flatten().map(|setting| EventBody::SettingChanged { setting }).collect();
        let (mut reply, mut run) = (Reply::Started { chat, message: None }, None);
        if let Some((text, attachments)) = message {
            let (r, message) = (self.new_run(w)?, MessageId::new());
            events.extend(title(&text));
            events.extend([EventBody::MessageAdded { message, text, attachments }, EventBody::RunStarted { run: r.spec.run, resumed: false }]);
            (reply, run) = (Reply::Started { chat, message: Some(message) }, Some(r));
        }
        let (project, events) = self.store.write(|w| {
            let project = w.project_for(&folder)?;
            w.add_chat(&NewChat { id: chat, project: project.id, agent, at })?;
            if let Some(r) = &run { w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?; }
            let events = w.add_events(chat, at, events)?;
            w.command_done(id, at, &Ok(reply.clone()))?;
            Ok((project, events))
        })?;
        if new_folder { self.tell_all(&FromEngine::Project { project }); }
        if events.is_empty() { self.line_changed(chat); } else { self.saved(chat, events); }
        if let Some(r) = run { self.connect(r, Duration::ZERO); }
        Ok(reply)
    }

    /// Also to a chat whose agent has ended: it is started again.
    fn send(&mut self, id: CommandId, chat: ChatId, text: String, attachments: Vec<Attachment>, when: When) -> Result<Reply, Problem> {
        can_send(&attachments, when)?;
        let (c, at, message) = (self.chat(chat)?, now(), MessageId::new());
        let mut run = None;
        match self.run_of(chat) {
            Some(r) if !r.closing.is_empty() => return Err(failed("this chat is just being closed")),
            Some(_) => {}
            // Never a second agent beside one that may still work.
            None if c.status.running => return Err(failed("the agent of this chat can't be reached; the engine's log says why")),
            None => run = Some(self.next_run(&c)?),
        }
        let mut events: Vec<EventBody> = title(&text).filter(|_| c.line.title.is_empty()).into_iter().collect();
        events.push(EventBody::MessageAdded { message, text, attachments });
        if let Some(r) = &run { events.push(EventBody::RunStarted { run: r.spec.run, resumed: r.spec.resume.is_some() }); }
        let reply = Reply::Accepted { message };
        let events = self.store.write(|w| {
            if let Some(r) = &run { w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, at)?; }
            let events = w.add_events(chat, at, events)?;
            if when != When::Soon { w.set_when(message, when)?; }
            w.command_done(id, at, &Ok(reply.clone()))?;
            Ok(events)
        })?;
        self.saved(chat, events);
        match run { Some(r) => self.connect(r, Duration::ZERO), None => if let Some(r) = self.run_of(chat) { r.message_came(); } }
        Ok(reply)
    }

    /// Goes on with the chat as it is set now.
    fn next_run(&self, c: &loaf_store::SavedChat) -> Result<Run, Problem> {
        let (folder, l) = (self.folder_of(c.line.project)?, c.line.clone());
        self.new_run(Want { chat: l.id, agent: l.agent, folder, resume: c.session.clone(), model: l.model, effort: l.effort, permissions: l.permissions, folders: l.folders })
    }
    /// For messages that wait.
    pub(crate) fn start_again(&mut self, chat: ChatId) -> Result<(), Problem> {
        let r = self.next_run(&self.chat(chat)?)?;
        let events = self.store.write(|w| {
            w.add_run(chat, &r.spec, &r.start.spec.log, &r.start.spec.pipe, now())?;
            w.add_events(chat, now(), vec![EventBody::RunStarted { run: r.spec.run, resumed: r.spec.resume.is_some() }])
        })?;
        self.saved(chat, events);
        self.connect(r, Duration::ZERO);
        Ok(())
    }

    fn folder_of(&self, project: ProjectId) -> Result<PathBuf, Problem> { self.store.projects()?.into_iter().find(|p| p.id == project).map(|p| p.folder).ok_or_else(|| Problem::NotThere { what: "project".into() }) }

    /// `false`: the answer comes when the agent has it.
    fn stop(&mut self, id: CommandId, chat: ChatId) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        if !busy(&c.status) {
            if self.store.messages(MessageState::Waiting)?.iter().any(|m| m.chat == chat) { return Err(failed("nothing is running yet: the message hasn't gone to the agent")); }
        } else if let Some(r) = self.run_of(chat) { r.stop(id); return Ok(false); }
        else if c.status.running { return Err(failed("the agent of this chat can't be reached; the engine's log says why")); }
        self.store.write(|w| w.command_done(id, now(), &Ok(Reply::Ok)))?;
        Ok(true)
    }

    /// `false`: the answer comes when the agent has ended.
    fn close(&mut self, id: CommandId, chat: ChatId) -> Result<bool, Problem> {
        let c = self.chat(chat)?;
        if let Some(r) = self.run_of(chat) { r.close(id); return Ok(false); }
        if c.status.running { return Err(failed("the agent of this chat can't be reached; the engine's log says why")); }
        let events = if c.line.state == ChatState::Closed { vec![] } else { vec![EventBody::Closed] };
        let events = self.store.write(|w| { let e = w.add_events(chat, now(), events)?; w.command_done(id, now(), &Ok(Reply::Ok))?; Ok(e) })?;
        self.saved(chat, events);
        Ok(true)
    }
}
