//! All that is known at one moment. A new one is made at each change and shares what stayed the same, so taking and keeping one costs nothing.

use crate::{GitLine, OpenChat};
use loaf_core::{Millis, command::*, event::{Event, Limit, Live}, ids::*, status::ChatState};
use serde_json::Value;
use std::{cmp::Reverse, collections::BTreeMap, path::PathBuf, sync::Arc, time::Instant};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Link {
    /// Looking for the engine, or starting it. What was known before stays.
    #[default]
    Coming,
    On { engine: String },
    /// There is none, it can't run, or it can't be talked with. It is still tried.
    Trouble { why: String },
    /// This screen told it to quit. Nothing starts it but [`crate::View::again`].
    Ended,
}

#[derive(Clone, Debug, Default)]
pub struct Known {
    pub link: Link,
    /// `false`: no engine told anything yet, so an empty list says nothing.
    pub told: bool,
    pub list: Arc<List>,
    /// Also those of projects that were removed from the list.
    pub chats: Arc<BTreeMap<ChatId, Arc<ChatLine>>>,
    pub projects: Arc<BTreeMap<ProjectId, Arc<Project>>>,
    /// With what they can do and their limits.
    pub agents: Arc<Vec<AgentLine>>,
    /// See [`Picture::removed`]. Also others that were removed since this screen is connected.
    pub removed: Arc<Vec<AgentLine>>,
    /// Those of [`crate::View::show`] that are there. One that was deleted is gone from here and from `chats`.
    pub open: BTreeMap<ChatId, Arc<OpenChat>>,
    /// What this screen asked, oldest first: on its way, refused, or with an answer nobody took yet.
    pub asked: Arc<BTreeMap<CommandId, Arc<Asked>>>,
    /// What this kind of screen keeps. `None`: not known yet, so don't take it for empty.
    pub settings: Option<Arc<BTreeMap<String, Value>>>,
    pub git: Arc<BTreeMap<ProjectId, GitLine>>,
}

/// The chats in the order they are shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct List {
    /// Every chat that wants something of the user; the last one that changed first.
    pub your_turn: Vec<Arc<ChatLine>>,
    /// Projects with a chat that isn't closed, in the user's order.
    pub projects: Vec<Group>,
    /// The others, the last used first.
    pub folded: Vec<Group>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub project: Arc<Project>,
    /// Neither closed nor "your turn". First those that work or wait, the newest chat first, so they don't change places while they work; then the
    /// others, the last one that changed first.
    pub chats: Vec<Arc<ChatLine>>,
    /// The last one that changed first.
    pub closed: Vec<Arc<ChatLine>>,
}

/// Something this screen asked of the engine.
#[derive(Clone, Debug)]
pub struct Asked {
    pub command: Command,
    pub since: Instant,
    pub how: How,
    /// The answer is wanted, so it stays until [`crate::View::forget`].
    pub(crate) keep: bool,
    /// Its message is among the events of the chat already.
    pub(crate) landed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// Given to the engine, or held until there is one. After a loss it is asked again, and done once.
    OnItsWay,
    /// Saved by the engine; the event that shows this message isn't here yet.
    Saved(MessageId),
    Done(Reply),
    Refused(Problem),
    /// The engine is there and says nothing, or it ended. It may have been done, or still be.
    NoAnswer,
}

impl Known {
    /// Without an engine, for pictures and tests: the list follows from `picture`, and each open chat from its events and what is being written in it.
    pub fn made_up(picture: Picture, open: impl IntoIterator<Item = (ChatId, Vec<Event>, Vec<Live>)>) -> Self {
        let chats = picture.chats.into_iter().map(|c| (c.id, Arc::new(c))).collect();
        let projects = picture.projects.into_iter().map(|p| (p.id, Arc::new(p))).collect();
        let open = open.into_iter().map(|(chat, events, writing)| {
            let mut o = OpenChat::default();
            o.begin(events, false);
            for w in writing { o.write(w); }
            (chat, Arc::new(o))
        }).collect();
        Self { link: Link::On { engine: "made up".into() }, told: true, list: Arc::new(List::of(&chats, &projects)), chats: Arc::new(chats), projects: Arc::new(projects), agents: Arc::new(picture.agents), removed: Arc::new(picture.removed), open, settings: Some(Arc::default()), ..Self::default() }
    }

    /// The same with something the engine didn't do.
    pub fn refused(mut self, id: CommandId, command: Command, why: Problem) -> Self {
        Arc::make_mut(&mut self.asked).insert(id, Arc::new(Asked { command, since: Instant::now(), how: How::Refused(why), keep: false, landed: false }));
        self
    }

    /// For pictures and tests: something this screen asked, and how far it is.
    pub fn ask_made_up(&mut self, command: Command, how: How) -> CommandId {
        let id = CommandId::new();
        Arc::make_mut(&mut self.asked).insert(id, Arc::new(Asked { command, since: Instant::now(), how, keep: false, landed: false }));
        id
    }

    /// Messages for this chat that aren't among its events: on their way, or refused.
    pub fn sending(&self, chat: ChatId) -> impl Iterator<Item = (CommandId, &Asked)> {
        self.asked.iter().filter(move |(_, a)| !a.landed && !matches!(a.how, How::Done(_)) && matches!(&a.command, Command::Send { chat: c, .. } if *c == chat)).map(|(id, a)| (*id, &**a))
    }
    /// The answer to this question that is on its way, or was refused.
    pub fn answering(&self, chat: ChatId, ask: &AskId) -> Option<(CommandId, &Asked)> {
        self.asked.iter().rev().find(|(_, a)| !matches!(a.how, How::Done(_)) && matches!(&a.command, Command::Answer { chat: c, ask: q, .. } if *c == chat && q == ask)).map(|(id, a)| (*id, &**a))
    }
    /// The limits of all agents that still count at this time, the fullest first.
    pub fn limits(&self, now: Millis) -> Vec<(&AgentLine, &Limit)> {
        let mut all: Vec<_> = self.agents.iter().flat_map(|a| a.limits.iter().map(move |l| (a, l))).filter(|(_, l)| l.resets_at.is_none_or(|at| at > now)).collect();
        all.sort_by(|a, b| b.1.used_percent.total_cmp(&a.1.used_percent));
        all
    }
}

impl List {
    pub(crate) fn of(chats: &BTreeMap<ChatId, Arc<ChatLine>>, projects: &BTreeMap<ProjectId, Arc<Project>>) -> Self {
        let mut groups: BTreeMap<ProjectId, Group> = projects.iter().map(|(id, p)| (*id, Group { project: p.clone(), chats: vec![], closed: vec![] })).collect();
        // With each project: whether it has a chat that isn't closed, and when it was last used.
        let (mut your_turn, mut used) = (vec![], BTreeMap::<ProjectId, (bool, Millis)>::new());
        for c in chats.values() {
            // A chat of a project nobody told of is shown all the same.
            let g = groups.entry(c.project).or_insert_with(|| Group { project: Arc::new(Project { id: c.project, name: String::new(), folder: PathBuf::new(), trusted: false, place: u32::MAX, removed: false }), chats: vec![], closed: vec![] });
            let u = used.entry(c.project).or_default();
            *u = (u.0 || c.state != ChatState::Closed, u.1.max(c.changed));
            match c.state { ChatState::YourTurn => &mut your_turn, ChatState::Closed => &mut g.closed, _ => &mut g.chats }.push(c.clone());
        }
        let newest = |c: &Arc<ChatLine>| (Reverse(c.changed), Reverse(c.id));
        your_turn.sort_by_key(newest);
        let mut all: Vec<Group> = groups.into_values().filter(|g| !g.project.removed).collect();
        for g in &mut all {
            g.closed.sort_by_key(newest);
            g.chats.sort_by_key(|c| if matches!(c.state, ChatState::Working | ChatState::Waiting) { (0, Reverse(c.made), Reverse(c.id)) } else { (1, Reverse(c.changed), Reverse(c.id)) });
        }
        all.sort_by_key(|g| (g.project.place, g.project.id));
        let (projects, mut folded): (Vec<_>, Vec<_>) = all.into_iter().partition(|g| used.get(&g.project.id).is_some_and(|u| u.0));
        folded.sort_by_key(|g| Reverse(used.get(&g.project.id).map_or(0, |u| u.1)));
        Self { your_turn, projects, folded }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loaf_core::event::{Permissions, Tokens};

    #[test]
    fn the_list_is_in_the_order_it_is_shown() {
        use ChatState as S;
        let project = |place, removed| Arc::new(Project { id: ProjectId::new(), name: format!("p{place}"), folder: PathBuf::new(), trusted: true, place, removed });
        let (second, first, empty, old, gone) = (project(2, false), project(1, false), project(0, false), project(3, false), project(4, true));
        let chat = |p: &Arc<Project>, title: &str, state, made, changed| Arc::new(ChatLine { id: ChatId::new(), project: p.id, area: None, agent: "fake".into(), title: title.into(), state, need: None, asks: vec![], running: true, model: None, effort: None, permissions: Permissions::AskFirst, folders: vec![], tokens: Tokens::default(), costs_extra: false, unseen: false, paused: false, made, changed });
        let chats = [
            chat(&first, "done", S::Done, 1, 50), chat(&first, "works", S::Working, 2, 90), chat(&first, "waits", S::Waiting, 3, 10), chat(&first, "stopped", S::Stopped, 4, 60), chat(&first, "asks", S::YourTurn, 5, 5), chat(&first, "closed", S::Closed, 6, 99),
            chat(&second, "asks too", S::YourTurn, 7, 6), chat(&old, "put away", S::Closed, 8, 8), chat(&gone, "in a removed one", S::Done, 9, 9),
        ];
        let l = List::of(&chats.into_iter().map(|c| (c.id, c)).collect(), &[&second, &first, &empty, &old, &gone].map(|p| (p.id, p.clone())).into());
        let titles = |c: &[Arc<ChatLine>]| c.iter().map(|c| c.title.clone()).collect::<Vec<_>>().join(", ");
        let groups = |g: &[Group]| g.iter().map(|g| format!("{}: {} ({})", g.project.name, titles(&g.chats), titles(&g.closed))).collect::<Vec<_>>();
        assert_eq!(titles(&l.your_turn), "asks too, asks");
        assert_eq!(groups(&l.projects), ["p1: waits, works, stopped, done (closed)", "p2:  ()"]);
        assert_eq!(groups(&l.folded), ["p3:  (put away)", "p0:  ()"]);
    }
}
