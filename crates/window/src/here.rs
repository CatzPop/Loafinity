//! What every screen gets each frame, and words that more than one of them needs.

use loaf_core::{Millis, command::{ChatLine, Command}, ids::*, status::ChatState};
use loaf_look::Mark;
use loaf_view::{Known, View};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

/// Whom the window tells what the user wants.
pub enum Engine {
    Real(View),
    /// Nobody: what was told is kept, for pictures and tests.
    Played(RefCell<Vec<Command>>),
}

/// What is on the right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Page { #[default] Chats, NewChat, Search, Settings }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tab { #[default] Chat, Code, Console }

impl Tab {
    pub const ALL: [Self; 3] = [Self::Chat, Self::Code, Self::Console];
    pub fn word(self) -> &'static str { match self { Self::Chat => "Chat", Self::Code => "Code", Self::Console => "Console" } }
}

/// Somewhere else in the window. It is done after the frame that asks for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    /// Open this chat in the pane that was used last, or go to the one it is in.
    Chat(ChatId),
    /// The same, at this event: older ones are fetched, and `chat.rs` finds the place in [`Here::place`] until it calls [`Here::arrived`].
    Place(ChatId, u64),
    /// Another tab of the pane this chat is in.
    Tab(ChatId, Tab),
    Page(Page),
    /// What is still to be kept goes to the engine first, as after it that takes nothing more.
    Quit { stop_chats: bool },
}

pub struct Here<'a> {
    pub known: &'a Known,
    pub engine: &'a Engine,
    /// Never the clock itself, so a picture is the same each time.
    pub now: Millis,
    /// No agent has a chat or a project yet: the first start.
    pub first: bool,
    pub page: Page,
    /// The page came up in this frame, so what is typed belongs in its first box.
    pub just_opened: bool,
    /// The chat of the pane that was used last; `None` while another page is shown.
    pub open: Option<ChatId>,
    /// See [`Go::Place`].
    pub place: Option<(ChatId, u64)>,
    pub(crate) arrived: bool,
    pub(crate) go: Vec<Go>,
}

impl<'a> Here<'a> {
    pub fn go(&mut self, to: Go) { self.go.push(to); }
    pub fn arrived(&mut self) { self.arrived = true; }
    /// See [`View::tell`].
    pub fn tell(&self, command: Command) -> CommandId { self.engine.tell(command) }
    /// See [`View::ask`].
    pub fn ask(&self, command: Command) -> CommandId { match self.engine { Engine::Real(v) => v.ask(command), Engine::Played(_) => self.engine.tell(command) } }
    pub fn forget(&self, id: CommandId) { if let Engine::Real(v) = self.engine { v.forget(id); } }
    pub fn older(&self, chat: ChatId) { if let Engine::Real(v) = self.engine { v.older(chat); } }
    pub fn again(&self) { if let Engine::Real(v) = self.engine { v.again(); } }
    /// The name of a chat's agent, or what it is called here when it was removed.
    pub fn agent<'b>(&self, chat: &'b ChatLine) -> &'b str where 'a: 'b { self.known.agents.iter().find(|a| a.id == chat.agent).map_or(&chat.agent.0, |a| &a.name) }
    pub fn project(&self, chat: &ChatLine) -> &'a str { self.known.projects.get(&chat.project).map_or("", |p| &p.name) }
}

impl Engine {
    pub fn tell(&self, command: Command) -> CommandId {
        match self { Self::Real(v) => v.tell(command), Self::Played(told) => { told.borrow_mut().push(command); CommandId::new() } }
    }
}

pub fn mark(chat: &ChatLine) -> Mark {
    match chat.state {
        ChatState::YourTurn => Mark::YourTurn,
        ChatState::Working => Mark::Working,
        ChatState::Waiting => Mark::Waiting,
        ChatState::Stopped => Mark::Stopped,
        ChatState::Done if chat.unseen => Mark::Done,
        ChatState::Done | ChatState::New | ChatState::Closed => Mark::Seen,
    }
}

/// The word of its state.
pub fn word(chat: &ChatLine) -> &'static str {
    match chat.state {
        _ if chat.paused && chat.state != ChatState::YourTurn => "Paused",
        ChatState::New => "New",
        ChatState::Closed => "Closed",
        _ => mark(chat).word(),
    }
}
