//! The settings: agents, limits, this app, the table of shortcuts, and quitting. What has to do with the system itself is in `system.rs`.

use crate::{SCREEN, here::*, keys, system::{self, Login}};
use egui::{Align, Id, Layout, Rect, ScrollArea, Ui, UiBuilder, pos2, vec2};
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
/// On, until the user puts it off.
pub(crate) fn sound(known: &Known) -> bool { setting(known, SOUND).and_then(Value::as_bool).unwrap_or(true) }
/// Beside a chat in the list stand its tokens, and not the time.
pub(crate) fn tokens(known: &Known) -> bool { setting(known, NUMBER).is_some_and(|n| n == NUMBERS[1].1) }

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    form: Option<Form>,
    /// Asked what it can do again, and what came of it.
    check: Option<(AgentId, CommandId)>,
    /// The agent that is to be removed, when the user says so once more.
    remove: Option<AgentId>,
    public: Option<CommandId>,
    look_for: String,
    /// Something to say about an agent, until the next click there.
    note: Option<String>,
    /// Other things that were asked, to say when they are refused.
    told: Vec<CommandId>,
    /// Starting with the computer, where this program has no say in it: a picture or a test.
    made_up_login: bool,
}

/// An agent that is added or changed.
struct Form { /** The one that is changed. */ old: Option<AgentLine>, /** Its short name in the public list. */ id: Option<String>, about: Vec<String>, name: String, command: String, talk: usize, env: String, wrong: Option<String>, saving: Option<CommandId>, begun: bool }

const TALKS: [(Talk, &str); 2] = [(Talk::Acp, "Speaks ACP"), (Talk::Claude, "Speaks like Claude Code")];

impl Form {
    fn new() -> Self { Self { old: None, id: None, about: vec![], name: String::new(), command: String::new(), talk: 0, env: String::new(), wrong: None, saving: None, begun: false } }
    fn of(a: &AgentLine) -> Self {
        Self { name: a.name.clone(), command: command_line(&a.program.to_string_lossy(), &a.args), talk: at(a.talk), env: a.env_names.iter().map(|n| format!("{n}=\n")).collect(), old: Some(a.clone()), ..Self::new() }
    }
    fn public(p: &PublicAgent, s: &AgentSetup) -> Self {
        let mut about = vec!["This comes from the public list and was written by strangers. Look at the start command before you add it: it runs on this PC.".into()];
        about.push(match &p.gets { Gets::AtStart { with } => format!("The first start downloads it. {} has to be installed for that.", one_line(with, 40)), Gets::ByHand => "Install it first. What its program is called is a guess.".into() });
        if let Some(page) = &p.page { about.push(format!("Read about it: {}", one_line(page, 200))); }
        Self { id: Some(p.id.clone()), about, name: one_line(&p.name, 80), command: command_line(&s.program.to_string_lossy(), &s.args), talk: at(s.talk), env: s.env.0.iter().map(|(n, v)| format!("{n}={v}\n")).collect(), ..Self::new() }
    }
    fn setup(&self, agents: &[AgentLine]) -> Result<AgentSetup, String> {
        let name = self.name.trim();
        if name.is_empty() { return Err("Give it a name.".into()); }
        let mut words = words(&self.command)?;
        if words.is_empty() { return Err("Write the command that starts it.".into()); }
        let program = words.remove(0).into();
        let mut env = Env::default();
        for l in self.env.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (n, v) = l.split_once('=').map(|(n, v)| (n.trim(), v)).filter(|(n, _)| !n.is_empty()).ok_or("Write each variable as NAME=value, on a line of its own.")?;
            // Saved as it is here, so an empty one would take the old value away unseen.
            if v.is_empty() && self.old.as_ref().is_some_and(|o| o.env_names.iter().any(|e| e == n)) { return Err(format!("Type the value of {n} again, as values are never shown. Or take its line away.")); }
            env.0.insert(n.into(), v.into());
        }
        let id = match &self.old { Some(o) => o.id.clone(), None => free_id(self.id.as_deref().unwrap_or(name), agents) };
        Ok(AgentSetup { id, name: name.into(), talk: TALKS[self.talk].0, program, args: words, env })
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
                quit(ui, here);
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
                    self.note = if let Reply::AgentAdded { note: Some(n), .. } = r { Some(format!("{} is saved. Before it can work: {}", f.name.trim(), sentence(&n))) } else { None };
                    self.form = None;
                }
                Err(why) => f.wrong = Some(why),
            }
        }
        if let Some((agent, id)) = &self.check && let Some(a) = answer(here, *id) {
            here.forget(*id);
            let name = here.known.agents.iter().find(|a| a.id == *agent).map_or(&agent.0, |a| &a.name);
            self.note = Some(match a { Ok(_) => format!("{name} answers."), Err(why) => format!("{name}: {why}") });
            self.check = None;
        }
        self.told.retain(|id| match answer(here, *id) {
            None => here.known.asked.contains_key(id),
            Some(a) => { here.forget(*id); if let Err(why) = a { self.note = Some(why); } false }
        });
    }

    fn agents(&mut self, ui: &mut Ui, here: &Here) {
        heading(ui, "Agents");
        if let Some(n) = &self.note {
            if notice(ui, n, &[(Kind::Small, "OK")]).is_some() { self.note = None; }
            ui.add_space(12.0);
        }
        for a in here.known.agents.iter() {
            let open = self.form.as_ref().is_some_and(|f| f.old.as_ref().is_some_and(|o| o.id == a.id));
            let asked = self.check.as_ref().is_some_and(|c| c.0 == a.id);
            let clicked = line(ui, &a.id.0, |ui| {
                ui.label(text(&a.name));
                ui.label(side(if asked { "Asking it what it can do".into() } else { about(a) }));
            }, |ui| !open && button(ui, Kind::Small, "Change").clicked());
            if clicked { (self.form, self.remove, self.note) = (Some(Form::of(a)), None, None); }
            if !open { continue; }
            self.form(ui, here);
            // Saved or put away in this frame.
            if self.form.is_none() { continue; }
            if self.remove.as_ref() == Some(&a.id) {
                match notice(ui, "Remove this agent? Its chats stay, but can't go on without it.", &[(Kind::Normal, "Remove"), (Kind::Main, "Keep")]) {
                    Some(0) => { self.told.push(here.ask(Command::RemoveAgent { agent: a.id.clone() })); (self.form, self.remove) = (None, None); }
                    Some(_) => self.remove = None,
                    None => {}
                }
            } else {
                across(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 20.0;
                    if !asked && link(ui, "Ask it what it can do", false).on_hover_text(text("Starts it once, without a message, so it costs nothing")).clicked() { self.check = Some((a.id.clone(), here.ask(Command::AskAgent { agent: a.id.clone() }))); }
                    if link(ui, if a.tested { "Mark as not tested" } else { "Mark as tested" }, false).clicked() { self.told.push(here.ask(Command::SetTested { agent: a.id.clone(), tested: !a.tested })); }
                    if link(ui, "Remove", false).clicked() { self.remove = Some(a.id.clone()); }
                });
            }
            ui.add_space(12.0);
        }
        if self.form.as_ref().is_some_and(|f| f.old.is_none()) { rule(ui); self.form(ui, here); return; }
        let add = line(ui, "add", |ui| { ui.label(side("Any agent that speaks ACP can be added with its name and start command.")); }, |ui| {
            // From the right.
            let own = button(ui, Kind::Small, "Add agent").clicked();
            (own, button(ui, Kind::Small, if self.public.is_some() { "Close the list" } else { "Public list" }).clicked())
        });
        if add.0 { (self.form, self.note) = (Some(Form::new()), None); }
        if add.1 {
            self.note = None;
            match self.public.take() { Some(id) => here.forget(id), None => self.public = Some(here.ask(Command::PublicAgents)) }
        }
        self.public(ui, here);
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
            if clicked && let Some(s) = &p.setup { self.form = Some(Form::public(p, s)); }
        }
        if !any { ui.label(side("No agent in the list is called that.")); }
    }

    fn form(&mut self, ui: &mut Ui, here: &Here) {
        let Some(f) = &mut self.form else { return };
        let mut close = false;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            for a in &f.about { ui.label(side(a)); }
            let saving = f.saving.is_some();
            ui.add_enabled_ui(!saving, |ui| {
                let name = Input { id: Id::new("agent name"), hint: "Name", lines: 0, enter_ends: true }.show(ui, &mut f.name);
                if !std::mem::replace(&mut f.begun, true) { name.text.request_focus(); name.text.scroll_to_me(None); }
                Input { id: Id::new("agent command"), hint: "Start command, for example: opencode acp", lines: 0, enter_ends: true }.show(ui, &mut f.command);
                Input { id: Id::new("agent env"), hint: "Variables it needs, one NAME=value on each line", lines: 2, enter_ends: false }.show(ui, &mut f.env);
                choice(ui, "talk", &TALKS.map(|t| t.1), &mut f.talk);
            });
            if let Some(w) = &f.wrong { ui.add(egui::Label::new(text(w)).wrap()); }
            across(ui, |ui| {
                if saving { ui.label(side("Starting it once to ask what it can do. A download can take a few minutes.")); }
                else if button(ui, Kind::Main, "Save").clicked() {
                    match f.setup(&here.known.agents) {
                        Ok(agent) => { f.wrong = None; f.saving = Some(here.ask(Command::AddAgent { agent, change: f.old.is_some() })); }
                        Err(why) => f.wrong = Some(why),
                    }
                }
                close = button(ui, Kind::Normal, if saving { "Close" } else { "Cancel" }).clicked();
            });
            ui.add_space(2.0);
        });
        if close {
            // What it comes to is still told: it may be saved.
            self.told.extend(f.saving);
            (self.form, self.remove) = (None, None);
        }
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
            if here.known.settings.is_none() { return not_known(ui); }
            if let Some(on) = on_off(ui, "sound", sound(here.known)) { keep(SOUND, json!(on)); if on { system::sample(); } }
        });
        let login = system::at_login();
        line(ui, "login", |ui| {
            ui.label(text("Start with the computer"));
            if let Some(Login::Trouble(why)) = &login { ui.label(side(sentence(why))); }
        }, |ui| {
            let now = match &login { None => self.made_up_login, Some(Login::Is(on)) => *on, Some(Login::Trouble(_)) => { if button(ui, Kind::Small, "Look again").clicked() { system::login(None); } return } Some(Login::NotKnown) => return not_known(ui) };
            if let Some(on) = on_off(ui, "login", now) { self.made_up_login = on; system::login(Some(on)); }
        });
        line(ui, "number", |ui| { ui.label(text("Number beside each chat")); }, |ui| {
            if here.known.settings.is_none() { return not_known(ui); }
            let mut n = usize::from(tokens(here.known));
            if choice(ui, "number", &NUMBERS.map(|n| n.0), &mut n).changed() { keep(NUMBER, json!(NUMBERS[n].1)); }
        });
    }
}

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
            ui.spacing_mut().item_spacing.x = GAP;
            // As wide for each, so the bars stand below each other.
            ui.allocate_ui_with_layout(vec2(38.0, NORMAL * LINES), Layout::right_to_left(Align::Center), |ui| { ui.set_min_width(38.0); ui.label(text(format!("{:.0}%", l.used_percent))); });
            bar(ui, 200.0, l.used_percent as f32 / 100.0, SIDE);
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

fn quit(ui: &mut Ui, here: &Here) {
    heading(ui, "Quit");
    let asked = system::quitting(here.known);
    if let Some((id, stop_chats, a)) = asked {
        let trouble = match &a.how { How::Refused(p) => Some(sentence(&p.to_string())), How::NoAnswer => Some("The engine doesn't answer.".into()), _ if stop_chats && !matches!(here.known.link, loaf_view::Link::On { .. }) => Some("The engine isn't there, so no chat can be stopped yet.".into()), _ => None };
        match trouble {
            None => { rule(ui); ui.label(side(if stop_chats { "Stopping the chats, then it quits" } else { "Quitting" })); }
            Some(why) => match notice(ui, &format!("{why} You can close the window; chats that work may go on."), &[(Kind::Normal, "Close it"), (Kind::Main, "Stay")]) {
                Some(0) => system::leave(ui.ctx()),
                Some(_) => here.forget(id),
                None => {}
            },
        }
        return;
    }
    for (words, more, button_words, stop_chats) in [("Quit", "Chats that are working go on.", "Quit", false), ("Quit and stop all chats", "You can continue them later.", "Quit and stop", true)] {
        if line(ui, words, |ui| { ui.label(text(words)); ui.label(side(more)); }, |ui| button(ui, Kind::Small, button_words).clicked()) { here.tell(Command::Quit { stop_chats }); }
    }
}

// Parts

fn heading(ui: &mut Ui, words: &str) { ui.add_space(26.0); ui.label(strong(words)); ui.add_space(8.0); }

fn rule(ui: &mut Ui) {
    let at = ui.cursor().min;
    ui.painter().hline(at.x..=at.x + ui.available_width(), at.y + 0.5, egui::Stroke::new(1.0_f32, LINE));
    ui.add_space(12.0);
}

/// A line of the page: what it is on the left, on as many lines as it needs, and what can be done on the right, in the middle. `right` is laid out from
/// the right.
fn line<R>(ui: &mut Ui, id: impl std::hash::Hash, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui) -> R) -> R {
    rule(ui);
    let id = ui.id().with(id);
    // As it was in the frame before: the left gets what the right leaves.
    let size = ui.data(|d| d.get_temp(id)).unwrap_or(vec2(120.0, 28.0));
    let all = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 0.0));
    let place = Rect::from_min_size(all.min, vec2((all.width() - size.x - 20.0).max(60.0), f32::INFINITY));
    let high = ui.scope_builder(UiBuilder::new().id_salt(id).max_rect(place).layout(Layout::top_down(Align::Min)), left).response.rect.height();
    let whole = high.max(size.y);
    ui.add_space(whole - high);
    let place = Rect::from_min_size(pos2(all.left(), all.top() + (whole - size.y) / 2.0), vec2(all.width(), size.y));
    let mut r = ui.new_child(UiBuilder::new().id_salt((id, "right")).max_rect(place).layout(Layout::right_to_left(Align::Center)));
    let out = right(&mut r);
    let now = r.min_rect().size();
    if now != size { ui.data_mut(|d| d.insert_temp(id, now)); ui.ctx().request_repaint(); }
    ui.add_space(12.0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene;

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
        let form = |name: &str, command: &str, env: &str| Form { name: name.into(), command: command.into(), env: env.into(), ..Form::new() }.setup(agents);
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
        assert!(f.setup(&[]).unwrap_err().contains("KEY"));
        f.env = "KEY=new".into();
        assert_eq!(f.setup(std::slice::from_ref(&a)).unwrap().id, a.id);
        f.env.clear();
        assert!(f.setup(&[]).unwrap().env.0.is_empty());
    }

    #[test]
    fn a_limit_says_when_it_starts_again() {
        const HOUR: Millis = 3_600_000;
        let now = 1_767_106_800_000; // 2025-12-30 15:00 UTC, a Tuesday
        let says = |hours| again(now + hours * HOUR, now, &TimeZone::UTC).unwrap();
        assert_eq!([says(2), says(20), says(60), says(200)], ["Starts again at 17:00", "Starts again on Wednesday at 11:00", "Starts again on Friday at 03:00", "Starts again on 7 January"]);
    }
}
