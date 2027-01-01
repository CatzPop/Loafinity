//! The page for a new chat, and the first start (`Here::first`): which agents are on this PC, sign in, and a first folder.
//!
//! An agent that never told what it can do is started once and asked (`Command::AskAgent`), when it is to be shown here: that costs no tokens.
//! Signing in happens in the agent's own program, in a terminal: this app sees nothing of it.
//!
//! Grok tells whether the user is signed in when it is asked what it can do; Claude doesn't, so the engine asks its program for that
//! (`Command::AskSignIn`, no tokens).
//!
//! On purpose not as in the mockup: "Default model" and "Default effort" stand first, because an agent doesn't tell which it takes by itself.

use crate::{SCREEN, compose, here::*};
use egui::{Context, Id, ScrollArea, Ui, UiBuilder, vec2};
use loaf_core::{command::*, event::{Attachment, Permissions}, ids::*, plugin::{Abilities, ImageData, Model}};
use loaf_look::*;
use loaf_view::How;
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, BTreeSet}, path::PathBuf, pin::Pin, sync::{Arc, Mutex, PoisonError}};
use std::time::Duration;
#[cfg(any(unix, test))]
use std::{process, time::Instant};

/// The setting that holds [`Wants`].
const LAST: &str = "new_chat";
/// How wide the first start is, with what is left free on both sides.
const FIRST: f32 = 620.0;
/// Who isn't signed in is asked about again so many seconds after the last answer, as long as the page is looked at or a sign-in goes on.
const AGAIN: f64 = 2.0;
/// The same after no answer, as on a busy PC or from an old program, and how often in a row. While a sign-in goes on it is asked for good, but after so many
/// not as often.
const LATER: f64 = 30.0;
const TRIES: u8 = 3;
/// An agent that refuses, though its program says that the user is signed in: only the agent itself can tell that a new sign-in helped. It is started for
/// that, so not as often. And so long after a sign-in was begun, because some terminals don't tell when they are closed.
const REFUSED: f64 = 10.0;
const SIGNS_IN: f64 = 600.0;

/// What was chosen for the last chat; the next one begins with it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Wants { agent: Option<AgentId>, permissions: Permissions, with: BTreeMap<AgentId, With> }
/// `None`: the agent's own choice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct With { model: Option<String>, effort: Option<String> }

/// What the user chose before the settings were there; the rest comes from them.
#[derive(Default)]
struct Chose { agent: bool, permissions: bool, with: BTreeSet<AgentId> }

#[derive(Default)]
enum Step {
    #[default] Writing,
    /// Whether the user trusts the folder.
    Trust,
    /// The user wants it to start as it stood there then, and its pictures are still being read.
    Reading(Plan),
    /// `trust`: asked just before it, when the user said yes. `sent`: the files that went with it.
    Starting { start: CommandId, trust: Option<CommandId>, sent: Vec<PathBuf> },
}

/// What starts, as the page showed it when the user said so: what is chosen or comes in later is for the next chat. `trust`: a yes to this folder, just now.
#[derive(Clone)]
struct Plan { agent: AgentId, project: ProjectId, folder: PathBuf, model: Option<String>, effort: Option<String>, permissions: Permissions, trust: bool, files: Vec<PathBuf> }

/// `picture`: the engine has it, for an agent that takes pictures. Until then, and for any other agent, only where it is counts.
struct File { path: PathBuf, picture: Option<Picture> }
enum Picture { /** Nobody knows yet whether it is one. */ Reading, Adding(CommandId, /** What kind it is. */ String), There(Attachment) }

/// What an agent said when it was asked what it can do.
enum Look { Asking(CommandId), Fine, Failed(String) }

/// What comes from outside the window, on a thread of its own.
enum News { Folder(Option<PathBuf>), Files(Vec<PathBuf>), /** `None`: it is no picture. */ Picture(PathBuf, Option<ImageData>), SignIn(AgentId, Result<(), String>) }

/// Asking whether the user is signed in; the answer stands in [`AgentLine::signed_in`]. `says`: what that was. `at`: when it was asked or answered last.
/// `goes_on`: the sign-in is open. `look`: it became a yes, so an agent that refused or still does is to be asked again what it can do.
/// `began`: the last sign-in. `quiet`: the agent is asked what it can do, and why it refused stands there until it has answered; `quiet_at`: when it was last.
#[derive(Default)]
struct Signed { says: Option<bool>, asking: Option<CommandId>, at: Option<f64>, goes_on: bool, look: bool, /** So many gave no answer. */ silent: u8, began: Option<f64>, quiet: Option<CommandId>, quiet_at: f64 }

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    text: String,
    files: Vec<File>,
    project: Option<ProjectId>,
    wants: Wants,
    /// The settings are in `wants`.
    filled: bool,
    chose: Chose,
    step: Step,
    adding: Option<CommandId>,
    problem: Option<String>,
    looks: BTreeMap<AgentId, Look>,
    signed: BTreeMap<AgentId, Signed>,
    news: Arc<Mutex<Vec<News>>>,
    /// The system's window to pick something is open.
    picking: bool,
    place: Place,
}

/// Where the page stands: in the middle when it comes up. After that "Start" stays where it is, whatever comes or goes above it: an agent's answer would
/// take it away from under a click.
#[derive(Default)]
struct Place { /** Above the page. */ space: f32, /** From the top of the page to what stays. */ down: f32, /** Where that is; `None`: the page just came up. */ at: Option<f32>, /** How high the place for the page was, and which of the two pages it is. */ room: f32, first: bool }

/// What became of something this screen asked.
pub(crate) fn how(here: &Here, id: CommandId) -> Option<How> {
    #[cfg(test)]
    if let Some(how) = tests::ANSWERS.with_borrow(|a| a.get(&id).cloned()) { return Some(how); }
    here.known.asked.get(&id).map(|a| a.how.clone())
}
/// The answer, once there is one. It is taken away with that.
fn taken(here: &Here, id: CommandId) -> Option<Result<Reply, Problem>> {
    let r = match how(here, id)? {
        How::OnItsWay | How::Saved(_) => return None,
        How::Done(r) => Ok(r),
        How::Refused(p) => Err(p),
        How::NoAnswer => Err(Problem::Failed { text: "the engine gave no answer; it may have been done all the same".into() }),
    };
    here.forget(id);
    Some(r)
}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        self.hear(ui.ctx(), here);
        let room = ui.available_height();
        if here.just_opened || here.first != self.place.first || (room - self.place.room).abs() > 0.5 { (self.place.at, self.place.room, self.place.first) = (None, room, here.first); }
        let space = self.place.space.max(EDGES);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_space(space);
            let mut place = ui.available_rect_before_wrap();
            if here.first { place = place.shrink2(vec2((place.width() - FIRST).max(0.0) / 2.0, 0.0)); }
            let high = ui.scope_builder(UiBuilder::new().max_rect(place), |ui| column(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                self.place.down = 0.0;
                if here.first { self.first(ui, here) } else { self.page(ui, here) }
                ui.min_rect().height()
            })).inner;
            // All of it can be seen, where there is room for it.
            let to = self.place.at.map_or((room - high) / 2.0, |at| at - self.place.down).min(room - high - EDGES).max(EDGES);
            if (to - space).abs() > 0.5 { self.place.space = to; ui.ctx().request_discard("the page moves"); ui.ctx().request_repaint(); }
            else if self.place.at.is_none() { self.place.at = Some(space + self.place.down); }
            ui.add_space(EDGES);
        });
    }

    /// Takes what came since the last frame. This goes on where the page isn't drawn, in the tray or behind another page: a chat that waits for its pictures
    /// starts all the same.
    pub(crate) fn hear(&mut self, ctx: &Context, here: &mut Here) {
        if !self.filled && let Some(s) = &here.known.settings {
            self.filled = true;
            // What isn't understood is as good as nothing: it's only what is chosen at first.
            let kept = s.get(LAST).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
            let mine = std::mem::replace(&mut self.wants, kept);
            if self.chose.agent { self.wants.agent = mine.agent; }
            if self.chose.permissions { self.wants.permissions = mine.permissions; }
            self.wants.with.extend(mine.with.into_iter().filter(|(a, _)| self.chose.with.contains(a)));
        }
        let news = std::mem::take(&mut *self.news.lock().unwrap_or_else(PoisonError::into_inner));
        for n in news { match n {
            News::Folder(folder) => { self.picking = false; if let Some(folder) = folder {
                // A question about the folder before it is over.
                if matches!(self.step, Step::Trust) { self.step = Step::Writing; }
                self.problem = None;
                self.adding = Some(here.ask(Command::AddProject { folder }));
            } }
            News::Files(files) => { self.picking = false; self.attach(ctx, files); }
            News::Picture(path, image) => {
                let Some(f) = self.files.iter_mut().find(|f| f.path == path && matches!(f.picture, Some(Picture::Reading))) else { continue };
                f.picture = image.map(|image| { let kind = image.mime.clone(); Picture::Adding(here.ask(Command::AddImage { image }), kind) });
            }
            News::SignIn(agent, Ok(())) => { self.signed_over(&agent); self.look(here, agent); }
            News::SignIn(agent, Err(why)) => {
                // There is no sign-in, and what stands there now may say how to do it by hand: no answer may take that away.
                if let Some(s) = self.signed.get_mut(&agent) { (s.goes_on, s.silent, s.began) = (false, 0, None); if let Some(id) = s.quiet.take() { here.forget(id); } }
                self.looks.insert(agent, Look::Failed(format!("No terminal could be opened: {why}.")));
            }
        } }
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if here.page == Page::NewChat && !here.first && !dropped.is_empty() { self.attach(ctx, dropped); }
        for f in &mut self.files { if let Some(Picture::Adding(id, mime)) = &f.picture && let Some(r) = taken(here, *id) {
            // One that the engine can't keep still goes along as a file.
            f.picture = if let Ok(Reply::Image { name }) = r { Some(Picture::There(Attachment::Image { name, mime: mime.clone() })) } else { None };
        } }

        for l in self.looks.values_mut() { if let Look::Asking(id) = l && let Some(r) = taken(here, *id) { *l = match r { Ok(_) => Look::Fine, Err(p) => Look::Failed(p.to_string()) }; } }
        let time = ctx.input(|i| i.time);
        for a in here.known.agents.iter() {
            let Some(s) = self.signed.get_mut(&a.id) else { continue };
            if let Some(r) = s.asking.and_then(|id| taken(here, id)) {
                s.asking = None;
                s.silent = if r.is_ok() && a.signed_in.is_some() { 0 } else { s.silent.saturating_add(1) };
                // `None`: the sign-in was closed meanwhile, so this answer may be too old.
                if s.at.is_some() { s.at = Some(time); }
            }
            s.look |= a.signed_in == Some(true) && s.says != a.signed_in;
            s.says = a.signed_in;
            if let Some(r) = s.quiet.and_then(|id| taken(here, id)) {
                (s.quiet, s.quiet_at) = (None, time);
                // Else the user has clicked on "Look again" meanwhile.
                if let Some(l @ Look::Failed(_)) = self.looks.get_mut(&a.id) { *l = match r { Ok(_) => Look::Fine, Err(p) => Look::Failed(p.to_string()) }; }
            }
        }
        let again: Vec<_> = self.signed.iter_mut().filter(|(a, s)| s.look && !matches!(self.looks.get(*a), Some(Look::Asking(_)))).map(|(a, s)| { s.look = false; a.clone() }).collect();
        for a in again { if matches!(self.looks.get(&a), Some(Look::Failed(_))) { self.look(here, a); } }
        if let Some(r) = self.adding.and_then(|id| taken(here, id)) {
            self.adding = None;
            match r {
                // The question was about another folder. A chat that is starting goes on.
                Ok(Reply::ProjectAdded { project }) => { self.project = Some(project); if matches!(self.step, Step::Trust) { self.step = Step::Writing; } }
                Ok(_) => {}
                Err(p) => self.problem = Some(format!("The folder can't be used: {p}")),
            }
        }
        if let Step::Reading(plan) = &self.step { let plan = plan.clone(); self.go_on(here, plan); }
        if let Step::Starting { start, trust, .. } = self.step && let Some(r) = taken(here, start) {
            // The engine does one after the other, so this one is answered too.
            let trusted = trust.and_then(|id| taken(here, id));
            let Step::Starting { sent, .. } = std::mem::take(&mut self.step) else { return };
            match (r, trusted) {
                (Ok(r), _) => {
                    // The user went elsewhere meanwhile, or comes back for another chat: then nothing jumps.
                    if let Reply::Started { chat, .. } = r && here.page == Page::NewChat && !here.just_opened { here.go(Go::Chat(chat)); }
                    // A file that came after the start wasn't in it, so it stays.
                    self.files.retain(|f| !sent.contains(&f.path));
                    (self.text, self.problem) = (String::new(), None);
                }
                (Err(Problem::NotTrusted { .. }), None | Some(Ok(_))) => self.step = Step::Trust,
                (Err(Problem::NotTrusted { .. }), Some(Err(p))) | (Err(p), _) => self.problem = Some(format!("The chat didn't start: {p}")),
            }
        }
    }
    fn attach(&mut self, ctx: &Context, files: Vec<PathBuf>) {
        let mut new = vec![];
        for path in files {
            if self.files.iter().any(|f| f.path == path) { continue; }
            if path.to_str().is_none() { self.problem = Some(format!("{}: its name has letters that can't be passed on.", path.display())); continue; }
            new.push(path.clone());
            self.files.push(File { path, picture: Some(Picture::Reading) });
        }
        // One that can't be read as a picture goes along as a file.
        if !new.is_empty() && !self.beside(ctx, move |tell| for p in new { let image = compose::picture(&p).ok().flatten(); tell(News::Picture(p, image)); }) {
            for f in &mut self.files { if matches!(f.picture, Some(Picture::Reading)) { f.picture = None; } }
        }
    }

    fn look(&mut self, here: &Here, agent: AgentId) {
        if let Some(Look::Asking(_)) = self.looks.get(&agent) { return; }
        if let Some(s) = self.signed.get_mut(&agent) { s.silent = 0; }
        let id = here.ask(Command::AskAgent { agent: agent.clone() });
        self.looks.insert(agent, Look::Asking(id));
    }
    /// Asks an agent that is there and never told anything, once.
    fn look_at_new(&mut self, here: &Here, a: &AgentLine) { if a.found == Some(true) && a.abilities == Abilities::default() && !self.looks.contains_key(&a.id) { self.look(here, a.id.clone()); } }

    /// Has the engine ask its program for the sign-in, when it is time.
    fn ask_signed(&mut self, ctx: &Context, here: &Here, a: &AgentLine) {
        if !a.tells_sign_in() || a.found != Some(true) { return; }
        let (time, looks) = ctx.input(|i| (i.time, i.focused));
        let later = |left: f64| ctx.request_repaint_after(Duration::from_secs_f64(left));
        let s = self.signed.entry(a.id.clone()).or_default();
        if a.signed_in == Some(true) && s.quiet.is_none() && matches!(self.looks.get(&a.id), Some(Look::Failed(_))) && (s.goes_on || s.began.is_some_and(|b| time - b < SIGNS_IN)) {
            let left = s.quiet_at + if looks { REFUSED } else { LATER } - time;
            if left > 0.0 { later(left); } else { s.quiet = Some(here.ask(Command::AskAgent { agent: a.id.clone() })); }
        }
        if s.asking.is_some() { return; }
        if let Some(at) = s.at {
            if a.signed_in == Some(true) || !s.goes_on && (s.silent >= TRIES || !looks) { return; }
            let left = at + if s.silent == 0 || s.goes_on && s.silent < TRIES { AGAIN } else { LATER } - time;
            if left > 0.0 { return later(left); }
        }
        (s.at, s.asking) = (Some(time), Some(here.ask(Command::AskSignIn { agent: a.id.clone() })));
    }

    /// The sign-in is closed. It is asked about anew, but not while an older question is still out: its answer would come last.
    fn signed_over(&mut self, agent: &AgentId) { if let Some(s) = self.signed.get_mut(agent) { (s.goes_on, s.at, s.silent) = (false, None, 0); } }

    fn first(&mut self, ui: &mut Ui, here: &mut Here) {
        let known = here.known;
        let there = known.agents.iter().any(|a| a.found == Some(true));
        ui.label(title("Pick a folder to work in"));
        ui.add_space(6.0);
        ui.label(text(if there { "These agents were found on this PC. You sign in to them with your own account." } else if known.agents.iter().any(|a| a.found.is_none()) { "Looking for agents on this PC." } else { "No agent was found on this PC. Install one, for example Claude Code or Grok Build, and look again." }));
        ui.add_space(20.0);
        for a in known.agents.iter() {
            self.look_at_new(here, a);
            self.ask_signed(ui.ctx(), here, a);
            let (words, sign, again) = match (self.looks.get(&a.id), a.found) {
                (Some(Look::Asking(_)), _) => ("Looking what it can do".into(), false, false),
                (Some(Look::Failed(why)), _) => (why.clone(), true, true),
                (_, Some(false)) => ("Not found on this PC".into(), false, true),
                (_, None) => ("Looking for it".into(), false, false),
                _ if a.signed_in == Some(true) => ("Signed in".into(), false, false),
                _ if a.signed_in == Some(false) => ("Not signed in yet".into(), true, false),
                _ if a.talk == Talk::Claude => ("Found. Its first chat tells whether you are signed in.".into(), true, false),
                _ => ("Ready".into(), false, false),
            };
            let mut buttons = vec![];
            if sign && sign_in(a).is_some() { buttons.push("Sign in"); }
            if again { buttons.push("Look again"); }
            self.row_clicked(ui, here, a, &words, &buttons);
        }
        if row(ui, "add agent", None, "Another agent", &["Add agent"]).is_some() { here.go(Go::Page(Page::Settings)); }
        ui.add_space(18.0);
        if let Some(why) = &self.problem { notice(ui, why, &[]); ui.add_space(12.0); }
        if button(ui, Kind::Main, if self.adding.is_some() { "Adding" } else { "Choose folder" }).clicked() && self.adding.is_none() { self.pick(ui.ctx(), here, false); }
    }
    fn row_clicked(&mut self, ui: &mut Ui, here: &Here, a: &AgentLine, words: &str, buttons: &[&str]) {
        match row(ui, &a.id, Some(&a.name), words, buttons).map(|n| buttons[n]) { Some("Sign in") => self.sign_in(ui.ctx(), here, a), Some(_) => self.look(here, a.id.clone()), None => {} }
    }

    fn page(&mut self, ui: &mut Ui, here: &mut Here) {
        let known = here.known;
        let projects: Vec<_> = known.list.projects.iter().chain(&known.list.folded).map(|g| g.project.clone()).collect();
        if !self.project.is_some_and(|p| projects.iter().any(|x| x.id == p)) && self.adding.is_none() {
            // The one of the newest chat.
            self.project = known.chats.values().filter(|c| projects.iter().any(|p| p.id == c.project)).max_by_key(|c| c.made).map(|c| c.project).or_else(|| projects.first().map(|p| p.id));
        }
        // One that isn't there can't be started; one that nobody looked for yet may be.
        let agents: Vec<_> = known.agents.iter().filter(|a| a.found != Some(false)).collect();
        let at = self.wants.agent.as_ref().and_then(|w| agents.iter().position(|a| a.id == *w)).unwrap_or(0);
        let agent = agents.get(at).copied();
        if let Some(a) = agent {
            self.look_at_new(here, a);
            // Here it only counts after a sign-in from this page.
            if self.signed.get(&a.id).is_some_and(|s| s.began.is_some()) { self.ask_signed(ui.ctx(), here, a); }
        }

        ui.label(title("New chat"));
        ui.add_space(16.0);
        let reading = matches!(self.step, Step::Reading(_));
        let busy = reading || matches!(self.step, Step::Starting { .. });
        let r = ui.add_enabled_ui(!busy, |ui| Input { id: Id::new("first message"), hint: "What should it do?", lines: 5, enter_ends: true }.show(ui, &mut self.text)).inner;
        if here.just_opened { r.text.request_focus(); }
        let mut gone = None;
        for (n, f) in self.files.iter().enumerate() {
            ui.add_space(8.0);
            ui.push_id(("file", n), |ui| across(ui, |ui| {
                ui.label(text(f.path.file_name().map_or_else(|| f.path.display().to_string(), |f| f.to_string_lossy().into_owned()))).on_hover_text(text(f.path.display().to_string()));
                if link(ui, "Remove", false).clicked() { gone = Some(n); }
            }));
        }
        // Also one that is waited for: a drive that is gone can take minutes.
        if let Some(n) = gone.filter(|_| !busy || reading) && let Some(Picture::Adding(id, _)) = self.files.remove(n).picture { here.forget(id); }
        ui.add_space(14.0);

        ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(20.0, 6.0);
            let mut names: Vec<_> = projects.iter().map(|p| p.name.as_str()).collect();
            names.push("Another folder");
            let was = projects.iter().position(|p| Some(p.id) == self.project);
            let mut n = was.unwrap_or(projects.len());
            let r = choice(ui, "project", &names, &mut n).on_hover_text(text(was.map_or("Choose a folder to work in".into(), |n| projects[n].folder.display().to_string())));
            // Without any project it is the only one in the list, so a click is enough.
            if projects.is_empty() && r.clicked() || r.changed() && n == projects.len() { self.pick(ui.ctx(), here, false); }
            else if r.changed() { (self.project, self.step) = (Some(projects[n].id), Step::Writing); }
            let Some(a) = agent else { return };
            let mut n = at;
            if choice(ui, "agent", &agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), &mut n).changed() { (self.wants.agent, self.chose.agent) = (Some(agents[n].id.clone()), true); }
            self.options(ui, a);
        }).inner);
        ui.add_space(14.0);

        let no_plan = agent.is_some_and(|a| no_plan(&a.abilities, self.wants.permissions));
        if let Some(a) = agent {
            match self.looks.get(&a.id) {
                Some(Look::Asking(_)) => {}
                _ if no_plan => {
                    if notice(ui, &format!("{} doesn't say that it can only plan, so it isn't started that way.", a.name), &[(Kind::Normal, "Ask first")]).is_some() { (self.wants.permissions, self.chose.permissions) = (Permissions::AskFirst, true); }
                    ui.add_space(12.0);
                }
                _ => {}
            }
            if let Some(Look::Failed(why)) = self.looks.get(&a.id) {
                let mut buttons = vec![(Kind::Normal, "Look again")];
                if sign_in(a).is_some() { buttons.insert(0, (Kind::Normal, "Sign in")); }
                let clicked = notice(ui, &format!("{}: {why}", a.name), &buttons).map(|n| buttons[n].1);
                ui.add_space(12.0);
                match clicked { Some("Sign in") => self.sign_in(ui.ctx(), here, a), Some(_) => self.look(here, a.id.clone()), None => {} }
            }
            let model = self.wants.with.get(&a.id).and_then(|w| w.model.as_deref());
            if may_not_ask(&a.abilities, self.wants.permissions) { ui.label(side(format!("{} doesn't say that it asks first: it may change something without a question.", a.name))); ui.add_space(12.0); }
            if a.abilities.by_key == Some(true) { ui.label(side(format!("{} is paid per use, with a key.", a.name))); ui.add_space(12.0); }
            else if model.is_some_and(|m| a.abilities.costs_extra(m) == Some(true)) { ui.label(side("This model is paid on top of your plan.")); ui.add_space(12.0); }
        } else if notice(ui, "No agent was found on this PC. Install one, for example Claude Code or Grok Build, or add another one in the settings.", &[(Kind::Normal, "Settings")]).is_some() { here.go(Go::Page(Page::Settings)); }
        if agent.is_none() { ui.add_space(12.0); }
        if let Some(why) = &self.problem { notice(ui, why, &[]); ui.add_space(12.0); }

        let down = |ui: &Ui| ui.cursor().top() - ui.min_rect().top();
        if let (Step::Trust, Some(p)) = (&self.step, projects.iter().find(|p| Some(p.id) == self.project)) {
            self.place.down = down(ui);
            match notice(ui, &format!("Do you trust the folder {}? An agent can run what is set up in it, such as its scripts. This is asked once for each folder.", p.folder.display()), &[(Kind::Normal, "No"), (Kind::Main, "Trust and start")]) {
                Some(0) => self.step = Step::Writing,
                Some(_) => self.start(here, true),
                None => {}
            }
            return;
        }
        if self.adding.is_some() { ui.label(side("Adding the folder")); ui.add_space(12.0); }
        self.place.down = down(ui);
        let start = ui.horizontal(|ui| {
            let start = button(ui, Kind::Main, if busy { "Starting" } else { "Start" }).clicked();
            if reading { if button(ui, Kind::Normal, "Not yet").clicked() { self.step = Step::Writing; } }
            else if button(ui, Kind::Normal, "Add file").clicked() && !busy { self.pick(ui.ctx(), here, true); }
            start
        }).inner;
        if (start || r.enter) && !busy && !no_plan && self.adding.is_none() {
            if self.text.trim().is_empty() && self.files.is_empty() { r.text.request_focus(); }
            else if let (Some(p), Some(_)) = (projects.iter().find(|p| Some(p.id) == self.project), agent) { self.problem = None; if p.trusted { self.start(here, false); } else { self.step = Step::Trust; } }
            else if projects.is_empty() { self.pick(ui.ctx(), here, false); }
        }
        // Below all there is to click, because it goes by itself.
        if let Some(a) = agent && matches!(self.looks.get(&a.id), Some(Look::Asking(_))) { ui.add_space(12.0); ui.label(side(format!("Looking what {} can do. {}", a.name, if no_plan { "Whether it can only plan is known after that." } else { "You can start already." }))); }
    }

    /// Model, permissions and effort: only what the agent has.
    fn options(&mut self, ui: &mut Ui, a: &AgentLine) {
        let (can, mut changed) = (&a.abilities, false);
        let with = self.wants.with.entry(a.id.clone()).or_default();
        if !can.models.is_empty() {
            let own = own_choice(can);
            let names: Vec<_> = (!own).then(|| "Default model".to_owned()).into_iter().chain(can.models.iter().map(|m| if m.costs_extra && can.by_key != Some(true) { format!("{}, costs extra", m.name) } else { m.name.clone() })).collect();
            let first = usize::from(!own);
            let mut n = model(can, with).and_then(|m| can.models.iter().position(|x| x.id == m.id)).map_or(0, |n| n + first);
            if choice(ui, "model", &names.iter().map(String::as_str).collect::<Vec<_>>(), &mut n).changed() { with.model = n.checked_sub(first).map(|n| can.models[n].id.clone()); changed = true; }
        }
        if !can.permissions.is_empty() {
            let all = offered(can, self.wants.permissions);
            let mut n = all.iter().position(|p| *p == permissions(can, self.wants.permissions)).unwrap_or(0);
            if choice(ui, "permissions", &all.iter().map(|p| match p { Permissions::Auto => "Auto", Permissions::EditsOk => "Edits ok", Permissions::AskFirst => "Ask first", Permissions::PlanOnly => "Plan only" }).collect::<Vec<_>>(), &mut n).changed() { (self.wants.permissions, self.chose.permissions) = (all[n], true); }
        }
        let efforts = efforts(can, with);
        if !efforts.is_empty() {
            let names: Vec<_> = std::iter::once("Default effort".to_owned()).chain(efforts.iter().map(|e| effort_word(e))).collect();
            let mut n = with.effort.as_ref().and_then(|e| efforts.iter().position(|x| x == e)).map_or(0, |n| n + 1);
            if choice(ui, "effort", &names.iter().map(String::as_str).collect::<Vec<_>>(), &mut n).changed() { with.effort = n.checked_sub(1).map(|n| efforts[n].clone()); changed = true; }
        }
        if changed { self.chose.with.insert(a.id.clone()); }
    }

    /// `trust`: the user just said yes to the folder. Both are asked at once, so it also starts when the user leaves this page.
    fn start(&mut self, here: &Here, trust: bool) {
        let known = here.known;
        self.step = Step::Writing;
        let agent = self.wants.agent.as_ref().and_then(|w| known.agents.iter().find(|a| a.id == *w && a.found != Some(false))).or_else(|| known.agents.iter().find(|a| a.found != Some(false)));
        let (Some(a), Some(p)) = (agent, self.project.and_then(|p| known.projects.get(&p))) else { return };
        // Another agent may have been chosen while the question about the folder stood there.
        if no_plan(&a.abilities, self.wants.permissions) { return; }
        let (can, with) = (&a.abilities, self.wants.with.get(&a.id).cloned().unwrap_or_default());
        // Only what is offered now: a model may be gone since the last time.
        let model = model(can, &with).map(|m| m.id.clone());
        let effort = with.effort.clone().filter(|e| efforts(can, &with).contains(e));
        let plan = Plan { agent: a.id.clone(), project: p.id, folder: p.folder.clone(), model, effort, permissions: permissions(can, self.wants.permissions), trust, files: self.files.iter().map(|f| f.path.clone()).collect() };
        self.go_on(here, plan);
    }
    /// Starts it, or waits for its pictures: as under a chat they go along as pictures.
    fn go_on(&mut self, here: &Here, plan: Plan) {
        let known = here.known;
        self.step = Step::Writing;
        let there = known.agents.iter().find(|a| a.id == plan.agent && a.found != Some(false));
        let Some(a) = there.filter(|_| known.projects.get(&plan.project).is_some_and(|p| !p.removed)) else {
            self.problem = Some(format!("The chat didn't start: the {} isn't there any more.", if there.is_some() { "folder" } else { "agent" }));
            return;
        };
        let (can, with) = (&a.abilities, With { model: plan.model.clone(), effort: None });
        let offered = plan.model.as_ref().is_none_or(|m| can.models.iter().any(|x| x.id == *m)) && plan.effort.as_ref().is_none_or(|e| efforts(can, &with).contains(e));
        if no_plan(can, plan.permissions) || !offered { self.problem = Some(format!("The chat didn't start: {} doesn't offer what was chosen any more.", a.name)); return; }
        let files: Vec<_> = self.files.iter().filter(|f| plan.files.contains(&f.path)).collect();
        // The only one was taken out while it was waited for.
        if files.is_empty() && self.text.trim().is_empty() { return; }
        if can.images && files.iter().any(|f| matches!(f.picture, Some(Picture::Reading | Picture::Adding(..)))) { self.step = Step::Reading(plan); return; }
        let attachments = files.iter().map(|f| match &f.picture { Some(Picture::There(p)) if can.images => p.clone(), _ => Attachment::Path { path: f.path.to_string_lossy().into_owned() } }).collect();
        // One that was taken out meanwhile may be there again for the next chat.
        let sent = files.iter().map(|f| f.path.clone()).collect();
        let Plan { agent, folder, model, effort, permissions, trust, .. } = plan;
        let trust = trust.then(|| here.ask(Command::TrustFolder { folder: folder.clone() }));
        let start = here.ask(Command::Start { agent: agent.clone(), folder, text: Some(self.text.trim().into()), attachments, model, effort, permissions, folders: vec![] });
        self.step = Step::Starting { start, trust, sent };
        self.wants.agent = Some(agent);
        // Settings that aren't known aren't written over.
        if let (Some(s), Ok(value)) = (&known.settings, serde_json::to_value(&self.wants)) && s.get(LAST) != Some(&value) { here.tell(Command::KeepSetting { screen: SCREEN.into(), name: LAST.into(), value: Some(value) }); }
    }

    /// Opens the system's window to pick a folder or files. For pictures and tests nothing opens.
    fn pick(&mut self, ctx: &Context, here: &Here, files: bool) {
        if self.picking || matches!(here.engine, Engine::Played(_)) { return; }
        // Made here, because a Mac wants that on the first thread; waited for elsewhere.
        let picked: Pin<Box<dyn Future<Output = News> + Send>> = if files {
            let f = rfd::AsyncFileDialog::new().set_title("Add files").pick_files();
            Box::pin(async { News::Files(f.await.unwrap_or_default().iter().map(|f| f.path().into()).collect()) })
        } else {
            let f = rfd::AsyncFileDialog::new().set_title("Choose a folder to work in").pick_folder();
            Box::pin(async { News::Folder(f.await.map(|f| f.path().into())) })
        };
        self.picking = self.beside(ctx, move |tell| tell(pollster::block_on(picked)));
    }
    fn sign_in(&mut self, ctx: &Context, here: &Here, a: &AgentLine) {
        let Some(args) = sign_in(a) else { return };
        if matches!(here.engine, Engine::Played(_)) { return; }
        let (agent, program) = (a.id.clone(), a.program.to_string_lossy().into_owned());
        let goes_on = self.beside(ctx, move |tell| tell(News::SignIn(agent, in_a_terminal(&program, args))));
        let s = self.signed.entry(a.id.clone()).or_default();
        let time = ctx.input(|i| i.time);
        // Nobody signs in at once, so a refusal is asked about only a while later.
        (s.goes_on, s.silent, s.began, s.quiet_at) = (goes_on, 0, Some(time), time);
    }
    fn beside(&mut self, ctx: &Context, does: impl FnOnce(&dyn Fn(News)) + Send + 'static) -> bool {
        let (news, ctx) = (self.news.clone(), ctx.clone());
        let r = std::thread::Builder::new().name("pick".into()).spawn(move || does(&|n| { news.lock().unwrap_or_else(PoisonError::into_inner).push(n); ctx.request_repaint(); }));
        if let Err(e) = &r { self.problem = Some(format!("That can't be opened now: {e}")); }
        r.is_ok()
    }
}

/// Whether the agent's list has a "default" itself.
fn own_choice(can: &Abilities) -> bool { can.models.iter().any(|m| m.id == "default") }
/// The chosen model, or the agent's own "default" where that is in its list.
fn model<'a>(can: &'a Abilities, with: &With) -> Option<&'a Model> { can.models.iter().find(|m| Some(&m.id) == with.model.as_ref()).or_else(|| can.models.iter().find(|m| m.id == "default")) }
/// Of the chosen model. When the agent chooses it, only what each of them has.
fn efforts(can: &Abilities, with: &With) -> Vec<String> {
    match model(can, with) { Some(m) => m.efforts.clone(), None => can.models.first().map_or(vec![], |f| f.efforts.iter().filter(|e| can.models.iter().all(|m| m.efforts.contains(e))).cloned().collect()) }
}
/// Never more than was chosen: when the agent doesn't have it, it asks first. Only plans is less than that, see [`no_plan`].
fn permissions(can: &Abilities, wanted: Permissions) -> Permissions { if can.permissions.contains(&wanted) || wanted == Permissions::PlanOnly { wanted } else { Permissions::AskFirst } }
/// It shall only plan, and nobody knows that it can. Then nothing starts until the user chooses something else.
fn no_plan(can: &Abilities, wanted: Permissions) -> bool { wanted == Permissions::PlanOnly && !can.permissions.contains(&wanted) }
/// It is told to ask first, and by what it says of itself it has no such thing.
fn may_not_ask(can: &Abilities, wanted: Permissions) -> bool { *can != Abilities::default() && permissions(can, wanted) == Permissions::AskFirst && !can.permissions.contains(&Permissions::AskFirst) }
/// What can be chosen: what the agent has, and always what is sent for it now.
fn offered(can: &Abilities, wanted: Permissions) -> Vec<Permissions> { [Permissions::Auto, Permissions::EditsOk, Permissions::AskFirst, Permissions::PlanOnly].into_iter().filter(|p| can.permissions.contains(p) || *p == Permissions::AskFirst || *p == permissions(can, wanted)).collect() }
fn effort_word(e: &str) -> String {
    let e = if e == "xhigh" { "extra high" } else { e };
    let mut c = e.chars();
    c.next().map_or(String::new(), |f| format!("{}{} effort", f.to_uppercase(), c.as_str()))
}

/// A line with an agent: its name, what is known of it below, and buttons on the right.
fn row(ui: &mut Ui, id: impl std::hash::Hash, name: Option<&str>, words: &str, buttons: &[&str]) -> Option<usize> {
    line(ui, id, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if let Some(name) = name { ui.label(text(name)); }
        ui.add(egui::Label::new(side(words)).wrap());
    }, |ui| buttons.iter().enumerate().rev().filter(|(_, b)| button(ui, Kind::Small, b).clicked()).last().map(|(n, _)| n))
}

/// How the agent's own program signs in. `None`: not known, or it has an environment of its own: without that it would be another account.
fn sign_in(a: &AgentLine) -> Option<&'static [&'static str]> {
    let name = a.program.file_stem()?.to_str()?.to_lowercase();
    match name.as_str() { _ if !a.env_names.is_empty() => None, "claude" if a.talk == Talk::Claude => Some(&["auth", "login"]), "grok" => Some(&["login"]), _ => None }
}

/// Runs it in a terminal the user sees. Comes back when that is closed, or at once where the system doesn't tell.
///
/// The next terminal is tried only when one isn't there or fails at once: one that the user closed in the middle also ends with an error. On a Mac there
/// is only one, and that error is about opening it.
#[cfg(unix)]
fn in_a_terminal(program: &str, args: &[&str]) -> Result<(), String> {
    let mut last = "there is none".to_owned();
    for mut c in terminals(program, args) {
        let began = Instant::now();
        match c.status() { Ok(s) if s.success() || cfg!(target_os = "linux") && began.elapsed() > Duration::from_secs(1) => return Ok(()), Ok(s) => last = format!("it ended with {s}"), Err(e) => last = e.to_string() }
    }
    Err(by_hand(&last, program, args))
}
#[cfg(windows)]
fn in_a_terminal(program: &str, args: &[&str]) -> Result<(), String> {
    use windows_sys::Win32::{Foundation::CloseHandle, System::{SystemInformation::GetSystemDirectoryW, Threading::*}};
    use std::os::windows::ffi::OsStrExt;
    // The system's own, and begun in the user's folder: Windows and cmd look for a program where they are first, and that may be a stranger's project.
    let mut cmd = [0_u16; 300];
    // SAFETY: it writes at most what fits.
    let n = unsafe { GetSystemDirectoryW(cmd.as_mut_ptr(), 260) } as usize;
    let Some(home) = dirs::home_dir().filter(|_| n > 0 && n < 260) else { return Err(by_hand("the folders of Windows aren't known", program, args)) };
    for (to, c) in cmd[n..].iter_mut().zip("\\cmd.exe".encode_utf16()) { *to = c; }
    let home: Vec<u16> = home.as_os_str().encode_wide().chain([0]).collect();
    let mut line: Vec<u16> = format!("cmd.exe {}", in_cmd(program, args)).encode_utf16().chain([0]).collect();
    // SAFETY: every text ends with a 0 and lives until the call is over; both handles are closed once. Not with `process::Command`: that hands on the input
    // and output of this program where it has them, as when it was started from a terminal, and then the new window reads and shows nothing.
    unsafe {
        let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..std::mem::zeroed() };
        let mut p: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(cmd.as_ptr(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_NEW_CONSOLE, std::ptr::null(), home.as_ptr(), &start, &mut p) == 0 {
            return Err(by_hand(&std::io::Error::last_os_error().to_string(), program, args));
        }
        CloseHandle(p.hThread);
        WaitForSingleObject(p.hProcess, INFINITE);
        CloseHandle(p.hProcess);
    }
    Ok(())
}
/// It stays open, so what went wrong can be read. With /s only the outermost quotes are taken off. The variable keeps `cmd` from taking a program out of the
/// folder it begins in, as the chats never do (`spawn.rs` in the keeper): that may be another one than theirs.
#[cfg(windows)]
fn in_cmd(program: &str, args: &[&str]) -> String { format!("/d /s /k \"set \"NoDefaultCurrentDirectoryInExePath=1\"&\"{program}\" {}\"", args.join(" ")) }
fn by_hand(why: &str, program: &str, args: &[&str]) -> String { format!("{why}. Run this in one yourself: {program} {}", args.join(" ")) }
/// Each begins in the user's folder: the one this program was started in may be a stranger's project.
#[cfg(unix)]
fn terminals(program: &str, args: &[&str]) -> Vec<process::Command> {
    // Not with a backslash: between single quotes that means something else to fish than to the others.
    let quoted = |t: &str| format!("'{}'", t.replace('\'', r#"'"'"'"#));
    let line = format!("{} {}", quoted(program), args.join(" "));
    // One that isn't there would keep every terminal from starting.
    let begins = dirs::home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| "/".into());
    let command = |p: &str, args: &[&str]| { let mut c = process::Command::new(p); c.args(args).current_dir(&begins); c };
    if cfg!(target_os = "macos") {
        let script = format!("tell application \"Terminal\" to do script \"{}\"", line.replace('\\', r"\\").replace('"', "\\\""));
        return vec![command("/usr/bin/osascript", &["-e", &script, "-e", "tell application \"Terminal\" to activate"])];
    }
    // Through the user's own shell, as the engine looks for programs: one that was started from a menu lacks folders in its PATH.
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "sh".into());
    let line = format!("exec sh -c {}", quoted(&format!("{line}; echo; echo 'You can close this window.'; read _")));
    [("x-terminal-emulator", "-e"), ("gnome-terminal", "--"), ("konsole", "-e"), ("xfce4-terminal", "-x"), ("kitty", "--"), ("alacritty", "-e"), ("xterm", "-e")].into_iter().map(|(p, run)| command(p, &[run, &shell, "-ilc", &line])).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scene::{self, NOW, chat};
    use egui::Key;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::cell::RefCell;

    thread_local! { pub static ANSWERS: RefCell<BTreeMap<CommandId, How>> = RefCell::default(); }
    pub fn answer(id: CommandId, how: How) { ANSWERS.with_borrow_mut(|a| a.insert(id, how)); }
    type Show<S> = fn(&mut S, &mut Ui, &mut Here);
    pub struct World<S> { pub state: S, pub known: loaf_view::Known, pub engine: Engine, pub gone: Vec<Go>, frames: u32, first: bool }
    /// One page by itself.
    pub fn world<S: 'static>(state: S, first: bool, show: Show<S>) -> Harness<'static, World<S>> {
        let w = World { state, known: scene::known(first), engine: Engine::Played(RefCell::default()), gone: vec![], frames: 0, first };
        let mut h = Harness::builder().with_size(egui::vec2(970.0, 800.0)).with_step_dt(0.1).build_state(move |ctx, w: &mut World<S>| {
            w.frames += 1;
            if w.frames == 1 { loaf_look::apply(ctx); return set_less_movement(ctx, true); }
            let mut here = Here { known: &w.known, engine: &w.engine, now: NOW, first: w.first, page: Page::NewChat, just_opened: w.frames == 2, open: None, place: None, arrived: false, go: vec![] };
            egui::CentralPanel::default().show(ctx, |ui| show(&mut w.state, ui, &mut here));
            w.gone.extend(here.go);
        }, w);
        h.run_steps(4);
        h
    }
    pub fn told<S>(h: &Harness<World<S>>) -> Vec<Command> { match &h.state().engine { Engine::Played(t) => t.borrow().clone(), Engine::Real(_) => vec![] } }
    pub fn press<S>(h: &mut Harness<World<S>>, key: Key) { h.key_press(key); h.run_steps(3); }
    fn click(h: &mut Harness<World<State>>, words: &str) { h.get_by_label(words).click(); h.run_steps(3); }
    fn failed(text: &str) -> How { How::Refused(Problem::Failed { text: text.into() }) }
    /// Files are looked at on a thread of their own.
    fn news(h: &mut Harness<World<State>>, n: News) {
        h.state().state.news.lock().unwrap().push(n); h.run_steps(3);
        let began = Instant::now();
        while h.state().state.files.iter().any(|f| matches!(f.picture, Some(Picture::Reading))) { assert!(began.elapsed() < Duration::from_secs(30), "it was never read"); std::thread::sleep(Duration::from_millis(5)); h.step(); }
    }
    fn asked(h: &Harness<World<State>>) -> CommandId { match h.state().state.step { Step::Starting { start, .. } => start, _ => panic!("nothing was asked") } }
    fn starts(h: &Harness<World<State>>) -> Vec<Command> { told(h).into_iter().filter(|c| matches!(c, Command::Start { .. })).collect() }

    #[test]
    fn a_chat_starts_with_what_was_chosen_and_opens() {
        let mut h = world(State::default(), false, State::show);
        click(&mut h, "Start");
        assert!(starts(&h).is_empty(), "nothing to do yet");
        h.event(egui::Event::Text("Fix it".into())); h.run_steps(2);
        for (from, to) in [("Claude", "Grok"), ("Default model", "Grok 4.7"), ("Ask first", "Plan only"), ("Default effort", "Low effort")] {
            h.get_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some(from)).unwrap_or_else(|| panic!("no {from}")).click(); h.run_steps(3);
            click(&mut h, to);
        }
        news(&mut h, News::Files(vec!["a/b.txt".into(), "a/b.txt".into()]));
        h.get_by_label("b.txt");
        click(&mut h, "Start");
        let folder = h.state().known.projects[&h.state().state.project.unwrap()].folder.clone();
        assert_eq!(starts(&h), [Command::Start { agent: "grok".into(), folder, text: Some("Fix it".into()), attachments: vec![Attachment::Path { path: "a/b.txt".into() }], model: Some("grok-4.7".into()), effort: Some("low".into()), permissions: Permissions::PlanOnly, folders: vec![] }]);
        let kept = told(&h).into_iter().find_map(|c| match c { Command::KeepSetting { value, .. } => value, _ => None }).unwrap();
        // Once, also when the user is impatient.
        h.get_by_label("Starting").click(); press(&mut h, Key::Enter);
        assert_eq!(starts(&h).len(), 1);
        answer(asked(&h), failed("the disk is full")); h.run_steps(3);
        h.get_by_label_contains("the disk is full");
        assert_eq!(h.state().state.text, "Fix it", "nothing typed is lost");
        click(&mut h, "Start");
        answer(asked(&h), How::Done(Reply::Started { chat: chat(3), message: None })); h.run_steps(3);
        assert_eq!((h.state().gone.as_slice(), h.state().state.text.as_str()), (&[Go::Chat(chat(3))][..], ""));

        // The next one begins with the same.
        let mut again = world(State::default(), false, |_, _, _| ());
        again.state_mut().known.settings = Some(Arc::new([(LAST.to_owned(), kept)].into()));
        let known = again.state().known.clone();
        let mut s = State::default();
        s.hear(&Context::default(), &mut Here { known: &known, engine: &Engine::Played(RefCell::default()), now: NOW, first: false, page: Page::NewChat, just_opened: false, open: None, place: None, arrived: false, go: vec![] });
        assert_eq!((s.wants.agent, s.wants.permissions), (Some("grok".into()), Permissions::PlanOnly));
    }

    #[test]
    fn a_new_folder_is_asked_about_once_before_anything_starts() {
        let mut h = world(State::default(), false, State::show);
        for p in Arc::make_mut(&mut h.state_mut().known.projects).values_mut() { Arc::make_mut(p).trusted = false; }
        let list = Arc::make_mut(&mut h.state_mut().known.list);
        for g in list.projects.iter_mut().chain(&mut list.folded) { Arc::make_mut(&mut g.project).trusted = false; }
        h.event(egui::Event::Text("Hi".into())); h.run_steps(2);
        press(&mut h, Key::Enter);
        h.get_by_label_contains("Do you trust the folder");
        click(&mut h, "No");
        assert!(told(&h).is_empty());
        click(&mut h, "Start"); click(&mut h, "Trust and start");
        // At once, so it also starts when the user goes elsewhere now.
        assert!(matches!(told(&h)[..], [Command::TrustFolder { .. }, Command::Start { .. }, Command::KeepSetting { .. }]), "{:?}", told(&h));
        let trust = |h: &Harness<World<State>>| match h.state().state.step { Step::Starting { trust, .. } => trust.unwrap(), _ => panic!("nothing was asked") };
        let no = || How::Refused(Problem::NotTrusted { folder: "x".into() });
        // Another screen took the trust away meanwhile.
        answer(trust(&h), How::Done(Reply::Ok)); answer(asked(&h), no()); h.run_steps(3);
        h.get_by_label_contains("Do you trust the folder");
        // Not as the second half of a double click.
        h.run_steps(10);
        click(&mut h, "Trust and start");
        answer(trust(&h), failed("the disk is full")); answer(asked(&h), no()); h.run_steps(3);
        h.get_by_label_contains("the disk is full");

        news(&mut h, News::Folder(Some("projects/new".into())));
        let id = h.state().state.adding.unwrap();
        answer(id, How::Refused(Problem::NotThere { what: "folder".into() })); h.run_steps(3);
        h.get_by_label_contains("there is no such folder");
    }

    #[test]
    fn what_comes_while_a_chat_starts_takes_nothing_from_it() {
        let mut h = world(State::default(), false, State::show);
        h.event(egui::Event::Text("Hi".into())); h.run_steps(2);
        news(&mut h, News::Files(vec!["a.txt".into()]));
        // While a folder is being added nothing starts in the one before it, and a question about that one is over.
        h.state_mut().state.step = Step::Trust;
        news(&mut h, News::Folder(Some("projects/new".into())));
        click(&mut h, "Start");
        assert!(starts(&h).is_empty());
        let other = h.state().known.list.projects[1].project.id;
        answer(h.state().state.adding.unwrap(), How::Done(Reply::ProjectAdded { project: other })); h.run_steps(3);
        assert_eq!(h.state().state.project, Some(other));

        click(&mut h, "Start");
        news(&mut h, News::Files(vec!["late.txt".into()]));
        news(&mut h, News::Folder(Some("projects/new".into())));
        answer(h.state().state.adding.unwrap(), How::Done(Reply::ProjectAdded { project: other })); h.run_steps(3);
        answer(asked(&h), How::Done(Reply::Started { chat: chat(3), message: None })); h.run_steps(3);
        assert_eq!((h.state().gone.as_slice(), starts(&h).len()), (&[Go::Chat(chat(3))][..], 1));
        h.get_by_label("late.txt");
        assert!(h.query_by_label("a.txt").is_none());
    }

    /// With a picture that is still being read, after "Start".
    fn reads(change: impl FnOnce(&mut Harness<World<State>>)) -> Harness<'static, World<State>> {
        let mut h = world(State { text: "Hi".into(), files: vec![File { path: "big.png".into(), picture: Some(Picture::Reading) }], ..State::default() }, false, State::show);
        for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities.images = true; }
        change(&mut h);
        h.run_steps(2);
        click(&mut h, "Start");
        assert!(starts(&h).is_empty());
        h
    }
    fn is_read(h: &mut Harness<World<State>>) { h.state().state.news.lock().unwrap().push(News::Picture("big.png".into(), None)); h.run_steps(3); }

    #[test]
    fn what_waits_for_a_picture_starts_as_it_was_when_the_user_said_so() {
        // Another folder and other settings come meanwhile: the yes was for the first folder.
        let mut h = reads(|h| for p in Arc::make_mut(&mut h.state_mut().known.list).projects.iter_mut() { Arc::make_mut(&mut p.project).trusted = false; });
        click(&mut h, "Trust and start");
        let was = h.state().state.project.unwrap();
        let other = *h.state().known.projects.keys().find(|p| **p != was).unwrap();
        h.state_mut().state.project = Some(other);
        h.state_mut().state.wants.permissions = Permissions::Auto;
        is_read(&mut h);
        let folder = h.state().known.projects[&was].folder.clone();
        assert!(matches!(&told(&h)[..], [Command::TrustFolder { folder: a }, Command::Start { folder: b, permissions: Permissions::AskFirst, .. }, Command::KeepSetting { .. }] if *a == folder && *b == folder), "{:?}", told(&h));

        // Neither in a folder that is gone from the list, nor as another kind of chat than was chosen.
        let mut h = reads(|_| ());
        let was = h.state().state.project.unwrap();
        Arc::make_mut(Arc::make_mut(&mut h.state_mut().known.projects).get_mut(&was).unwrap()).removed = true;
        is_read(&mut h);
        h.get_by_label_contains("the folder isn't there any more");
        let mut h = reads(|h| h.state_mut().state.wants.permissions = Permissions::PlanOnly);
        for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities.permissions = vec![Permissions::AskFirst]; }
        is_read(&mut h);
        h.get_by_label_contains("doesn't offer what was chosen");
        assert!(starts(&h).is_empty());

        // An agent that is gone gives its message to no other.
        let mut h = reads(|_| ());
        Arc::make_mut(&mut h.state_mut().known.agents)[0].found = Some(false);
        is_read(&mut h);
        h.get_by_label_contains("the agent isn't there any more");
        assert!(starts(&h).is_empty());
    }

    #[test]
    fn a_picture_that_is_never_read_holds_nothing_up() {
        let mut h = reads(|_| ());
        click(&mut h, "Not yet");
        assert_eq!(h.state().state.text, "Hi");
        click(&mut h, "Start");
        // For the next chat.
        h.state_mut().state.files.push(File { path: "late.png".into(), picture: Some(Picture::Reading) });
        h.run_steps(2);
        h.get_all_by_label("Remove").next().unwrap().click(); h.run_steps(3);
        assert!(matches!(&starts(&h)[..], [Command::Start { attachments, .. }] if attachments.is_empty()), "{:?}", starts(&h));
        answer(asked(&h), How::Done(Reply::Started { chat: chat(3), message: None })); h.run_steps(3);
        h.get_by_label("late.png");
        // Nothing is left to start with.
        let mut h = reads(|h| h.state_mut().state.text.clear());
        click(&mut h, "Remove");
        assert!(starts(&h).is_empty());
        h.get_by_label("Start");
    }

    #[test]
    fn it_starts_and_stays_quiet_behind_another_page() {
        let mut h = reads(|_| ());
        let known = h.state().known.clone();
        let hear = |h: &mut Harness<World<State>>| {
            let engine = std::mem::replace(&mut h.state_mut().engine, Engine::Played(RefCell::default()));
            let mut here = Here { known: &known, engine: &engine, now: NOW, first: false, page: Page::Chats, just_opened: false, open: None, place: None, arrived: false, go: vec![] };
            h.state_mut().state.hear(&Context::default(), &mut here);
            let go = here.go;
            h.state_mut().engine = engine;
            go
        };
        h.state().state.news.lock().unwrap().push(News::Picture("big.png".into(), None));
        hear(&mut h);
        assert_eq!(starts(&h).len(), 1);
        answer(asked(&h), How::Done(Reply::Started { chat: chat(3), message: None }));
        assert_eq!((hear(&mut h), h.state().state.text.as_str()), (vec![], ""));
    }

    #[test]
    fn an_answer_of_the_agent_takes_nothing_away_from_under_a_click() {
        let mut h = world(State::default(), false, |_, _, _| ());
        let all = h.state().known.agents.clone();
        for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities = Abilities::default(); }
        // It comes up only now, with an agent that never told anything.
        let known = h.state().known.clone();
        let mut h = world(State::default(), false, State::show);
        h.state_mut().known = known; h.state_mut().state = State::default(); h.run_steps(4);
        h.get_by_label_contains("Looking what");
        let at = |h: &Harness<World<State>>| [h.get_by_label("Start").rect(), h.get_by_value("Claude").rect()].map(|r| r.min);
        let was = at(&h);
        let Some(Look::Asking(id)) = h.state().state.looks.get(&"claude".into()) else { panic!() };
        answer(*id, How::Done(Reply::Ok)); h.run_steps(3);
        assert!(h.query_by_label_contains("Looking what").is_none());
        assert_eq!(at(&h), was);
        h.state_mut().known.agents = all; h.run_steps(3);
        assert_eq!(at(&h), was);
        // From the first start to this page: it stands in the middle again.
        let mut first = world(State::default(), true, State::show);
        first.state_mut().first = false; first.state_mut().known = scene::known(false); first.run_steps(4);
        assert_eq!(first.get_by_label("Start").rect().min.y, { let mut h = world(State::default(), false, State::show); h.run_steps(2); h.get_by_label("Start").rect().min.y });
        // What the user did puts it above "Start", which stays too.
        h.state_mut().state.problem = Some("No.".into()); h.run_steps(3);
        assert_eq!(at(&h)[0], was[0]);
    }

    #[test]
    fn a_picture_goes_along_as_one_where_the_agent_takes_it() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("form.png");
        std::fs::write(&file, b"\x89PNG\r\n\x1a\n and more").unwrap();
        for images in [true, false] {
            let mut h = world(State::default(), false, State::show);
            for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities.images = images; }
            news(&mut h, News::Files(vec![file.clone(), dir.path().join("gone.png")]));
            let Some(Picture::Adding(id, _)) = h.state().state.files[0].picture else { panic!("it is no picture") };
            click(&mut h, "Start");
            assert_eq!(starts(&h).len(), usize::from(!images), "it is waited for where it counts");
            answer(id, How::Done(Reply::Image { name: "p1".into() })); h.run_steps(3);
            let path = |p: &str| Attachment::Path { path: dir.path().join(p).to_str().unwrap().into() };
            let first = if images { Attachment::Image { name: "p1".into(), mime: "image/png".into() } } else { path("form.png") };
            assert!(matches!(&starts(&h)[..], [Command::Start { attachments, .. }] if *attachments == [first, path("gone.png")]), "{:?}", starts(&h));
        }
    }

    #[test]
    fn what_is_shown_is_what_is_sent() {
        let shown = |h: &Harness<World<State>>, words: &str| h.get_all_by_role(egui::accesskit::Role::ComboBox).any(|n| n.value().as_deref() == Some(words));
        let sent = |h: &Harness<World<State>>| starts(h).into_iter().map(|c| match c { Command::Start { permissions, .. } => permissions, _ => unreachable!() }).collect::<Vec<_>>();
        // As Grok before the sign-in.
        let mut h = world(State { text: "Hi".into(), ..State::default() }, false, State::show);
        for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities.permissions = vec![Permissions::Auto]; }
        h.run_steps(2);
        assert!(shown(&h, "Ask first"));
        click(&mut h, "Start");
        assert_eq!(sent(&h), [Permissions::AskFirst]);
        answer(asked(&h), failed("no")); h.run_steps(3);

        h.get_by_label_contains("may change something without a question");

        // Never more than only planning without a yes.
        h.state_mut().state.wants.permissions = Permissions::PlanOnly; h.run_steps(2);
        assert!(shown(&h, "Plan only"));
        click(&mut h, "Start");
        assert_eq!(sent(&h).len(), 1);
        click(&mut h, "Ask first"); click(&mut h, "Start");
        assert_eq!(sent(&h), [Permissions::AskFirst; 2]);
    }

    #[test]
    fn settings_that_come_late_keep_what_was_chosen_before() {
        let kept = Wants { agent: Some("claude".into()), permissions: Permissions::PlanOnly, with: [("grok".into(), With { model: Some("old".into()), effort: None }), ("claude".into(), With { model: Some("sonnet".into()), effort: Some("low".into()) })].into() };
        let mut h = world(State::default(), false, State::show);
        h.state_mut().state = State::default();
        h.state_mut().known.settings = None; h.run_steps(2);
        for (from, to) in [("Claude", "Grok"), ("Default model", "Grok 4.7")] {
            h.get_all_by_role(egui::accesskit::Role::ComboBox).find(|n| n.value().as_deref() == Some(from)).unwrap().click(); h.run_steps(3);
            click(&mut h, to);
        }
        h.state_mut().known.settings = Some(Arc::new([(LAST.to_owned(), serde_json::to_value(&kept).unwrap())].into())); h.run_steps(2);
        let mut want = kept;
        (want.agent, want.with.get_mut(&"grok".into()).unwrap().model) = (Some("grok".into()), Some("grok-4.7".into()));
        assert_eq!(h.state().state.wants, want);
    }

    /// Who was asked what it can do.
    fn looks(h: &Harness<World<State>>) -> Vec<String> { told(h).into_iter().filter_map(|c| match c { Command::AskAgent { agent } => Some(agent.0), _ => None }).collect() }
    /// How often Claude was asked whether the user is signed in.
    fn asks(h: &Harness<World<State>>) -> usize { told(h).iter().filter(|c| **c == Command::AskSignIn { agent: "claude".into() }).count() }
    /// The engine tells this of Claude, and then answers.
    fn says(h: &mut Harness<World<State>>, signed_in: Option<bool>) {
        Arc::make_mut(&mut h.state_mut().known.agents)[0].signed_in = signed_in;
        if let Some(id) = signed(h).asking { answer(id, How::Done(Reply::Ok)); }
        h.run_steps(2);
    }
    fn signed<'a>(h: &'a mut Harness<World<State>>) -> &'a mut Signed { h.state_mut().state.signed.entry("claude".into()).or_default() }
    /// A frame takes a tenth of a second here.
    fn wait(h: &mut Harness<World<State>>, seconds: f64) { h.run_steps((seconds * 10.0) as usize + 2); }

    #[test]
    fn the_first_start_asks_each_agent_once_and_says_what_is_wrong() {
        let mut h = world(State::default(), true, State::show);
        h.get_by_label("Ready");
        for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities = Abilities::default(); }
        h.run_steps(5);
        assert_eq!(looks(&h), ["claude", "grok"]);
        assert_eq!(asks(&h), 1, "only Claude, and not while it is asked");
        let Some(Look::Asking(id)) = h.state().state.looks.get(&"grok".into()) else { panic!() };
        answer(*id, failed("Sign in first, in the agent's own program.")); h.run_steps(3);
        h.get_by_label_contains("Sign in first");
        h.get_by_label("Sign in").click(); h.run_steps(3);
        news(&mut h, News::SignIn("grok".into(), Ok(())));
        assert_eq!(looks(&h).len(), 3, "it is asked again after that");
        Arc::make_mut(&mut h.state_mut().known.agents)[0].found = Some(false);
        h.state_mut().state.looks.clear(); h.run_steps(1);
        h.get_by_label("Not found on this PC");
        click(&mut h, "Add agent");
        assert_eq!(h.state().gone, [Go::Page(Page::Settings)]);
    }

    #[test]
    fn the_first_start_says_whether_claude_is_signed_in() {
        let mut h = world(State::default(), true, State::show);
        h.get_by_label_contains("Its first chat tells");
        says(&mut h, Some(false));
        h.get_by_label("Not signed in yet"); h.get_by_label("Sign in");
        h.state_mut().state.looks.insert("claude".into(), Look::Failed("It can't start.".into()));
        says(&mut h, Some(true));
        assert_eq!(looks(&h), ["claude"], "it may work now");
        // One that was asked before the sign-in and refuses only after it.
        h.state_mut().state.signed.clear(); h.run_steps(3);
        for (n, why) in [(2, "once more"), (2, "only once")] {
            let Some(Look::Asking(id)) = h.state().state.looks.get(&"claude".into()) else { panic!() };
            answer(*id, failed("Not signed in.")); h.run_steps(3);
            assert_eq!(looks(&h).len(), n, "{why}");
        }
        h.get_by_label("Sign in"); h.get_by_label("Look again");
        wait(&mut h, LATER);
        assert_eq!(looks(&h).len(), 2, "there was no sign-in");
        h.state_mut().state.looks.clear(); h.run_steps(3);
        h.get_by_label("Signed in");
        assert!(h.query_by_label("Sign in").is_none());
    }

    #[test]
    fn a_sign_in_is_seen_also_after_many_questions_without_an_answer() {
        let mut h = world(State::default(), true, State::show);
        for n in 1..=usize::from(TRIES) { assert_eq!(asks(&h), n); says(&mut h, None); wait(&mut h, LATER); }
        wait(&mut h, LATER);
        assert_eq!(asks(&h), usize::from(TRIES), "it was given up");
        *signed(&mut h) = Signed { goes_on: true, ..Signed::default() };
        h.run_steps(2);
        let before = asks(&h);
        for _ in 0..TRIES + 2 { says(&mut h, None); wait(&mut h, LATER); }
        assert_eq!(asks(&h), before + usize::from(TRIES) + 2);
        says(&mut h, Some(true));
        h.get_by_label("Signed in");
        wait(&mut h, LATER);
        assert_eq!(asks(&h), before + usize::from(TRIES) + 2, "a yes is enough");
    }

    #[test]
    fn how_to_sign_in_by_hand_stays() {
        let mut h = world(State::default(), true, State::show);
        h.state_mut().state.looks.insert("claude".into(), Look::Failed("Refused.".into()));
        *signed(&mut h) = Signed { says: Some(true), goes_on: true, began: Some(0.0), quiet_at: -REFUSED, ..Signed::default() };
        says(&mut h, Some(true));
        let out = signed(&mut h).quiet.expect("it is asked at once");
        news(&mut h, News::SignIn("claude".into(), Err("there is none. Run this".into())));
        answer(out, failed("Refused. Still.")); wait(&mut h, LATER);
        h.get_by_label_contains("Run this");
        assert_eq!(looks(&h).len(), 1);
    }

    /// Its program says yes, and its server refuses: so what it says doesn't change with a new sign-in.
    #[test]
    fn a_new_sign_in_is_seen_where_the_old_one_was_refused() {
        for first in [true, false] {
            let mut h = world(State::default(), first, State::show);
            h.state_mut().state.looks.insert("claude".into(), Look::Failed("Refused.".into()));
            let time = h.ctx.input(|i| i.time);
            *signed(&mut h) = Signed { says: Some(true), goes_on: true, began: Some(time), quiet_at: time, ..Signed::default() };
            says(&mut h, Some(true));
            assert!(looks(&h).is_empty(), "nobody signs in at once");
            for n in 1..3 {
                wait(&mut h, REFUSED);
                assert_eq!(looks(&h).len(), n);
                h.get_by_label_contains("Refused."); h.get_by_label("Sign in");
                let id = signed(&mut h).quiet.unwrap();
                answer(id, if n == 1 { failed("Refused. Still.") } else { How::Done(Reply::Ok) }); h.run_steps(2);
                if n == 1 { h.get_by_label_contains("Still."); }
            }
            assert!(h.query_by_label_contains("Refused.").is_none() && h.query_by_label("Sign in").is_none());
            wait(&mut h, LATER);
            assert_eq!(looks(&h).len(), 2);
        }
    }

    #[test]
    fn only_what_an_agent_has_is_offered_and_never_more_is_allowed() {
        let m = |id: &str, efforts: &[&str]| Model { id: id.into(), name: id.into(), efforts: efforts.iter().map(|e| e.to_string()).collect(), ..Model::default() };
        let mut can = Abilities { models: vec![m("a", &["low", "high"]), m("b", &["high", "max"])], permissions: vec![Permissions::PlanOnly], ..Abilities::default() };
        let with = |model: Option<&str>| With { model: model.map(Into::into), effort: None };
        assert_eq!((efforts(&can, &with(None)), efforts(&can, &with(Some("b"))), efforts(&can, &with(Some("gone")))), (vec!["high".to_owned()], vec!["high".into(), "max".into()], vec!["high".into()]));
        assert_eq!([Permissions::Auto, Permissions::PlanOnly].map(|p| permissions(&can, p)), [Permissions::AskFirst, Permissions::PlanOnly]);
        assert!(!no_plan(&can, Permissions::PlanOnly) && no_plan(&Abilities::default(), Permissions::PlanOnly) && !no_plan(&Abilities::default(), Permissions::Auto));
        can.models.push(m("default", &["low"]));
        assert_eq!(model(&can, &with(Some("gone"))).unwrap().id, "default");
        assert_eq!(["low", "xhigh"].map(effort_word), ["Low effort", "Extra high effort"]);
    }

    /// Only how it is written: nothing is started.
    #[test]
    fn a_sign_in_is_the_agents_own() {
        let known = scene::known(true);
        assert_eq!(known.agents.iter().map(sign_in).collect::<Vec<_>>(), [Some(&["auth", "login"][..]), Some(&["login"][..])]);
        assert_eq!(sign_in(&AgentLine { env_names: vec!["HOME".into()], ..known.agents[0].clone() }), None);
        assert_eq!(sign_in(&AgentLine { program: "npx".into(), ..known.agents[1].clone() }), None);
        #[cfg(windows)]
        let c = in_cmd("my tools/claude", &["auth", "login"]);
        #[cfg(unix)]
        let c = format!("{:?}", terminals("my tools/claude", &["auth", "login"]));
        assert!(c.contains("my tools/claude") && c.contains("auth login"), "{c}");
    }

    /// The same line in the system's shell, but without a window: only the terminal around it is left out.
    #[test]
    fn a_sign_in_starts_the_program_with_its_words() {
        let dir = tempfile::tempdir().unwrap();
        let tools = dir.path().join("my tool's (2) & more");
        std::fs::create_dir(&tools).unwrap();
        let program = tools.join(if cfg!(windows) { "claude.cmd" } else { "claude" });
        std::fs::write(&program, if cfg!(windows) { "@echo got %*\r\n" } else { "#!/bin/sh\necho got $*\n" }).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        #[cfg(windows)]
        let mut c = {
            use std::os::windows::process::CommandExt;
            let mut c = process::Command::new("cmd.exe");
            c.raw_arg(in_cmd(program.to_str().unwrap(), &["auth", "login"])).creation_flags(0x0800_0000);
            c
        };
        // The words after the terminal's own.
        #[cfg(unix)]
        let mut c = {
            let all = terminals(program.to_str().unwrap(), &["auth", "login"]);
            assert!(all.iter().all(|c| c.get_current_dir() == Some(&dirs::home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| "/".into()))));
            let mut words = all.last().unwrap().get_args().map(ToOwned::to_owned).skip(1);
            // On a Mac the line stands in a script; there only the quotes were looked at.
            if cfg!(target_os = "macos") { return; }
            let (shell, words) = (words.next().unwrap(), words.collect::<Vec<_>>());
            // The user may have any of these.
            for other in ["bash", "zsh", "fish"] {
                let Ok(out) = process::Command::new(other).args(&words).stdin(process::Stdio::null()).output() else { println!("{other} isn't there"); continue };
                assert!(String::from_utf8_lossy(&out.stdout).contains("got auth login"), "{other}: {out:?}");
                println!("{other} starts it");
            }
            let mut run = process::Command::new(shell);
            run.args(words);
            run
        };
        let out = c.stdin(process::Stdio::null()).output().unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("got auth login"), "{out:?}");
    }

    /// `cmd` looks in the folder it is in before all others, the chats never do: another program there would be signed in than the one they use.
    #[cfg(windows)]
    #[test]
    fn a_sign_in_takes_no_program_from_the_folder_it_begins_in() {
        use std::os::windows::process::CommandExt;
        let dir = tempfile::tempdir().unwrap();
        let [begins, tools] = ["home", "tools"].map(|d| dir.path().join(d));
        for (d, says) in [(&begins, "another"), (&tools, "the right one")] { std::fs::create_dir(d).unwrap(); std::fs::write(d.join("claude.cmd"), format!("@echo {says}: %*\r\n")).unwrap(); }
        let path = std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
        let mut c = process::Command::new("cmd.exe");
        c.raw_arg(in_cmd("claude", &["auth", "login"])).creation_flags(0x0800_0000).current_dir(&begins).env("PATH", path).env_remove("NoDefaultCurrentDirectoryInExePath");
        let out = c.stdin(process::Stdio::null()).output().unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        assert!(said.contains("the right one: auth login") && !said.contains("another"), "{out:?}");
    }
}
