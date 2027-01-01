//! The settings: agents, limits, this app, the table of shortcuts, and quitting. What has to do with the system itself is in `system.rs`.

use crate::{SCREEN, here::*, keys, system::{self, Login, Start}};
use egui::{Align, Id, Layout, ScrollArea, Ui, vec2};
use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};
use loaf_core::{Millis, command::*, event::Limit, ids::*, plugin::Env};
use loaf_look::*;
use loaf_view::{How, Known};
use serde_json::{Value, json};

/// The names of the settings the engine keeps for the window. `app.rs` has one more, `open`.
const TEXT_SIZE: &str = "text_size";
const SOUND: &str = "sound";
const NUMBER: &str = "number";
/// What can stand beside a chat, with the word it is kept as.
const NUMBERS: [(&str, &str); 2] = [("Time", "time"), ("Tokens", "tokens")];

fn setting<'a>(known: &'a Known, name: &str) -> Option<&'a Value> { known.settings.as_ref()?.get(name) }
/// `None`: not known yet.
pub(crate) fn text_size(known: &Known) -> Option<TextSize> {
    known.settings.as_ref()?;
    Some(setting(known, TEXT_SIZE).and_then(Value::as_str).and_then(|n| TextSize::ALL.into_iter().find(|s| s.name().eq_ignore_ascii_case(n))).unwrap_or_default())
}
/// On, until the user puts it off. `None`: not known yet.
pub(crate) fn sound(known: &Known) -> Option<bool> { known.settings.as_ref()?; Some(setting(known, SOUND).and_then(Value::as_bool).unwrap_or(true)) }
/// Beside a chat in the list stand its tokens, and not the time.
pub(crate) fn tokens(known: &Known) -> bool { setting(known, NUMBER).is_some_and(|n| n == NUMBERS[1].1) }

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    form: Option<Form>,
    /// Asked what they can do again.
    checks: Vec<(AgentId, CommandId)>,
    /// The agent that is to be removed, when the user says so once more.
    remove: Option<AgentId>,
    /// Those that were removed here, as they were.
    gone: Vec<AgentLine>,
    /// Those that are being put back.
    back: Vec<(AgentId, CommandId)>,
    public: Option<CommandId>,
    look_for: String,
    /// Something to say about an agent, until the next click there.
    note: Option<String>,
    /// Other things that were asked, to say when they are refused. With a name: that agent is being saved, and its form is gone.
    told: Vec<(CommandId, Option<String>)>,
    /// The quit whose trouble was scrolled to.
    quit: Option<CommandId>,
    /// Starting with the computer, where this program has no say in it: a picture or a test.
    made_up_login: bool,
}

/// An agent that is added or changed.
#[derive(Clone)]
struct Form { /** What stood in it at first. */ was: [String; 3], /** The one that is changed. */ old: Option<AgentLine>, /** Its short name in the public list. */ id: Option<String>, about: Vec<String>, name: String, command: String, talk: usize, env: String, wrong: Option<String>, saving: Option<CommandId>, begun: bool }

const TALKS: [(Talk, &str); 2] = [(Talk::Acp, "Speaks ACP"), (Talk::Claude, "Speaks like Claude Code")];

impl Form {
    fn new() -> Self { Self { was: Default::default(), old: None, id: None, about: vec![], name: String::new(), command: String::new(), talk: 0, env: String::new(), wrong: None, saving: None, begun: false } }
    fn of(a: &AgentLine) -> Self {
        Self { name: a.name.clone(), command: command_line(&a.program.to_string_lossy(), &a.args), talk: at(a.talk), env: a.env_names.iter().map(|n| format!("{n}=\n")).collect(), old: Some(a.clone()), ..Self::new() }.begun_with()
    }
    fn public(p: &PublicAgent, s: &AgentSetup) -> Self {
        let mut about = vec!["This comes from the public list and was written by strangers. Look at the start command before you add it: it runs on this PC.".into()];
        about.push(match &p.gets { Gets::AtStart { with } => format!("The first start downloads it. {} has to be installed for that.", one_line(with, 40)), Gets::ByHand => "Install it first. What its program is called is a guess.".into() });
        if let Some(page) = &p.page { about.push(format!("Read about it: {}", one_line(page, 200))); }
        Self { id: Some(p.id.clone()), about, name: one_line(&p.name, 80), command: command_line(&s.program.to_string_lossy(), &s.args), talk: at(s.talk), env: s.env.0.iter().map(|(n, v)| format!("{n}={v}\n")).collect(), ..Self::new() }.begun_with()
    }
    /// The agent it changes was removed meanwhile, on another screen.
    fn lost(&self, agents: &[AgentLine]) -> bool { self.old.as_ref().is_some_and(|o| agents.iter().all(|a| a.id != o.id)) }
    fn typed(&self) -> [String; 3] { [self.name.clone(), self.command.clone(), self.env.clone()] }
    fn begun_with(mut self) -> Self { self.was = self.typed(); self }
    /// With the variables that keep their value.
    fn setup(&self, agents: &[AgentLine]) -> Result<(AgentSetup, Vec<String>), String> {
        let name = self.name.trim();
        if name.is_empty() { return Err("Give it a name.".into()); }
        let mut words = words(&self.command)?;
        if words.is_empty() { return Err("Write the command that starts it.".into()); }
        let program = words.remove(0).into();
        let (mut env, mut keep) = (Env::default(), Vec::<String>::new());
        // Also one that got there after the form was opened: its value would be taken away unseen.
        let has = |n: &str| self.old.as_ref().is_some_and(|o| std::iter::once(o).chain(agents.iter().filter(|a| a.id == o.id)).any(|a| a.env_names.iter().any(|e| e == n)));
        for l in self.env.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (n, v) = l.split_once('=').map(|(n, v)| (n.trim(), v)).filter(|(n, _)| !n.is_empty()).ok_or("Write each variable as NAME=value, on a line of its own.")?;
            // Of two lines with one name the last one counts.
            keep.retain(|k| k != n);
            env.0.remove(n);
            if !v.is_empty() || self.old.is_none() { env.0.insert(n.into(), v.into()); continue; }
            // A slip in its name would take the old value away unseen.
            if !has(n) { return Err(format!("{n} has no value to keep. Write one behind the =, or take its line away.")); }
            if self.lost(agents) { return Err(format!("Type the value of {n} again, as it was removed with the agent. Or take its line away.")); }
            keep.push(n.into());
        }
        let id = match &self.old { Some(o) => o.id.clone(), None => free_id(self.id.as_deref().unwrap_or(name), agents) };
        Ok((AgentSetup { id, name: name.into(), talk: TALKS[self.talk].0, program, args: words, env }, keep))
    }
}

fn at(talk: Talk) -> usize { TALKS.iter().position(|t| t.0 == talk).unwrap_or(0) }

/// A short name the engine takes, that no agent has yet.
fn free_id(name: &str, agents: &[AgentLine]) -> AgentId {
    let short: String = name.to_lowercase().chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '-' }).take(60).collect();
    let short = match short.trim_matches('-') { "" => "agent", s => s };
    let free = |id: &String| agents.iter().all(|a| a.id.0 != *id);
    AgentId(std::iter::once(short.to_owned()).chain((2..).map(|n| format!("{short}-{n}"))).find(free).unwrap_or_default())
}

/// The words of a start command. Between `"` a space belongs to the word, and `""` is one `"`. A `\` is only itself, as in folders on Windows.
fn words(line: &str) -> Result<Vec<String>, String> {
    let (mut all, mut word, mut inside) = (vec![], None::<String>, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if inside && chars.peek() == Some(&'"') => { chars.next(); word.get_or_insert_default().push('"'); }
            '"' => { inside = !inside; word.get_or_insert_default(); }
            c if c.is_whitespace() && !inside => all.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    if inside { return Err("A \" in the start command has no second one.".into()); }
    all.extend(word);
    Ok(all)
}
fn command_line(program: &str, args: &[String]) -> String {
    let one = |w: &str| if w.is_empty() || w.contains(|c: char| c.is_whitespace() || c == '"') { format!("\"{}\"", w.replace('"', "\"\"")) } else { w.to_owned() };
    std::iter::once(program).chain(args.iter().map(String::as_str)).map(one).collect::<Vec<_>>().join(" ")
}

/// Words of a stranger: on one line, and not endless.
fn one_line(s: &str, most: usize) -> String {
    let mut out: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).take(most + 1).collect();
    if out.chars().count() > most { out.pop(); out.push('…'); }
    out
}

/// What came of something that was asked with [`Here::ask`].
fn answer(here: &Here, id: CommandId) -> Option<Result<Reply, String>> {
    match &here.known.asked.get(&id)?.how {
        How::OnItsWay | How::Saved(_) => None,
        How::Done(r) => Some(Ok(r.clone())),
        How::Refused(p) => Some(Err(sentence(&p.to_string()))),
        How::NoAnswer => Some(Err("The engine didn't answer. It may be done all the same.".into())),
    }
}
fn sentence(s: &str) -> String {
    let mut c = s.trim().chars();
    let s = c.next().map_or(String::new(), |f| f.to_uppercase().chain(c).collect());
    if s.ends_with(['.', '?', '!']) { s } else { s + "." }
}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        self.answers(here);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.add_space(EDGES);
            column(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(title("Settings"));
                self.agents(ui, here);
                limits(ui, here);
                self.app(ui, here);
                heading(ui, "Shortcuts");
                for s in keys::ALL { line(ui, s.words, |ui| { ui.label(text(s.words)); }, |ui| { ui.label(side(ui.ctx().format_shortcut(&s.keys))); }); }
                quit(ui, here, &mut self.quit);
            });
            ui.add_space(EDGES);
        });
    }

    fn answers(&mut self, here: &Here) {
        if let Some(f) = &mut self.form && let Some(id) = f.saving && let Some(a) = answer(here, id) {
            here.forget(id);
            f.saving = None;
            match a {
                Ok(r) => {
                    self.note = saved(&f.name, r);
                    self.form = None;
                }
                Err(why) => f.wrong = Some(why),
            }
        }
        let note = &mut self.note;
        self.checks.retain(|(agent, id)| {
            let Some(a) = answer(here, *id) else { return true };
            here.forget(*id);
            let name = here.known.agents.iter().find(|a| a.id == *agent).map_or(&agent.0, |a| &a.name);
            say(note, match a { Ok(_) => format!("{name} answers."), Err(why) => format!("{name}: {why}") });
            false
        });
        self.back.retain(|(agent, id)| {
            let Some(a) = answer(here, *id) else { return true };
            here.forget(*id);
            let name = offered(&self.gone, agent).map_or_else(|| agent.0.clone(), |a| a.name);
            if let Some(w) = match a { Ok(r) => saved(&name, r), Err(why) => Some(format!("{name}: {why}")) } { say(note, w); }
            false
        });
        // Not known at all: the view has it only in its next picture.
        self.told.retain(|(id, name)| {
            let Some(a) = answer(here, *id) else { return true };
            here.forget(*id);
            let words = match (a, name) { (Ok(r), Some(name)) => saved(name, r), (Ok(_), None) => None, (Err(why), Some(name)) => Some(format!("{}: {why}", name.trim())), (Err(why), None) => Some(why) };
            if let Some(w) = words { say(note, w); }
            false
        });
    }

    /// Another form in the place of this one, or none. One with something typed in it stays, and says so.
    fn put(&mut self, new: Option<Form>) {
        if let Some(f) = &mut self.form {
            if f.saving.is_none() && new.is_some() && f.typed() != f.was { f.wrong = Some("Save this first, or cancel it.".into()); f.begun = false; return; }
            // What it comes to is still told: it may be saved.
            if let Some(id) = f.saving { self.told.push((id, Some(f.name.clone()))); }
        }
        (self.form, self.remove, self.note) = (new, None, None);
    }

    fn agents(&mut self, ui: &mut Ui, here: &Here) {
        heading(ui, "Agents");
        if let Some(n) = &self.note {
            if notice(ui, n, &[(Kind::Small, "OK")]).is_some() { self.note = None; }
            ui.add_space(12.0);
        }
        for a in here.known.agents.iter() {
            let open = self.form.as_ref().is_some_and(|f| f.old.as_ref().is_some_and(|o| o.id == a.id));
            let asked = self.checks.iter().any(|c| c.0 == a.id);
            let clicked = line(ui, &a.id.0, |ui| {
                ui.label(text(&a.name));
                ui.label(side(if asked { "Asking it what it can do".into() } else { about(a) }));
            }, |ui| !open && button(ui, Kind::Small, "Change").clicked());
            if clicked { self.put(Some(Form::of(a))); }
            if !open { continue; }
            self.form(ui, here);
            // Saved or put away in this frame.
            if self.form.is_none() { continue; }
            if self.remove.as_ref() == Some(&a.id) {
                match notice(ui, "Remove this agent? Its chats stay, but can't go on without it.", &[(Kind::Normal, "Remove"), (Kind::Main, "Keep")]) {
                    Some(0) => { self.put(None); self.gone.retain(|g| g.id != a.id); self.gone.push(a.clone()); self.told.push((here.ask(Command::RemoveAgent { agent: a.id.clone() }), None)); }
                    Some(_) => self.remove = None,
                    None => {}
                }
            } else {
                across(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 20.0;
                    if !asked && link(ui, "Ask it what it can do", false).on_hover_text(text("Starts it once, without a message, so it costs nothing")).clicked() { self.checks.push((a.id.clone(), here.ask(Command::AskAgent { agent: a.id.clone() }))); }
                    if link(ui, if a.tested { "Mark as not tested" } else { "Mark as tested" }, false).clicked() { self.told.push((here.ask(Command::SetTested { agent: a.id.clone(), tested: !a.tested }), None)); }
                    if link(ui, "Remove", false).clicked() { self.remove = Some(a.id.clone()); }
                });
            }
            ui.add_space(12.0);
        }
        self.gone(ui, here);
        // One that lost its agent has no line to stand under. What was typed stays.
        if self.form.as_ref().is_some_and(|f| f.old.is_none() || f.lost(&here.known.agents)) { rule(ui); self.form(ui, here); return; }
        let add = line(ui, "add", |ui| { ui.label(side("Any agent that speaks ACP can be added with its name and start command.")); }, |ui| {
            // From the right.
            let own = button(ui, Kind::Small, "Add agent").clicked();
            (own, button(ui, Kind::Small, if self.public.is_some() { "Close the list" } else { "Public list" }).clicked())
        });
        if add.0 { self.put(Some(Form::new())); }
        if add.1 {
            self.note = None;
            match self.public.take() { Some(id) => here.forget(id), None => self.public = Some(here.ask(Command::PublicAgents)) }
        }
        self.public(ui, here);
    }

    /// Those that were removed here, and those the app knows by itself, also when they were removed long ago. Under their old short name, so their chats go on.
    fn gone(&mut self, ui: &mut Ui, here: &Here) {
        // Not known yet isn't removed.
        if !here.known.told { return; }
        let mut all = self.gone.clone();
        all.extend(AgentSetup::known().into_iter().filter(|k| self.gone.iter().all(|g| g.id != k.id)).map(as_line));
        for a in all.iter().filter(|g| here.known.agents.iter().all(|a| a.id != g.id)) {
            // Its form is open below.
            if self.form.as_ref().is_some_and(|f| f.old.as_ref().is_some_and(|o| o.id == a.id)) { continue; }
            let asked = self.back.iter().any(|b| b.0 == a.id);
            let clicked = line(ui, ("gone", &a.id.0), |ui| {
                ui.label(text(&a.name));
                ui.label(side(if asked { "Starting it once to ask what it can do" } else { "Removed. Its chats can go on when it is back." }));
            }, |ui| !asked && button(ui, Kind::Small, "Put back").clicked());
            if !clicked { continue; }
            // The values of its variables went with it, so they have to be typed again.
            if !a.env_names.is_empty() { self.put(Some(Form::of(a))); continue; }
            self.note = None;
            let agent = AgentSetup { id: a.id.clone(), name: a.name.clone(), talk: a.talk, program: a.program.clone(), args: a.args.clone(), env: Env::default() };
            self.back.push((a.id.clone(), here.ask(Command::AddAgent { agent, change: false, keep: vec![] })));
        }
    }

    fn public(&mut self, ui: &mut Ui, here: &Here) {
        let Some(id) = self.public else { return };
        let Some(asked) = here.known.asked.get(&id).filter(|a| matches!(a.how, How::Done(Reply::PublicAgents { .. }))) else {
            match answer(here, id) {
                None => { ui.label(side("Fetching the list from the internet")); }
                Some(a) => { here.forget(id); self.public = None; self.note = Some(a.err().unwrap_or_else(|| "The list couldn't be read.".into())); }
            }
            return;
        };
        let How::Done(Reply::PublicAgents { agents }) = &asked.how else { return };
        Input { id: Id::new("look for a public agent"), hint: "Look for an agent", lines: 0, enter_ends: true }.show(ui, &mut self.look_for);
        ui.add_space(12.0);
        let wanted = self.look_for.trim().to_lowercase();
        let mut any = false;
        for (n, p) in agents.iter().enumerate().filter(|(_, p)| wanted.is_empty() || p.name.to_lowercase().contains(&wanted) || p.about.to_lowercase().contains(&wanted)) {
            any = true;
            let clicked = line(ui, ("public", n), |ui| {
                ui.label(text(one_line(&p.name, 80)));
                if !p.about.is_empty() { ui.label(side(one_line(&p.about, 200))); }
            }, |ui| if p.setup.is_some() { button(ui, Kind::Small, "Look at it").clicked() } else { ui.label(side("Not for this system")); false });
            if clicked && let Some(s) = &p.setup { self.put(Some(Form::public(p, s))); }
        }
        if !any { ui.label(side("No agent in the list is called that.")); }
    }

    fn form(&mut self, ui: &mut Ui, here: &Here) {
        let Some(f) = &mut self.form else { return };
        let mut close = false;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            for a in &f.about { ui.label(side(a)); }
            let lost = f.lost(&here.known.agents);
            if lost { ui.label(side("This agent was removed. When you save it, it is added again.")); }
            let saving = f.saving.is_some();
            ui.add_enabled_ui(!saving, |ui| {
                let name = Input { id: Id::new("agent name"), hint: "Name", lines: 0, enter_ends: true }.show(ui, &mut f.name);
                if !std::mem::replace(&mut f.begun, true) { name.text.request_focus(); name.text.scroll_to_me(None); }
                Input { id: Id::new("agent command"), hint: "Start command, for example: opencode acp", lines: 0, enter_ends: true }.show(ui, &mut f.command);
                Input { id: Id::new("agent env"), hint: "Variables it needs, one NAME=value on each line", lines: 2, enter_ends: false }.show(ui, &mut f.env);
                if !lost && f.old.as_ref().is_some_and(|o| !o.env_names.is_empty()) { ui.label(side("Values are never shown. A line without one, like NAME=, keeps the value it has. Without its line a variable is taken away.")); }
                choice(ui, "talk", &TALKS.map(|t| t.1), &mut f.talk);
            });
            if let Some(w) = &f.wrong { ui.add(egui::Label::new(text(w)).wrap()); }
            across(ui, |ui| {
                if saving { ui.label(side("Starting it once to ask what it can do. A download can take a few minutes.")); }
                else if button(ui, Kind::Main, "Save").clicked() {
                    match f.setup(&here.known.agents) {
                        Ok((agent, keep)) => { f.wrong = None; f.saving = Some(here.ask(Command::AddAgent { agent, change: f.old.is_some() && !lost, keep })); }
                        Err(why) => f.wrong = Some(why),
                    }
                }
                close = button(ui, Kind::Normal, if saving { "Close" } else { "Cancel" }).clicked();
            });
            ui.add_space(2.0);
        });
        if close { self.put(None); }
    }

    fn app(&mut self, ui: &mut Ui, here: &Here) {
        heading(ui, "This app");
        let keep = |name: &str, value: Value| { here.tell(Command::KeepSetting { screen: SCREEN.into(), name: name.into(), value: Some(value) }); };
        // What isn't known isn't shown as if it were, and isn't written over.
        let not_known = |ui: &mut Ui| { ui.label(side("Not known yet")); };
        line(ui, "text size", |ui| { ui.label(text("Text size")); }, |ui| {
            let Some(size) = text_size(here.known) else { return not_known(ui) };
            let mut n = TextSize::ALL.iter().position(|s| *s == size).unwrap_or(1);
            if choice(ui, "text size", &TextSize::ALL.map(TextSize::name), &mut n).changed() { keep(TEXT_SIZE, json!(TextSize::ALL[n].name().to_lowercase())); }
        });
        line(ui, "sound", |ui| { ui.label(text("Soft sound when a chat needs you or finishes")); }, |ui| {
            if sound(here.known).is_none() { return not_known(ui); }
            if let Some(on) = on_off(ui, "sound", sound(here.known).unwrap_or(true)) { keep(SOUND, json!(on)); if on { system::sample(); } }
        });
        let login = system::at_login();
        line(ui, "login", |ui| {
            ui.label(text("Start with the computer"));
            if let Some(Login::Trouble(why)) = &login { ui.label(side(sentence(why))); }
        }, |ui| {
            let now = match &login { None => self.made_up_login, Some(Login::Is(on)) => *on, Some(Login::Trouble(_)) => { if button(ui, Kind::Small, "Look again").clicked() { system::login(Start::Look); } return } Some(Login::NotKnown) => return not_known(ui) };
            if let Some(on) = on_off(ui, "login", now) { self.made_up_login = on; system::login(Start::Set(on)); }
        });
        line(ui, "number", |ui| { ui.label(text("Number beside each chat")); }, |ui| {
            if here.known.settings.is_none() { return not_known(ui); }
            let mut n = usize::from(tokens(here.known));
            if choice(ui, "number", &NUMBERS.map(|n| n.0), &mut n).changed() { keep(NUMBER, json!(NUMBERS[n].1)); }
        });
    }
}

fn as_line(a: AgentSetup) -> AgentLine { AgentLine { id: a.id, name: a.name, talk: a.talk, program: a.program, args: a.args, env_names: a.env.0.into_keys().collect(), found: None, signed_in: None, tested: false, abilities: Default::default(), limits: vec![] } }
/// An agent that isn't in the list, as it would be put back.
fn offered(gone: &[AgentLine], id: &AgentId) -> Option<AgentLine> { gone.iter().find(|g| g.id == *id).cloned().or_else(|| AgentSetup::known().into_iter().find(|k| k.id == *id).map(as_line)) }

fn saved(name: &str, r: Reply) -> Option<String> { if let Reply::AgentAdded { note: Some(n), .. } = r { Some(format!("{} is saved. Before it can work: {}", name.trim(), sentence(&n))) } else { None } }
/// Beside what is said already.
fn say(note: &mut Option<String>, more: String) { *note = Some(match note.take() { Some(n) => format!("{n}\n{more}"), None => more }); }

fn about(a: &AgentLine) -> String {
    if a.found == Some(false) { return format!("Its program isn't on this PC: {}", a.program.display()); }
    let tested = if a.tested { "Tested with real chats" } else { "Not tested yet" };
    match &a.abilities.version { Some(v) => format!("{tested}, version {}", one_line(v, 40)), None => tested.into() }
}

fn on_off(ui: &mut Ui, id: &str, now: bool) -> Option<bool> {
    let mut n = usize::from(!now);
    choice(ui, id, &["On", "Off"], &mut n).changed().then_some(n == 0)
}

fn limits(ui: &mut Ui, here: &Here) {
    heading(ui, "Limits");
    let all = here.known.limits(here.now);
    if all.is_empty() { rule(ui); ui.label(side("Known after the first chat with an agent that has limits.")); ui.add_space(12.0); }
    let zone = TimeZone::system();
    for (n, (a, l)) in all.into_iter().enumerate() {
        line(ui, ("limit", n), |ui| {
            ui.label(text(format!("{}, {}", a.name, window(l))));
            if let Some(again) = l.resets_at.and_then(|at| again(at, here.now, &zone)) { ui.label(side(again)); }
        }, |ui| {
            // In a narrow window the words need the room.
            let wide = (ui.available_width() * 0.3).min(200.0);
            ui.spacing_mut().item_spacing.x = GAP;
            // As wide for each, so the bars stand below each other.
            ui.allocate_ui_with_layout(vec2(38.0, NORMAL * LINES), Layout::right_to_left(Align::Center), |ui| { ui.set_min_width(38.0); ui.label(text(format!("{:.0}%", l.used_percent))); });
            bar(ui, wide, l.used_percent as f32 / 100.0, SIDE);
        });
    }
}

fn window(l: &Limit) -> String { match l.window.as_str() { "five_hour" => "5 hours".into(), w => one_line(&w.replace('_', " "), 40) } }

/// When a limit starts again, in the time of this place.
fn again(at: Millis, now: Millis, zone: &TimeZone) -> Option<String> {
    let there = |t: Millis| -> Option<ZonedDateTime> { Some(Timestamp::from_millisecond(i64::try_from(t).ok()?).ok()?.to_zoned_datetime(zone.clone())) };
    let (at, now) = (there(at)?, there(now)?);
    let days = (at.date() - now.date()).get_days();
    Some(format!("Starts again {}", match days { 0 => at.strftime("at %H:%M"), 1..=6 => at.strftime("on %A at %H:%M"), _ => at.strftime("on %-d %B") }))
}

/// Why the quit that was asked doesn't come.
pub(crate) fn quit_trouble(known: &Known) -> Option<(CommandId, String)> {
    let (id, stop_chats, a) = system::quitting(known)?;
    let why = match &a.how { How::Refused(p) => Some(sentence(&p.to_string())), How::NoAnswer => Some("The engine doesn't answer.".into()), _ if stop_chats && !matches!(known.link, loaf_view::Link::On { .. }) => Some("The engine isn't there, so no chat can be stopped yet.".into()), _ => None };
    Some((id, why?))
}
/// It says so, with what can be done.
pub(crate) fn quit_notice(ui: &mut Ui, here: &Here) {
    let Some((id, why)) = quit_trouble(here.known) else { return };
    match notice(ui, &format!("{why} You can close the window; chats that work may go on."), &[(Kind::Normal, "Close it"), (Kind::Main, "Stay")]) {
        Some(0) => system::leave(ui.ctx()),
        Some(_) => here.forget(id),
        None => {}
    }
}

/// `seen`: the quit whose trouble was scrolled to, as it can come from the tray.
fn quit(ui: &mut Ui, here: &mut Here, seen: &mut Option<CommandId>) {
    heading(ui, "Quit");
    if let Some((id, _)) = quit_trouble(here.known) {
        let r = ui.scope(|ui| quit_notice(ui, here)).response;
        if seen.replace(id) != Some(id) { r.scroll_to_me(Some(Align::Center)); }
        return;
    }
    if let Some((_, stop_chats, _)) = system::quitting(here.known) {
        rule(ui);
        ui.label(side(if stop_chats { "Stopping the chats, then it quits" } else { "Quitting" }));
        return;
    }
    for (words, more, button_words, stop_chats) in [("Quit", "Chats that are working go on.", "Quit", false), ("Quit and stop all chats", "You can continue them later.", "Quit and stop", true)] {
        if line(ui, words, |ui| { ui.label(text(words)); ui.label(side(more)); }, |ui| button(ui, Kind::Small, button_words).clicked()) { here.go(Go::Quit { stop_chats }); }
    }
}

// Parts

fn heading(ui: &mut Ui, words: &str) { ui.add_space(26.0); ui.label(strong(words)); ui.add_space(8.0); }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene;
    use egui::{Key, Modifiers, accesskit::Role};
    use egui_kittest::kittest::Queryable;
    use std::{cell::RefCell, sync::Arc};

    struct World { state: State, known: Known, engine: Engine, gone: Vec<Go>, set_up: bool }
    impl World {
        fn draw(&mut self, ctx: &egui::Context) {
            if !std::mem::replace(&mut self.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
            let mut here = Here { known: &self.known, engine: &self.engine, now: scene::NOW, first: false, page: Page::Settings, just_opened: false, open: None, place: None, arrived: false, go: vec![] };
            egui::CentralPanel::default().frame(egui::Frame::new().fill(BACK)).show(ctx, |ui| self.state.show(ui, &mut here));
            self.gone.append(&mut here.go);
        }
    }
    type Harness = egui_kittest::Harness<'static, World>;

    /// Only this page. So high that all of it is seen.
    fn harness(known: Known, high: f32) -> Harness {
        let w = World { state: State::default(), known, engine: Engine::Played(RefCell::default()), gone: vec![], set_up: false };
        let mut h = Harness::builder().with_size(vec2(900.0, high)).with_step_dt(0.1).build_state(|ctx, w: &mut World| w.draw(ctx), w);
        h.run_steps(4);
        h
    }
    fn page() -> Harness { harness(scene::known(false), 1800.0) }
    fn told(h: &Harness) -> Vec<Command> { match &h.state().engine { Engine::Played(t) => t.borrow().clone(), Engine::Real(_) => vec![] } }
    fn click(h: &mut Harness, words: &str) { h.get_by_role_and_label(Role::Button, words).click(); h.run_steps(3); }
    fn change(h: &mut Harness, n: usize) { h.get_all_by_role_and_label(Role::Button, "Change").nth(n).unwrap().click(); h.run_steps(3); }
    fn says(h: &Harness, words: &str) -> bool { h.query_by_label_contains(words).is_some() }
    fn write(h: &mut Harness, id: &str, words: &str) {
        h.ctx.memory_mut(|m| m.request_focus(Id::new(id)));
        h.run_steps(1);
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.event(egui::Event::Text(words.into()));
        h.run_steps(2);
    }
    /// The engine's answer to what was asked under this id.
    fn answers(h: &mut Harness, id: CommandId, how: How) {
        let mut known = h.state().known.clone();
        let made_up = known.ask_made_up(Command::Agents, how);
        let a = Arc::make_mut(&mut known.asked).remove(&made_up).unwrap();
        Arc::make_mut(&mut known.asked).insert(id, a);
        h.state_mut().known = known;
        h.run_steps(3);
        // As the view does when the page took it.
        Arc::make_mut(&mut h.state_mut().known.asked).remove(&id);
    }
    fn refuses(h: &mut Harness, id: CommandId) { answers(h, id, How::Refused(Problem::Failed { text: "no luck".into() })); }
    fn saving(h: &Harness) -> CommandId { h.state().state.form.as_ref().unwrap().saving.expect("it isn't being saved") }
    /// For a look at it: `LOAF_PICTURES` names the folder.
    fn picture(h: &mut Harness, name: &str, width: u32, height: u32, size: TextSize) {
        let Some(to) = std::env::var_os("LOAF_PICTURES") else { return };
        let ctx = egui::Context::default();
        loaf_look::apply(&ctx);
        size.set(&ctx);
        crate::shot::save(&crate::shot::Shot { width, height, ..Default::default() }, &ctx, &std::path::Path::new(&to).join(format!("{name}.png")), |ctx| h.state_mut().draw(ctx)).unwrap();
    }

    #[test]
    fn an_agent_is_added_and_a_refusal_leaves_what_was_typed() {
        let mut h = page();
        click(&mut h, "Add agent");
        click(&mut h, "Save");
        assert!(says(&h, "Give it a name.") && told(&h).is_empty());
        write(&mut h, "agent name", "Mine");
        write(&mut h, "agent command", "mine acp");
        write(&mut h, "agent env", "KEY=1");
        picture(&mut h, "form", 900, 700, TextSize::Normal);
        click(&mut h, "Save");
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { agent, change: false, .. }) if agent.id.0 == "mine" && agent.args == ["acp"] && agent.env.0["KEY"] == "1"), "{:?}", told(&h));
        let id = saving(&h);
        refuses(&mut h, id);
        assert!(says(&h, "No luck.") && h.state().state.form.as_ref().unwrap().name == "Mine");
        click(&mut h, "Save");
        let id = saving(&h);
        answers(&mut h, id, How::Done(Reply::AgentAdded { agent: "mine".into(), note: Some("sign in".into()) }));
        assert!(says(&h, "Mine is saved. Before it can work: Sign in.") && h.state().state.form.is_none());
        click(&mut h, "OK");
        assert!(!says(&h, "is saved"));
    }

    #[test]
    fn a_form_never_goes_away_unsaid() {
        let mut h = page();
        change(&mut h, 0);
        // Nothing typed yet: on to another one.
        change(&mut h, 0);
        assert_eq!(h.state().state.form.as_ref().unwrap().name, "Grok");
        write(&mut h, "agent name", "Grok 2");
        change(&mut h, 0);
        assert!(says(&h, "Save this first, or cancel it.") && h.state().state.form.as_ref().unwrap().name == "Grok 2");
        click(&mut h, "Save");
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { change: true, .. })));
        let id = saving(&h);
        change(&mut h, 0);
        assert_eq!(h.state().state.form.as_ref().unwrap().name, "Claude");
        refuses(&mut h, id);
        assert!(says(&h, "Grok 2: No luck."));
    }

    #[test]
    fn a_form_whose_agent_is_removed_elsewhere_is_still_there() {
        let mut h = page();
        change(&mut h, 1);
        write(&mut h, "agent name", "Grok 2");
        Arc::make_mut(&mut h.state_mut().known.agents).retain(|a| a.id.0 != "grok");
        h.run_steps(3);
        assert!(says(&h, "This agent was removed."));
        change(&mut h, 0);
        assert!(says(&h, "Save this first, or cancel it."));
        click(&mut h, "Save");
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { agent, change: false, .. }) if agent.id.0 == "grok" && agent.name == "Grok 2"), "{:?}", told(&h));
        let id = saving(&h);
        refuses(&mut h, id);
        click(&mut h, "Cancel");
        change(&mut h, 0);
        assert_eq!(h.state().state.form.as_ref().unwrap().name, "Claude");
    }

    #[test]
    fn an_agent_is_removed_when_the_user_says_so_twice() {
        let mut h = page();
        change(&mut h, 1);
        click(&mut h, "Remove");
        click(&mut h, "Keep");
        assert!(told(&h).is_empty());
        click(&mut h, "Remove");
        click(&mut h, "Remove");
        assert_eq!(told(&h), [Command::RemoveAgent { agent: "grok".into() }]);
        // The view hasn't told it in some frames: its answer still counts.
        let id = h.state().state.told[0].0;
        refuses(&mut h, id);
        assert!(says(&h, "No luck."));
    }

    fn gone(h: &mut Harness, id: &str) { Arc::make_mut(&mut h.state_mut().known.agents).retain(|a| a.id.0 != id); h.run_steps(3); }

    #[test]
    fn a_removed_agent_is_put_back_as_it_was() {
        let mut h = page();
        assert!(h.query_by_label("Put back").is_none());
        let was = h.state().known.agents[1].clone();
        change(&mut h, 1); click(&mut h, "Remove"); click(&mut h, "Remove");
        assert!(h.query_by_label("Put back").is_none(), "it is still there");
        gone(&mut h, "grok");
        picture(&mut h, "gone", 900, 700, TextSize::Normal);
        picture(&mut h, "gone-narrow", 330, 700, TextSize::Normal);
        click(&mut h, "Put back");
        // As it was here, and not as the app would begin with it.
        let agent = AgentSetup { id: was.id, name: was.name, talk: was.talk, program: was.program, args: was.args, env: Env::default() };
        assert_eq!(told(&h).last(), Some(&Command::AddAgent { agent, change: false, keep: vec![] }));
        assert!(h.query_by_label("Put back").is_none() && says(&h, "Starting it once"));
        let id = h.state().state.back[0].1;
        refuses(&mut h, id);
        assert!(says(&h, "Grok: No luck.") && h.query_by_label("Put back").is_some());
    }

    #[test]
    fn one_the_app_knows_is_offered_also_when_it_was_removed_long_ago() {
        let mut known = scene::known(false);
        Arc::make_mut(&mut known.agents).clear();
        let mut h = harness(known.clone(), 1800.0);
        assert_eq!(h.get_all_by_label("Put back").count(), 2);
        h.get_all_by_label("Put back").next().unwrap().click(); h.run_steps(3);
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { agent, change: false, .. }) if *agent == AgentSetup::known()[0]), "{:?}", told(&h));
        let id = h.state().state.back[0].1;
        answers(&mut h, id, How::Done(Reply::AgentAdded { agent: "claude".into(), note: Some("there is no program claude".into()) }));
        assert!(says(&h, "Claude Code is saved. Before it can work: There is no program claude."));
        // No engine told anything yet.
        known.told = false;
        assert!(harness(known, 1800.0).query_by_label("Put back").is_none());
    }

    #[test]
    fn the_values_of_a_removed_agent_are_typed_again() {
        let mut known = scene::known(false);
        Arc::make_mut(&mut known.agents)[0].env_names = vec!["KEY".into()];
        let mut h = harness(known, 1800.0);
        change(&mut h, 0); click(&mut h, "Remove"); click(&mut h, "Remove");
        gone(&mut h, "claude");
        click(&mut h, "Put back");
        assert!(told(&h).len() == 1 && h.query_by_label("Put back").is_none());
        click(&mut h, "Save");
        assert!(says(&h, "Type the value of KEY again"));
        write(&mut h, "agent env", "KEY=1");
        click(&mut h, "Save");
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { agent, change: false, .. }) if agent.id.0 == "claude" && agent.env.0["KEY"] == "1"), "{:?}", told(&h));
    }

    #[test]
    fn two_agents_are_asked_at_once() {
        let mut h = page();
        for n in [0, 0] { change(&mut h, n); click(&mut h, "Ask it what it can do"); }
        let ids: Vec<_> = h.state().state.checks.iter().map(|c| c.1).collect();
        assert_eq!((ids.len(), told(&h).len()), (2, 2));
        refuses(&mut h, ids[0]);
        answers(&mut h, ids[1], How::Done(Reply::Ok));
        assert!(says(&h, "Claude: No luck.") && says(&h, "Grok answers."));
    }

    #[test]
    fn an_agent_of_the_public_list_is_looked_at_first() {
        let mut h = page();
        click(&mut h, "Public list");
        assert!(says(&h, "Fetching the list"));
        let setup = AgentSetup { id: "one".into(), name: "One".into(), talk: Talk::Acp, program: "npx".into(), args: vec!["-y".into(), "one".into()], env: Env::default() };
        let agent = |name: &str, setup| PublicAgent { id: name.to_lowercase(), name: name.into(), about: format!("{name} writes code. ").repeat(6), version: String::new(), page: None, setup, gets: Gets::AtStart { with: "Node.js".into() } };
        let id = h.state().state.public.unwrap();
        // It stays for as long as the list is open.
        let mut known = h.state().known.clone();
        let made_up = known.ask_made_up(Command::PublicAgents, How::Done(Reply::PublicAgents { agents: vec![agent("One", Some(setup)), agent("Two", None)] }));
        h.state_mut().state.public = Some(made_up);
        assert_ne!(id, made_up);
        h.state_mut().known = known;
        h.run_steps(3);
        picture(&mut h, "public", 900, 900, TextSize::Normal);
        assert!(says(&h, "Not for this system"));
        write(&mut h, "look for a public agent", "two");
        assert!(h.query_by_role_and_label(Role::Button, "Look at it").is_none());
        write(&mut h, "look for a public agent", "three");
        assert!(says(&h, "No agent in the list is called that."));
        write(&mut h, "look for a public agent", "ONE");
        click(&mut h, "Look at it");
        assert!(says(&h, "written by strangers") && told(&h) == [Command::PublicAgents], "nothing is added by looking");
        click(&mut h, "Save");
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { agent, change: false, .. }) if agent.id.0 == "one" && agent.program.to_str() == Some("npx")));
    }

    #[test]
    fn text_size_and_sound_are_kept_and_what_is_not_known_is_not() {
        let mut h = page();
        for (now, n, then, name, value) in [("Normal", 0, "Large", TEXT_SIZE, json!("large")), ("On", 0, "Off", SOUND, json!(false))] {
            h.get_all_by_role_and_label(Role::ComboBox, now).nth(n).unwrap().click(); h.run_steps(3);
            click(&mut h, then);
            assert_eq!(told(&h).last(), Some(&Command::KeepSetting { screen: SCREEN.into(), name: name.into(), value: Some(value) }));
        }
        let mut known = scene::known(false);
        known.settings = None;
        assert_eq!((sound(&known), text_size(&known)), (None, None));
        let h = harness(known, 1800.0);
        assert_eq!(h.get_all_by_label("Not known yet").count(), 3);
    }

    #[test]
    fn a_quit_that_is_refused_is_seen_and_taken_back() {
        let mut h = page();
        click(&mut h, "Quit and stop");
        assert_eq!(h.state().gone, [Go::Quit { stop_chats: true }]);
        // Asked in the tray: the page comes up at its top, and what went wrong stands at its end.
        let id = CommandId::new();
        let mut h = harness(scene::known(false).refused(id, Command::Quit { stop_chats: true }, Problem::Failed { text: "one can't be ended".into() }), 500.0);
        h.run_steps(20);
        let at = h.get_by_role_and_label(Role::Button, "Stay").rect();
        assert!(at.top() > 0.0 && at.bottom() < 500.0, "{at:?}");
        assert!(says(&h, "One can't be ended."));
    }

    #[test]
    fn both_sides_of_a_line_stand_in_its_middle() {
        let mut h = page();
        let (left, right) = (h.get_by_label("Text size").rect().center().y, h.get_by_role_and_label(Role::ComboBox, "Normal").rect().center().y);
        assert!((left - right).abs() < 1.0, "{left} {right}");
        for (name, w, high, size) in [("narrow", 330, 900, TextSize::Normal), ("large", 970, 1100, TextSize::Large), ("all", 970, 1500, TextSize::Normal)] { picture(&mut h, name, w, high, size); }
    }

    #[test]
    fn a_start_command_is_read_as_it_is_written() {
        for (line, all) in [("npx -y thing --acp", vec!["npx", "-y", "thing", "--acp"]), (r#""C:\Some Folder\a.exe" "" "a ""b""" x"y z""#, vec![r"C:\Some Folder\a.exe", "", r#"a "b""#, "xy z"]), ("  ", vec![])] {
            let read = words(line).unwrap();
            assert_eq!(read, all);
            if let Some((p, args)) = read.split_first() { assert_eq!(words(&command_line(p, args)).unwrap(), read, "and back"); }
        }
        assert!(words(r#"a "b"#).is_err());
    }

    #[test]
    fn a_new_agent_gets_a_short_name_of_its_own() {
        let agents = &scene::known(false).agents;
        let form = |name: &str, command: &str, env: &str| Form { name: name.into(), command: command.into(), env: env.into(), ..Form::new() }.setup(agents).map(|(a, _)| a);
        let made = form(" Open Code! ", "opencode acp", "KEY = a=b\n\n").unwrap();
        assert_eq!((made.id.0.as_str(), made.name.as_str(), made.program.to_str(), &made.args[..], made.env.0["KEY"].as_str()), ("open-code", "Open Code!", Some("opencode"), &["acp".to_owned()][..], " a=b"));
        assert_eq!(form("Claude", "claude", "").unwrap().id.0, "claude-2", "never over one that is there");
        assert_eq!(form("?", "x", "").unwrap().id.0, "agent");
        assert!(form("", "x", "").is_err() && form("x", " ", "").is_err() && form("x", "x", "KEY").is_err());
    }

    #[test]
    fn a_change_never_drops_a_value_unseen() {
        let mut a = scene::known(false).agents[0].clone();
        a.env_names = vec!["KEY".into()];
        let mut f = Form::of(&a);
        // Its value went with the agent.
        assert!(f.setup(&[]).unwrap_err().contains("KEY"));
        // Added on another screen since.
        a.env_names.push("LATER".into());
        let now = std::slice::from_ref(&a);
        for (env, set, keeps) in [("KEY=", vec![], vec!["KEY"]), ("KEY=new", vec![("KEY", "new")], vec![]), ("", vec![], vec![]), ("LATER=\nNEW=1", vec![("NEW", "1")], vec!["LATER"]), ("KEY=\nKEY=new", vec![("KEY", "new")], vec![]), ("KEY=new\nKEY=\nKEY=", vec![], vec!["KEY"])] {
            f.env = env.into();
            let (agent, keep) = f.setup(now).unwrap();
            assert_eq!((agent.id, agent.env.0.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect::<Vec<_>>(), keep), (a.id.clone(), set, keeps.into_iter().map(String::from).collect()), "{env}");
        }
        f.env = "KYE=".into();
        assert!(f.setup(now).unwrap_err().contains("KYE has no value to keep"));
    }

    #[test]
    fn a_new_name_needs_no_key_again() {
        let mut known = scene::known(false);
        Arc::make_mut(&mut known.agents)[0].env_names = vec!["KEY".into()];
        let mut h = harness(known, 1800.0);
        change(&mut h, 1);
        assert!(!says(&h, "keeps the value it has"), "it has none");
        change(&mut h, 0);
        assert!(says(&h, "keeps the value it has"));
        write(&mut h, "agent name", "Work");
        picture(&mut h, "change", 900, 700, TextSize::Normal);
        click(&mut h, "Save");
        assert!(matches!(told(&h).last(), Some(Command::AddAgent { agent, change: true, keep }) if agent.name == "Work" && agent.env.0.is_empty() && *keep == ["KEY"]), "{:?}", told(&h));
    }

    #[test]
    fn a_limit_says_when_it_starts_again() {
        const HOUR: Millis = 3_600_000;
        let now = 1_767_106_800_000; // 2025-12-30 15:00 UTC, a Tuesday
        let says = |hours| again(now + hours * HOUR, now, &TimeZone::UTC).unwrap();
        assert_eq!([says(2), says(20), says(60), says(200)], ["Starts again at 17:00", "Starts again on Wednesday at 11:00", "Starts again on Friday at 03:00", "Starts again on 7 January"]);
    }
}
