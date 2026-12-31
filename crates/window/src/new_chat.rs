//! The page for a new chat, and the first start (`Here::first`): which agents are on this PC, sign in, and a first folder.
//!
//! An agent that never told what it can do is started once and asked (`Command::AskAgent`), when it is to be shown here: that costs no tokens.
//! Signing in happens in the agent's own program, in a terminal: this app sees nothing of it.

use crate::{SCREEN, here::*};
use egui::{Context, Id, ScrollArea, Ui};
use loaf_core::{command::*, event::{Attachment, Permissions}, ids::*, plugin::{Abilities, Model}};
use loaf_look::*;
use loaf_view::How;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf, pin::Pin, process, sync::{Arc, Mutex, PoisonError}};

/// The setting that holds [`Wants`].
const LAST: &str = "new_chat";

/// What was chosen for the last chat; the next one begins with it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Wants { agent: Option<AgentId>, permissions: Permissions, with: BTreeMap<AgentId, With> }
/// `None`: the agent's own choice.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct With { model: Option<String>, effort: Option<String> }

#[derive(Default)]
enum Step { #[default] Writing, /** Whether the user trusts the folder. */ Trust, Trusting(CommandId), Starting(CommandId) }

/// What an agent said when it was asked what it can do.
enum Look { Asking(CommandId), Fine, Failed(String) }

/// What comes from outside the window, on a thread of its own.
enum News { Folder(Option<PathBuf>), Files(Vec<PathBuf>), SignIn(AgentId, Result<(), String>) }

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    text: String,
    files: Vec<PathBuf>,
    project: Option<ProjectId>,
    wants: Wants,
    /// The user or the settings filled in `wants`.
    filled: bool,
    step: Step,
    adding: Option<CommandId>,
    problem: Option<String>,
    looks: BTreeMap<AgentId, Look>,
    news: Arc<Mutex<Vec<News>>>,
    /// The system's window to pick something is open.
    picking: bool,
    /// How high the page was, to put it in the middle.
    high: f32,
}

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
        let space = ((ui.available_height() - self.high) / 2.0).max(EDGES);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_space(space);
            let high = column(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if here.first { self.first(ui, here) } else { self.page(ui, here) }
                ui.min_rect().height()
            });
            if (high - self.high).abs() > 0.5 { self.high = high; ui.ctx().request_discard("the page has another height"); }
            ui.add_space(EDGES);
        });
    }

    /// Takes what came since the last frame.
    fn hear(&mut self, ctx: &Context, here: &mut Here) {
        if !self.filled && let Some(s) = &here.known.settings {
            self.filled = true;
            // What isn't understood is as good as nothing: it's only what is chosen at first.
            self.wants = s.get(LAST).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
        }
        let news = std::mem::take(&mut *self.news.lock().unwrap_or_else(PoisonError::into_inner));
        for n in news { match n {
            News::Folder(folder) => { self.picking = false; if let Some(folder) = folder { self.problem = None; self.adding = Some(here.ask(Command::AddProject { folder })); } }
            News::Files(files) => { self.picking = false; self.attach(files); }
            News::SignIn(agent, Ok(())) => self.look(here, agent),
            News::SignIn(agent, Err(why)) => { self.looks.insert(agent, Look::Failed(format!("No terminal could be opened: {why}."))); }
        } }
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !here.first && !dropped.is_empty() { self.attach(dropped); }

        for l in self.looks.values_mut() { if let Look::Asking(id) = l && let Some(r) = taken(here, *id) { *l = match r { Ok(_) => Look::Fine, Err(p) => Look::Failed(p.to_string()) }; } }
        if let Some(r) = self.adding.and_then(|id| taken(here, id)) {
            self.adding = None;
            match r { Ok(Reply::ProjectAdded { project }) => (self.project, self.step) = (Some(project), Step::Writing), Ok(_) => {} Err(p) => self.problem = Some(format!("The folder can't be used: {p}")) }
        }
        match self.step {
            Step::Trusting(id) => match taken(here, id) {
                Some(Ok(_)) => self.start(here),
                Some(Err(p)) => (self.step, self.problem) = (Step::Writing, Some(format!("The chat didn't start: {p}"))),
                None => {}
            },
            Step::Starting(id) => match taken(here, id) {
                Some(Ok(r)) => {
                    // The user went elsewhere meanwhile, and only now comes back for another chat: then nothing jumps.
                    if let Reply::Started { chat, .. } = r && !here.just_opened { here.go(Go::Chat(chat)); }
                    (self.step, self.text, self.files, self.problem) = (Step::Writing, String::new(), vec![], None);
                }
                Some(Err(Problem::NotTrusted { .. })) => self.step = Step::Trust,
                Some(Err(p)) => (self.step, self.problem) = (Step::Writing, Some(format!("The chat didn't start: {p}"))),
                None => {}
            },
            Step::Writing | Step::Trust => {}
        }
    }
    fn attach(&mut self, files: Vec<PathBuf>) { for f in files { if !self.files.contains(&f) { self.files.push(f); } } }

    fn look(&mut self, here: &Here, agent: AgentId) {
        if let Some(Look::Asking(_)) = self.looks.get(&agent) { return; }
        let id = here.ask(Command::AskAgent { agent: agent.clone() });
        self.looks.insert(agent, Look::Asking(id));
    }
    /// Asks an agent that is there and never told anything, once.
    fn look_at_new(&mut self, here: &Here, a: &AgentLine) { if a.found == Some(true) && a.abilities == Abilities::default() && !self.looks.contains_key(&a.id) { self.look(here, a.id.clone()); } }

    fn first(&mut self, ui: &mut Ui, here: &mut Here) {
        ui.set_max_width(572.0);
        let known = here.known;
        let there = known.agents.iter().any(|a| a.found == Some(true));
        ui.label(title("Pick a folder to work in"));
        ui.add_space(6.0);
        ui.label(side(if there { "These agents were found on this PC. You sign in to them with your own account." } else if known.agents.iter().any(|a| a.found.is_none()) { "Looking for agents on this PC." } else { "No agent was found on this PC. Install one, for example Claude Code or Grok Build, and look again." }));
        ui.add_space(20.0);
        for a in known.agents.iter() {
            self.look_at_new(here, a);
            let (words, sign, again) = match (self.looks.get(&a.id), a.found) {
                (Some(Look::Asking(_)), _) => ("Looking what it can do".into(), false, false),
                (Some(Look::Failed(why)), _) => (why.clone(), true, true),
                (_, Some(false)) => ("Not found on this PC".into(), false, true),
                (_, None) => ("Looking for it".into(), false, false),
                // It doesn't say so before its first chat.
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
        if let Some(a) = agent { self.look_at_new(here, a); }

        ui.label(title("New chat"));
        ui.add_space(16.0);
        let busy = matches!(self.step, Step::Trusting(_) | Step::Starting(_));
        let r = ui.add_enabled_ui(!busy, |ui| Input { id: Id::new("first message"), hint: "What should it do?", lines: 5, enter_ends: true }.show(ui, &mut self.text)).inner;
        if here.just_opened { r.text.request_focus(); }
        let mut gone = None;
        for (n, f) in self.files.iter().enumerate() {
            ui.add_space(8.0);
            ui.push_id(("file", n), |ui| across(ui, |ui| {
                ui.label(text(f.file_name().map_or_else(|| f.display().to_string(), |f| f.to_string_lossy().into_owned()))).on_hover_text(text(f.display().to_string()));
                if link(ui, "Remove", false).clicked() { gone = Some(n); }
            }));
        }
        if let Some(n) = gone.filter(|_| !busy) { self.files.remove(n); }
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
            if choice(ui, "agent", &agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), &mut n).changed() { (self.wants.agent, self.filled) = (Some(agents[n].id.clone()), true); }
            if self.options(ui, a) { self.filled = true; }
        }).inner);
        ui.add_space(14.0);

        if let Some(a) = agent {
            match self.looks.get(&a.id) {
                Some(Look::Asking(_)) => { ui.label(side(format!("Looking what {} can do. You can start already.", a.name))); ui.add_space(12.0); }
                Some(Look::Failed(why)) => {
                    let mut buttons = vec![(Kind::Normal, "Look again")];
                    if sign_in(a).is_some() { buttons.insert(0, (Kind::Normal, "Sign in")); }
                    let clicked = notice(ui, &format!("{}: {why}", a.name), &buttons).map(|n| buttons[n].1);
                    ui.add_space(12.0);
                    match clicked { Some("Sign in") => self.sign_in(ui.ctx(), here, a), Some(_) => self.look(here, a.id.clone()), None => {} }
                }
                _ => {}
            }
            let model = self.wants.with.get(&a.id).and_then(|w| w.model.as_deref());
            if a.abilities.by_key == Some(true) { ui.label(side(format!("{} is paid per use, with a key.", a.name))); ui.add_space(12.0); }
            else if model.is_some_and(|m| a.abilities.costs_extra(m) == Some(true)) { ui.label(side("This model is paid on top of your plan.")); ui.add_space(12.0); }
        } else if notice(ui, "No agent was found on this PC. Install one, for example Claude Code or Grok Build, or add another one in the settings.", &[(Kind::Normal, "Settings")]).is_some() { here.go(Go::Page(Page::Settings)); }
        if agent.is_none() { ui.add_space(12.0); }
        if let Some(why) = &self.problem { notice(ui, why, &[]); ui.add_space(12.0); }

        if let (Step::Trust, Some(p)) = (&self.step, projects.iter().find(|p| Some(p.id) == self.project)) {
            match notice(ui, &format!("Do you trust the folder {}? An agent can run what is set up in it, such as its scripts. This is asked once for each folder.", p.folder.display()), &[(Kind::Normal, "No"), (Kind::Main, "Trust and start")]) {
                Some(0) => self.step = Step::Writing,
                Some(_) => self.step = Step::Trusting(here.ask(Command::TrustFolder { folder: p.folder.clone() })),
                None => {}
            }
            return;
        }
        let start = ui.horizontal(|ui| {
            let start = button(ui, Kind::Main, if busy { "Starting" } else { "Start" }).clicked();
            if button(ui, Kind::Normal, "Add file").clicked() && !busy { self.pick(ui.ctx(), here, true); }
            start
        }).inner;
        if (start || r.enter) && !busy {
            if self.text.trim().is_empty() && self.files.is_empty() { r.text.request_focus(); }
            else if let (Some(p), Some(_)) = (projects.iter().find(|p| Some(p.id) == self.project), agent) { self.problem = None; if p.trusted { self.start(here); } else { self.step = Step::Trust; } }
            else if projects.is_empty() { self.pick(ui.ctx(), here, false); }
        }
    }

    /// Model, permissions and effort: only what the agent has. `true`: something was chosen.
    fn options(&mut self, ui: &mut Ui, a: &AgentLine) -> bool {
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
            let all: Vec<_> = [Permissions::Auto, Permissions::EditsOk, Permissions::AskFirst, Permissions::PlanOnly].into_iter().filter(|p| can.permissions.contains(p)).collect();
            let mut n = all.iter().position(|p| *p == permissions(can, self.wants.permissions)).unwrap_or(0);
            if choice(ui, "permissions", &all.iter().map(|p| match p { Permissions::Auto => "Auto", Permissions::EditsOk => "Edits ok", Permissions::AskFirst => "Ask first", Permissions::PlanOnly => "Plan only" }).collect::<Vec<_>>(), &mut n).changed() { self.wants.permissions = all[n]; changed = true; }
        }
        let efforts = efforts(can, with);
        if !efforts.is_empty() {
            let names: Vec<_> = std::iter::once("Default effort".to_owned()).chain(efforts.iter().map(|e| effort_word(e))).collect();
            let mut n = with.effort.as_ref().and_then(|e| efforts.iter().position(|x| x == e)).map_or(0, |n| n + 1);
            if choice(ui, "effort", &names.iter().map(String::as_str).collect::<Vec<_>>(), &mut n).changed() { with.effort = n.checked_sub(1).map(|n| efforts[n].clone()); changed = true; }
        }
        changed
    }

    fn start(&mut self, here: &Here) {
        let known = here.known;
        self.step = Step::Writing;
        let agent = self.wants.agent.as_ref().and_then(|w| known.agents.iter().find(|a| a.id == *w && a.found != Some(false))).or_else(|| known.agents.iter().find(|a| a.found != Some(false)));
        let (Some(a), Some(p)) = (agent, self.project.and_then(|p| known.projects.get(&p))) else { return };
        let (can, with) = (&a.abilities, self.wants.with.get(&a.id).cloned().unwrap_or_default());
        // Only what is offered now: a model may be gone since the last time.
        let model = model(can, &with).map(|m| m.id.clone());
        let effort = with.effort.clone().filter(|e| efforts(can, &with).contains(e));
        let attachments = self.files.iter().map(|f| Attachment::Path { path: f.to_string_lossy().into_owned() }).collect();
        let id = here.ask(Command::Start { agent: a.id.clone(), folder: p.folder.clone(), text: Some(self.text.trim().into()), attachments, model, effort, permissions: permissions(can, self.wants.permissions), folders: vec![] });
        self.step = Step::Starting(id);
        self.wants.agent = Some(a.id.clone());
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
        self.picking = self.beside(ctx, move || pollster::block_on(picked));
    }
    fn sign_in(&mut self, ctx: &Context, here: &Here, a: &AgentLine) {
        let Some(args) = sign_in(a) else { return };
        if matches!(here.engine, Engine::Played(_)) { return; }
        let (agent, program) = (a.id.clone(), a.program.to_string_lossy().into_owned());
        self.beside(ctx, move || News::SignIn(agent, in_a_terminal(&program, args)));
    }
    fn beside(&mut self, ctx: &Context, does: impl FnOnce() -> News + Send + 'static) -> bool {
        let (news, ctx) = (self.news.clone(), ctx.clone());
        let r = std::thread::Builder::new().name("pick".into()).spawn(move || { let n = does(); news.lock().unwrap_or_else(PoisonError::into_inner).push(n); ctx.request_repaint(); });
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
/// Never more than was chosen: when the agent doesn't have it, it asks first.
fn permissions(can: &Abilities, wanted: Permissions) -> Permissions { if can.permissions.contains(&wanted) { wanted } else { Permissions::AskFirst } }
fn effort_word(e: &str) -> String {
    let e = if e == "xhigh" { "extra high" } else { e };
    let mut c = e.chars();
    c.next().map_or(String::new(), |f| format!("{}{} effort", f.to_uppercase(), c.as_str()))
}

/// A line with an agent: its name, what is known of it below, and buttons on the right.
fn row(ui: &mut Ui, id: impl std::hash::Hash, name: Option<&str>, words: &str, buttons: &[&str]) -> Option<usize> {
    let mut clicked = None;
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().top(), egui::Stroke::new(1.0_f32, LINE));
    ui.add_space(12.0);
    ui.push_id(id, |ui| ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        for (n, b) in buttons.iter().enumerate().rev() { if button(ui, Kind::Small, b).clicked() { clicked = Some(n); } }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(name) = name { ui.label(text(name)); }
            ui.add(egui::Label::new(side(words)).wrap());
        });
    })));
    ui.add_space(12.0);
    clicked
}

/// How the agent's own program signs in. `None`: not known, or it has an environment of its own: without that it would be another account.
fn sign_in(a: &AgentLine) -> Option<&'static [&'static str]> {
    let name = a.program.file_stem()?.to_str()?.to_lowercase();
    match name.as_str() { _ if !a.env_names.is_empty() => None, "claude" if a.talk == Talk::Claude => Some(&["auth", "login"]), "grok" => Some(&["login"]), _ => None }
}

/// Runs it in a terminal the user sees. Comes back when that is closed, or at once where the system doesn't tell.
fn in_a_terminal(program: &str, args: &[&str]) -> Result<(), String> {
    let mut last = "there is none".to_owned();
    for mut c in terminals(program, args) {
        match c.status() { Ok(s) if s.success() || cfg!(windows) => return Ok(()), Ok(s) => last = format!("it ended with {s}"), Err(e) => last = e.to_string() }
    }
    Err(format!("{last}. Run this in one yourself: {program} {}", args.join(" ")))
}
#[cfg(windows)]
fn terminals(program: &str, args: &[&str]) -> Vec<process::Command> {
    use std::os::windows::process::CommandExt;
    const NEW_CONSOLE: u32 = 0x10;
    let mut c = process::Command::new("cmd.exe");
    // It stays open, so what went wrong can be read. With /s only the outermost quotes are taken off.
    c.raw_arg(format!("/d /s /k \"\"{program}\" {}\"", args.join(" "))).creation_flags(NEW_CONSOLE);
    vec![c]
}
#[cfg(unix)]
fn terminals(program: &str, args: &[&str]) -> Vec<process::Command> {
    let line = format!("'{}' {}", program.replace('\'', r"'\''"), args.join(" "));
    let command = |p: &str, args: &[&str]| { let mut c = process::Command::new(p); c.args(args); c };
    if cfg!(target_os = "macos") {
        let script = format!("tell application \"Terminal\" to do script \"{}\"", line.replace('\\', r"\\").replace('"', "\\\""));
        return vec![command("/usr/bin/osascript", &["-e", &script, "-e", "tell application \"Terminal\" to activate"])];
    }
    let line = format!("{line}; echo; echo 'You can close this window.'; read _");
    [("x-terminal-emulator", "-e"), ("gnome-terminal", "--"), ("konsole", "-e"), ("xfce4-terminal", "-x"), ("kitty", "--"), ("alacritty", "-e"), ("xterm", "-e")].into_iter().map(|(p, run)| command(p, &[run, "sh", "-c", &line])).collect()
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
    fn news(h: &mut Harness<World<State>>, n: News) { h.state().state.news.lock().unwrap().push(n); h.run_steps(3); }
    fn asked(h: &Harness<World<State>>) -> CommandId { match h.state().state.step { Step::Starting(id) | Step::Trusting(id) => id, _ => panic!("nothing was asked") } }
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
        assert!(matches!(told(&h)[..], [Command::TrustFolder { .. }]), "{:?}", told(&h));
        answer(asked(&h), How::Done(Reply::Ok)); h.run_steps(3);
        assert_eq!(starts(&h).len(), 1);
        // Another screen took the trust away meanwhile.
        answer(asked(&h), How::Refused(Problem::NotTrusted { folder: "x".into() })); h.run_steps(3);
        h.get_by_label_contains("Do you trust the folder");

        news(&mut h, News::Folder(Some("projects/new".into())));
        let id = h.state().state.adding.unwrap();
        answer(id, How::Refused(Problem::NotThere { what: "folder".into() })); h.run_steps(3);
        h.get_by_label_contains("there is no such folder");
    }

    #[test]
    fn the_first_start_asks_each_agent_once_and_says_what_is_wrong() {
        let mut h = world(State::default(), true, State::show);
        h.get_by_label("Ready");
        for a in Arc::make_mut(&mut h.state_mut().known.agents) { a.abilities = Abilities::default(); }
        h.run_steps(5);
        assert_eq!(told(&h), ["claude", "grok"].map(|a| Command::AskAgent { agent: a.into() }));
        let Some(Look::Asking(id)) = h.state().state.looks.get(&"grok".into()) else { panic!() };
        answer(*id, failed("Sign in first, in the agent's own program.")); h.run_steps(3);
        h.get_by_label_contains("Sign in first");
        h.get_by_label("Sign in").click(); h.run_steps(3);
        news(&mut h, News::SignIn("grok".into(), Ok(())));
        assert_eq!(told(&h).len(), 3, "it is asked again after that");
        Arc::make_mut(&mut h.state_mut().known.agents)[0].found = Some(false);
        h.state_mut().state.looks.clear(); h.run_steps(1);
        h.get_by_label("Not found on this PC");
        click(&mut h, "Add agent");
        assert_eq!(h.state().gone, [Go::Page(Page::Settings)]);
    }

    #[test]
    fn only_what_an_agent_has_is_offered_and_never_more_is_allowed() {
        let m = |id: &str, efforts: &[&str]| Model { id: id.into(), name: id.into(), efforts: efforts.iter().map(|e| e.to_string()).collect(), ..Model::default() };
        let mut can = Abilities { models: vec![m("a", &["low", "high"]), m("b", &["high", "max"])], permissions: vec![Permissions::PlanOnly], ..Abilities::default() };
        let with = |model: Option<&str>| With { model: model.map(Into::into), effort: None };
        assert_eq!((efforts(&can, &with(None)), efforts(&can, &with(Some("b"))), efforts(&can, &with(Some("gone")))), (vec!["high".to_owned()], vec!["high".into(), "max".into()], vec!["high".into()]));
        assert_eq!([Permissions::Auto, Permissions::PlanOnly].map(|p| permissions(&can, p)), [Permissions::AskFirst, Permissions::PlanOnly]);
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
        let c = format!("{:?}", terminals("my tools/claude", &["auth", "login"]));
        assert!(c.contains("my tools/claude") && c.contains("auth login"), "{c}");
    }
}
