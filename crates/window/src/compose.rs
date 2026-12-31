//! The box under a chat: a message with files and pictures, how it goes out, and what can be set for the chat.
//!
//! What isn't sent yet is kept by the engine as a setting of this screen, one for each chat, so it is there again after a restart of the window.
//! [`State::frame`] runs each frame, whatever is shown, so a message that waits for its pictures goes out also behind another page.
//! Nothing here waits: files, the clipboard and the picker have threads of their own, and what they bring comes in through [`Post`].

use crate::here::*;
use egui::{Context, Event as Input, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers, Stroke, TextBuffer, TextEdit, Ui, vec2};
use loaf_core::{command::*, event::*, ids::*, plugin::{Abilities, ImageData}, status::ChatState};
use loaf_look::*;
use loaf_view::{How, Known, Link};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, io::Read, panic::{AssertUnwindSafe, catch_unwind}, path::{Path, PathBuf}, sync::mpsc::{Receiver, Sender, channel}, time::Duration};

/// Seconds after the first change that isn't kept yet.
const KEEP: f64 = 1.0;
/// The engine takes 256 KB for all settings of a screen, and refuses every one after that; the others need some too.
const MOST_KEPT: usize = 200 << 10;
/// What the engine takes for one message.
const BIGGEST: u64 = 35 << 20;
/// The same as base64, for all of them together (`fits` in the engine's `commands.rs`).
const MOST_SENT: usize = loaf_core::keeper::MAX_LINE - (1 << 20);
const TOO_BIG: &str = "too big: the pictures of a message can be 35 MB together";

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    drafts: BTreeMap<ChatId, Draft>,
    post: Post,
    /// One picker at a time.
    picking: bool,
    /// Those of deleted chats are gone.
    tidy: bool,
    /// Of the key V: it went down as a letter, or brought text.
    v: bool,
    /// What the user changed in the extra folders, for when it is refused. So few that they stay.
    folders: BTreeMap<CommandId, Folders>,
    /// The folders the user said to trust, for when that is refused.
    trust: BTreeMap<(ChatId, PathBuf), CommandId>,
}

/// Not the whole list: it may be another one by the time the user answers.
#[derive(Clone, Debug, Default, PartialEq)]
struct Folders { add: Vec<PathBuf>, out: Vec<PathBuf> }

impl Folders {
    /// This one, and then the other.
    fn and(mut self, then: Self) -> Self {
        self.add.retain(|f| !then.out.contains(f));
        self.out.retain(|f| !then.add.contains(f));
        self.add.extend(then.add);
        self.out.extend(then.out);
        self
    }
    fn tell(self, here: &Here, line: &ChatLine, all: &mut BTreeMap<CommandId, Self>) {
        let now = extra(here.known, line);
        let mut new: Vec<_> = now.iter().filter(|f| !self.out.contains(f)).cloned().collect();
        for f in &self.add { if !new.contains(f) { new.push(f.clone()); } }
        if new != now { all.insert(here.tell(Command::Set { chat: line.id, setting: Setting::Folders(new) }), self); }
    }
}

/// A message that isn't sent yet.
#[derive(Default)]
struct Draft {
    typed: String,
    with: Vec<With>,
    /// What the engine keeps of it was read.
    read: bool,
    /// It couldn't be read, so nothing is written over it.
    locked: bool,
    /// What the engine has of it, or was told last: what is known of its settings lags behind that.
    kept: Option<Value>,
    too_long: bool,
    /// Since when something isn't kept yet.
    changed: Option<f64>,
    /// Jobs that read files for it.
    reading: usize,
    /// Pictures on their way to the engine.
    adding: Vec<Adding>,
    /// Goes out like this as soon as its pictures are there.
    wants: Option<When>,
    trouble: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct With { what: Attachment, shown: String, /** Of a picture, as base64. */ #[serde(default)] size: usize }
struct Adding { id: CommandId, shown: String, mime: String, size: usize }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Kept { #[serde(default)] text: String, #[serde(default)] with: Vec<With> }

/// What the threads bring.
enum Got {
    Read(Vec<Result<Found, String>>),
    /// Chosen in the picker.
    Files(Vec<PathBuf>),
    Folders(Vec<PathBuf>),
}
enum Found { Path(PathBuf), Picture { shown: String, image: ImageData } }

struct Post { tx: Sender<(ChatId, Got)>, rx: Receiver<(ChatId, Got)> }
impl Default for Post { fn default() -> Self { let (tx, rx) = channel(); Self { tx, rx } } }

impl Post {
    /// `failed`: what comes when it breaks, so that nobody waits for it for ever.
    fn job(&self, ctx: &Context, chat: ChatId, failed: Got, work: impl FnOnce() -> Got + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let got = catch_unwind(AssertUnwindSafe(work)).unwrap_or(failed);
            if tx.send((chat, got)).is_ok() { ctx.request_repaint(); }
        });
    }
    fn read(&self, ctx: &Context, chat: ChatId, d: &mut Draft, images: bool, work: impl FnOnce(bool) -> Vec<Result<Found, String>> + Send + 'static) {
        d.reading += 1;
        self.job(ctx, chat, Got::Read(vec![Err("It couldn't be read.".into())]), move || Got::Read(work(images)));
    }
}

fn name(chat: ChatId) -> String { format!("draft {chat}") }

impl Draft {
    fn is_empty(&self) -> bool { self.typed.trim().is_empty() && self.with.is_empty() }
    fn waits(&self) -> bool { self.reading > 0 || !self.adding.is_empty() }
    fn change(&mut self, time: f64) { self.changed.get_or_insert(time); }

    /// Once, as soon as it is known what the engine keeps. What was typed before that stays, behind it.
    fn begin(&mut self, kept: Option<&Value>, time: f64) {
        self.read = true;
        let Some(kept) = kept else { return };
        self.kept = Some(kept.clone());
        let Ok(kept) = serde_json::from_value::<Kept>(kept.clone()) else { self.locked = true; return };
        // With what was there it is another message than the one the user sent.
        if !self.is_empty() { self.change(time); self.wants = None; }
        self.typed = if self.typed.is_empty() || kept.text.is_empty() { kept.text + &self.typed } else { format!("{}\n\n{}", kept.text, self.typed) };
        self.with.splice(0..0, kept.with);
    }

    fn add(&mut self, what: Attachment, shown: String, size: usize, time: f64) {
        if self.with.iter().any(|w| w.what == what) { return; }
        self.with.push(With { what, shown, size });
        self.change(time);
    }

    /// The engine said how it went with a picture. `false`: nothing yet.
    fn picture(&mut self, a: &Adding, how: &How, time: f64) -> bool {
        let why = match how {
            How::OnItsWay | How::Saved(_) => return false,
            How::Done(Reply::Image { name }) => { self.add(Attachment::Image { name: name.clone(), mime: a.mime.clone() }, a.shown.clone(), a.size, time); return true; }
            How::Done(_) => "the engine gave a strange answer".into(),
            How::Refused(p) => p.to_string(),
            How::NoAnswer => "the engine didn't answer".into(),
        };
        self.fail(format!("{}: {why}", a.shown));
        true
    }
    /// The message doesn't go out without what the user wanted in it.
    fn fail(&mut self, why: String) { self.trouble.push(why); self.wants = None; }

    fn send(&mut self, here: &Here, chat: ChatId, when: When) {
        if self.waits() { self.wants = Some(when); return; }
        self.wants = None;
        if self.is_empty() { return; }
        let text = std::mem::take(&mut self.typed).trim_end().trim_start_matches(['\n', '\r']).to_owned();
        here.tell(Command::Send { chat, text, attachments: std::mem::take(&mut self.with).into_iter().map(|w| w.what).collect(), when });
        // At once, so it doesn't come back beside the message.
        self.changed = Some(f64::NEG_INFINITY);
    }
}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine) {
        let (time, chat, id) = (ui.input(|i| i.time), line.id, Id::new(("message", line.id)));
        let can = here.known.agents.iter().find(|a| a.id == line.agent).map(|a| &a.abilities);
        let images = pictures(can);
        let d = self.drafts.entry(chat).or_default();
        if !d.read && let Some(s) = &here.known.settings {
            d.begin(s.get(&name(chat)), time);
            // What was typed before this waited for it.
            if d.changed.is_some() { ui.ctx().request_repaint(); }
        }
        let (folders, trust) = (&mut self.folders, &mut self.trust);

        // Dropping gives no place, so it goes to the pane that was used last.
        let mine = here.open == Some(chat);
        let dropped: Vec<PathBuf> = if mine { ui.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect()) } else { vec![] };
        if !dropped.is_empty() { self.post.read(ui.ctx(), chat, d, images, move |images| files(&dropped, images)); }
        let played = matches!(here.engine, Engine::Played(_));
        if ui.memory(|m| m.has_focus(id)) && ui.input(|i| copied_no_text(&i.events, &mut self.v)) && !played { self.post.read(ui.ctx(), chat, d, images, |images| copied(images, true)); }

        let on = on(here.known);
        let busy = line.state == ChatState::Working || !line.asks.is_empty() || line.state == ChatState::YourTurn && in_turn(here.known, chat);
        let mut act = None;
        column(ui, |ui| {
            refusals(ui, here, line, folders, trust);
            if !d.trouble.is_empty() && notice(ui, &d.trouble.join("\n"), &[(Kind::Normal, "OK")]).is_some() { d.trouble.clear(); }

            let over = mine && ui.input(|i| !i.raw.hovered_files.is_empty());
            let mut frame = Frame::new().stroke(Stroke::new(1.0_f32, EDGE)).corner_radius(8).begin(ui);
            let focus = {
                let ui = &mut frame.content_ui;
                ui.spacing_mut().item_spacing.y = 0.0;
                if attached(ui, d) { d.change(time); }
                let hint = if over { "Let go to add it" } else if busy { "Say something while it works" } else { "Write a message" };
                let (text, enter) = type_in(ui, id, hint, &mut d.typed);
                // What is typed on isn't finished, so what waits doesn't go out like that.
                if text.changed() { d.change(time); d.wants = None; }
                if enter { act = Some(Act::Send(When::Soon)); }
                if d.locked { note(ui, "What you typed here before can't be read. It is left alone, so what you type now is gone when the window closes."); }
                else if d.too_long { note(ui, "This is too long to be kept when the window closes."); }
                Frame::new().inner_margin(Margin { left: 14, right: 10, top: 0, bottom: 9 }).show(ui, |ui| {
                    // The middle of a small button, also for what is lower.
                    ui.spacing_mut().interact_size.y = SMALL * LINES + 6.0;
                    ui.spacing_mut().item_spacing = vec2(14.0, 4.0);
                    ui.horizontal_wrapped(|ui| {
                        if let Some(a) = adds(ui, d.waits()) { act = Some(a); }
                        if let Some(c) = can && let Some(a) = settings(ui, here, line, c) { act = Some(a); }
                        if let Some(a) = buttons(ui, d, on, busy, stopping(here.known, chat), can) { act = Some(a); }
                    });
                });
                text.has_focus()
            };
            frame.frame.stroke.color = if over { TEXT } else if focus { SIDE } else { EDGE };
            frame.end(ui);
        });
        ui.add_space(18.0);

        match act {
            Some(Act::Send(when)) => {
                if on { d.send(here, chat, when); ui.ctx().request_repaint(); }
                ui.memory_mut(|m| m.request_focus(id));
            }
            Some(Act::Stop) => {
                here.tell(Command::Stop { chat });
                ui.memory_mut(|m| m.request_focus(id));
            }
            Some(Act::Set(setting)) => { here.tell(Command::Set { chat, setting }); }
            Some(Act::Out(folder)) => Folders { out: vec![folder], ..Folders::default() }.tell(here, line, folders),
            // Tests and pictures open nothing and leave the clipboard alone.
            Some(_) if played => {}
            Some(Act::Copied) => self.post.read(ui.ctx(), chat, d, images, |images| copied(images, false)),
            Some(what @ (Act::Files | Act::Folder | Act::Extra)) if !self.picking => {
                self.picking = true;
                let folder = here.known.projects.get(&line.project).map(|p| p.folder.clone());
                pick(&self.post, ui.ctx(), chat, folder, what);
            }
            _ => {}
        }
        // `frame` comes before this one, and looks after it from then on.
        if d.changed == Some(time) { ui.ctx().request_repaint_after(Duration::from_secs_f64(KEEP)); }
    }

    /// Each frame, before anything is drawn: what came goes into its draft, what waited for it goes out, and what changed is kept.
    pub fn frame(&mut self, ctx: &Context, here: &Here) {
        let time = ctx.input(|i| i.time);
        self.collect(ctx, here, time);
        if on(here.known) { for (chat, d) in &mut self.drafts { if !d.waits() && here.known.chats.contains_key(chat) && let Some(when) = d.wants { d.send(here, *chat, when); } } }
        // At once when the user may be on the way to a quit: after that the engine takes nothing.
        let leaves = ctx.input(|i| i.pointer.any_down() || !i.focused);
        if let Some(left) = self.keep(here.known, here.engine, (!leaves).then_some(time)) { ctx.request_repaint_after(Duration::from_secs_f64(left)); }
    }

    /// What came from the threads and the engine since the last frame, also for chats that aren't shown now.
    fn collect(&mut self, ctx: &Context, here: &Here, time: f64) {
        while let Ok((chat, got)) = self.post.rx.try_recv() {
            let Some(line) = here.known.chats.get(&chat) else { if !matches!(got, Got::Read(_)) { self.picking = false; } continue };
            let d = self.drafts.entry(chat).or_default();
            match got {
                Got::Files(all) => {
                    self.picking = false;
                    let images = pictures(here.known.agents.iter().find(|a| a.id == line.agent).map(|a| &a.abilities));
                    if !all.is_empty() { self.post.read(ctx, chat, d, images, move |images| files(&all, images)); }
                }
                Got::Folders(more) => {
                    self.picking = false;
                    Folders { add: more, ..Folders::default() }.tell(here, line, &mut self.folders);
                }
                Got::Read(all) => {
                    d.reading = d.reading.saturating_sub(1);
                    for one in all { match one {
                        Ok(Found::Path(p)) => match p.to_str() {
                            Some(path) => d.add(Attachment::Path { path: path.into() }, p.file_name().map_or(path.into(), |n| n.to_string_lossy().into_owned()), 0, time),
                            None => d.fail(format!("{}: its name has letters that can't be passed on", p.display())),
                        },
                        Ok(Found::Picture { shown, image }) => {
                            let (mime, size) = (image.mime.clone(), image.base64.len());
                            if size + d.with.iter().map(|w| w.size).sum::<usize>() + d.adding.iter().map(|a| a.size).sum::<usize>() > MOST_SENT { d.fail(format!("{shown}: {TOO_BIG}")); continue; }
                            d.adding.push(Adding { id: here.ask(Command::AddImage { image }), shown, mime, size });
                        }
                        Err(why) => d.fail(why),
                    } }
                }
            }
        }
        for d in self.drafts.values_mut() {
            for a in std::mem::take(&mut d.adding) {
                match here.known.asked.get(&a.id) {
                    Some(asked) if d.picture(&a, &asked.how, time) => here.forget(a.id),
                    // Not in the picture of the engine yet, or still going.
                    _ => d.adding.push(a),
                }
            }
        }
    }

    /// Gives the engine what changed, a moment later. `None`: now. Gives how long until there is something to keep.
    pub fn keep(&mut self, known: &Known, engine: &Engine, time: Option<f64>) -> Option<f64> {
        // After a quit nobody takes it: it goes to the next engine.
        let there = known.settings.as_ref().filter(|_| known.link != Link::Ended)?;
        if !self.tidy && known.told {
            self.tidy = true;
            for old in there.keys().filter(|k| k.strip_prefix("draft ").and_then(|c| c.parse().ok()).is_some_and(|c| !known.chats.contains_key(&c))) { set(engine, old, None); }
        }
        self.drafts.retain(|c, _| known.chats.contains_key(c));
        let mut next: Option<f64> = None;
        for (chat, d) in &mut self.drafts {
            let Some(since) = d.changed.filter(|_| d.read && !d.locked) else { continue };
            let left = time.map_or(0.0, |t| KEEP - (t - since));
            if left > 0.0 { next = Some(next.map_or(left, |n| n.min(left))); continue; }
            d.changed = None;
            let name = name(*chat);
            let value = if d.is_empty() { None } else { serde_json::to_value(Kept { text: d.typed.clone(), with: d.with.clone() }).ok() };
            let size = |v: &Value| v.to_string().len();
            d.too_long = value.as_ref().is_some_and(|v| size(v) + there.iter().filter(|(k, _)| **k != name).map(|(k, v)| k.len() + size(v) + 4).sum::<usize>() > MOST_KEPT);
            if !d.too_long && d.kept != value { set(engine, &name, value.clone()); d.kept = value; }
        }
        next
    }
}

/// After a quit, or with an engine that can't run, a message stays in the box.
fn on(known: &Known) -> bool { !matches!(known.link, Link::Ended | Link::Trouble { .. }) }

/// Whether a turn runs. The state doesn't tell while nobody knows what became of a message: then it is "your turn" either way.
fn in_turn(known: &Known, chat: ChatId) -> bool {
    known.open.get(&chat).and_then(|o| o.events.iter().rev().find_map(|e| match e.body { EventBody::TurnStarted => Some(true), EventBody::TurnEnded { .. } | EventBody::RunEnded { .. } => Some(false), _ => None })).unwrap_or(false)
}

fn set(engine: &Engine, name: &str, value: Option<Value>) { engine.tell(Command::KeepSetting { screen: crate::SCREEN.into(), name: name.into(), value }); }

/// Whether it can be given pictures. One that never ran has told nothing yet; then the engine finds out.
fn pictures(can: Option<&Abilities>) -> bool { can.is_some_and(|c| c.images || *c == Abilities::default()) }

enum Act { Send(When), Stop, Set(Setting), /** An extra folder that is taken out. */ Out(PathBuf), Files, Folder, Copied, Extra }

/// The text, with a height that scrolls. Enter is done, Shift and Enter a new line.
fn type_in(ui: &mut Ui, id: Id, hint: &str, typed: &mut String) -> (egui::Response, bool) {
    let mut lay = |ui: &Ui, t: &dyn TextBuffer, width: f32| egui::WidgetText::from(text(t.as_str())).into_galley(ui, Some(egui::TextWrapMode::Wrap), width.max(0.0), egui::TextStyle::Body);
    let high = ui.ctx().content_rect().height() * 0.4;
    // Both: the panel around it is only as high as it was in the frame before.
    let r = egui::ScrollArea::vertical().id_salt(id).max_height(high).min_scrolled_height(high).show(ui, |ui| ui.add(TextEdit::multiline(typed)
        .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)).id(id).hint_text(side(hint)).frame(false).margin(Margin::symmetric(14, 11)).desired_rows(1).desired_width(f32::INFINITY)
        .min_size(vec2(0.0, 22.0 + NORMAL * LINES)).layouter(&mut lay))).inner;
    let enter = r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
    (r, enter)
}

fn note(ui: &mut Ui, words: &str) { Frame::new().inner_margin(Margin { left: 14, right: 14, top: 0, bottom: 9 }).show(ui, |ui| ui.label(small(words).color(SIDE))); }

/// What goes with the message; a click takes it out. `true`: something was.
fn attached(ui: &mut Ui, d: &mut Draft) -> bool {
    if d.with.is_empty() { return false; }
    let mut out = None;
    Frame::new().inner_margin(Margin { left: 10, right: 10, top: 10, bottom: 0 }).show(ui, |ui| ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for (n, w) in d.with.iter().enumerate() {
            let whole = match &w.what { Attachment::Path { path } => path, Attachment::Image { .. } => &w.shown };
            if button(ui, Kind::Small, &format!("{}  ×", short(&w.shown, 36))).on_hover_text(text(format!("{whole}\nClick to take it out"))).clicked() { out = Some(n); }
        }
    }));
    if let Some(n) = out { d.with.remove(n); }
    out.is_some()
}

/// Without its middle when it is too long: the end of a name says most.
fn short(words: &str, most: usize) -> String {
    let all: Vec<char> = words.chars().collect();
    if all.len() <= most { return words.into(); }
    let end = (most - 1) * 2 / 3;
    all[..most - 1 - end].iter().chain(&['…']).chain(&all[all.len() - end..]).collect()
}

/// Words that open a list of things to do. (`choice` is as wide as its widest line, which leaves a hole behind short words.)
fn menu(ui: &mut Ui, words: &str, does: &[&str]) -> Option<usize> {
    let r = link(ui, words, false);
    let picked = egui::Popup::menu(&r).gap(4.0).frame(Frame::NONE).show(|ui| choice_list(ui, does, usize::MAX)).and_then(|l| l.inner);
    // A click closes it by itself, a key doesn't.
    if picked.is_some() { egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&r)); }
    picked
}

fn adds(ui: &mut Ui, waits: bool) -> Option<Act> {
    match menu(ui, if waits { "Adding" } else { "Add" }, &["Files", "Folder", "What was copied"])? { 0 => Some(Act::Files), 1 => Some(Act::Folder), _ => Some(Act::Copied) }
}

/// One out of what the agent offers. What it is now is in the list too when the agent doesn't name it.
fn one_of<T: Clone + PartialEq>(ui: &mut Ui, id: &str, mut all: Vec<(T, String)>, now: Option<(T, String)>, unknown: &str) -> Option<T> {
    if all.is_empty() { return None; }
    if let Some(now) = &now && !all.iter().any(|a| a.0 == now.0) { all.insert(0, now.clone()); }
    let at = now.and_then(|now| all.iter().position(|a| a.0 == now.0));
    let words: Vec<&str> = at.is_none().then_some(unknown).into_iter().chain(all.iter().map(|a| a.1.as_str())).collect();
    let before = at.unwrap_or(0);
    let mut n = before;
    choice(ui, id, &words, &mut n);
    if n == before { return None; }
    all.get(if at.is_none() { n - 1 } else { n }).map(|a| a.0.clone())
}

/// What was asked for last and isn't answered yet.
fn asked<'a, T>(known: &'a Known, chat: ChatId, get: impl Fn(&'a Setting) -> Option<T>) -> Option<T> {
    known.asked.values().rev().filter(|a| a.how == How::OnItsWay).find_map(|a| match &a.command { Command::Set { chat: c, setting } if *c == chat => get(setting), _ => None })
}
fn extra(known: &Known, line: &ChatLine) -> Vec<PathBuf> { asked(known, line.id, |s| if let Setting::Folders(f) = s { Some(f) } else { None }).unwrap_or(&line.folders).clone() }
fn stopping(known: &Known, chat: ChatId) -> bool { known.asked.values().any(|a| a.how == How::OnItsWay && a.command == Command::Stop { chat }) }

fn permission(p: Permissions) -> &'static str { match p { Permissions::Auto => "Auto", Permissions::EditsOk => "Edits ok", Permissions::AskFirst => "Ask first", Permissions::PlanOnly => "Plan only" } }
fn effort(e: &str) -> String { let mut c = e.chars(); c.next().map_or(String::new(), |first| format!("{}{} effort", first.to_uppercase(), c.as_str())) }

fn settings(ui: &mut Ui, here: &Here, line: &ChatLine, can: &Abilities) -> Option<Act> {
    let (known, chat) = (here.known, line.id);
    let mut act = None;
    let model = asked(known, chat, |s| if let Setting::Model(m) = s { Some(m) } else { None }).or(line.model.as_ref());
    // An agent that chose it by itself may tell its real name, which isn't the one in the list.
    let model = model.map(|m| can.model(m).map_or(m, |l| &l.id));
    let models = can.models.iter().map(|m| (m.id.clone(), if m.costs_extra { format!("{}, costs extra", m.name) } else { m.name.clone() })).collect();
    if let Some(m) = one_of(ui, "model", models, model.map(|m| (m.clone(), m.clone())), "Model") { act = Some(Act::Set(Setting::Model(m))); }

    let now = asked(known, chat, |s| if let Setting::Permissions(p) = s { Some(*p) } else { None }).unwrap_or(line.permissions);
    let all = [Permissions::Auto, Permissions::EditsOk, Permissions::AskFirst, Permissions::PlanOnly].into_iter().filter(|p| can.permissions.contains(p)).map(|p| (p, permission(p).to_owned())).collect();
    if let Some(p) = one_of(ui, "permissions", all, Some((now, permission(now).to_owned())), "Permissions") { act = Some(Act::Set(Setting::Permissions(p))); }

    let efforts = can.models.iter().find(|m| Some(&m.id) == model).map(|m| m.efforts.iter().map(|e| (e.clone(), effort(e))).collect()).unwrap_or_default();
    let now = asked(known, chat, |s| if let Setting::Effort(e) = s { Some(e) } else { None }).or(line.effort.as_ref());
    if let Some(e) = one_of(ui, "effort", efforts, now.map(|e| (e.clone(), effort(e))), "Effort") { act = Some(Act::Set(Setting::Effort(e))); }

    // Without either of these the engine can't change them, as the agent would have to begin again and forget the chat.
    if can.folders_live || can.resume || !line.running {
        let folders = extra(known, line);
        let title = match folders.len() { 0 => "Extra folders".into(), 1 => "1 extra folder".into(), n => format!("{n} extra folders") };
        let out: Vec<_> = folders.iter().map(|f| format!("Take out {}", short(&f.to_string_lossy(), 44))).collect();
        let words: Vec<&str> = std::iter::once("Add a folder it may work in").chain(out.iter().map(String::as_str)).collect();
        match menu(ui, &title, &words) {
            Some(0) => act = Some(Act::Extra),
            Some(n) => act = folders.into_iter().nth(n - 1).map(Act::Out),
            None => {}
        }
    }
    act
}

/// How it goes out, on the right of the line.
fn buttons(ui: &mut Ui, d: &Draft, on: bool, busy: bool, stopping: bool, can: Option<&Abilities>) -> Option<Act> {
    let some = on && (!d.is_empty() || d.waits());
    let mut all: Vec<(bool, &str, &str, Act)> = vec![];
    if busy {
        let (joins, now) = can.map_or((false, false), |c| (c.joins_turn, c.send_now));
        if some && now { all.push((false, "Send now", "Breaks into what it is doing", Act::Send(When::Now))); }
        if some && joins { all.push((false, "After this turn", "It is held until the agent is done. Enter: it reads it while it works", Act::Send(When::After))); }
        if some && !joins { all.push((false, "After this turn", "This agent reads nothing while it works", Act::Send(When::Soon))); }
        if on && !stopping { all.push((true, "Stop", "The chat stays, and can go on", Act::Stop)); }
    } else if on { all.push((true, "Send", "Enter does this too", Act::Send(When::Soon))); }

    let last = if d.wants.is_some() { "Goes out when all is added" } else if stopping && busy { "Stopping" } else { "" };
    let wide = |ui: &Ui, t: egui::RichText| egui::WidgetText::from(t).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
    let widths = all.iter().map(|a| if a.0 { wide(ui, small(a.1)) + 22.0 } else { wide(ui, text(a.1)) }).chain((!last.is_empty()).then(|| wide(ui, side(last))));
    let sum: f32 = widths.map(|w| w + 14.0).sum::<f32>() - 14.0;
    if ui.available_size_before_wrap().x < sum { ui.end_row(); }
    ui.add_space((ui.available_size_before_wrap().x - sum - 1.0).max(0.0));
    if !last.is_empty() { ui.label(side(last)); }
    let mut act = None;
    for (is_button, words, tip, does) in all {
        let r = if is_button { button(ui, Kind::Small, words) } else { link(ui, words, false) };
        if r.on_hover_text(text(tip)).clicked() { act = Some(does); }
    }
    act
}

/// What the user set or stopped here and the engine refused. (Messages that were refused stand in the chat.)
fn refusals(ui: &mut Ui, here: &Here, line: &ChatLine, changes: &mut BTreeMap<CommandId, Folders>, trust: &mut BTreeMap<(ChatId, PathBuf), CommandId>) {
    let (chat, mut asked) = (line.id, vec![]);
    for (id, a) in here.known.asked.iter() {
        let what = match &a.command {
            Command::Set { chat: c, setting } if *c == chat => match setting { Setting::Model(_) => "The model isn't changed", Setting::Effort(_) => "The effort isn't changed", Setting::Permissions(_) => "The permissions aren't changed", Setting::Folders(_) => "The extra folders aren't changed" },
            Command::Stop { chat: c } if *c == chat => "It isn't stopped",
            _ => continue,
        };
        let why = match &a.how {
            How::Refused(Problem::NotTrusted { folder }) => {
                // More than one change can wait for the same answer.
                if asked.contains(&folder) { continue; }
                asked.push(folder);
                let these: Vec<_> = here.known.asked.iter().filter(|(_, a)| matches!(&a.command, Command::Set { chat: c, .. } if *c == chat) && matches!(&a.how, How::Refused(Problem::NotTrusted { folder: f }) if f == folder)).map(|(id, _)| *id).collect();
                // The user does trust it, but that didn't work, as with a folder that is gone since.
                let tried = (chat, folder.clone());
                let why = trust.get(&tried).and_then(|id| match &here.known.asked.get(id)?.how { How::Refused(p) => Some(p.to_string()), How::NoAnswer => Some("the engine didn't answer".into()), _ => None });
                let (words, yes) = match why {
                    Some(why) => (format!("{} can't be trusted: {why}.", folder.display()), "Try again"),
                    None => (format!("Do you trust {}? An agent can read and change everything in it, and run what is in it.", folder.display()), "I trust it"),
                };
                if let Some(n) = notice(ui, &words, &[(Kind::Normal, yes), (Kind::Main, "Leave it out")]) {
                    if let Some(id) = trust.remove(&tried) { here.forget(id); }
                    let mut all = Folders::default();
                    for id in these {
                        all = all.and(changes.remove(&id).unwrap_or_default());
                        here.forget(id);
                    }
                    if n == 0 { trust.insert(tried, here.tell(Command::TrustFolder { folder: folder.clone() })); } else { all.add.retain(|f| f != folder); }
                    all.tell(here, line, changes);
                }
                continue;
            }
            How::Refused(p) => p.to_string(),
            How::NoAnswer => "the engine didn't answer, so it may still happen".into(),
            _ => continue,
        };
        if notice(ui, &format!("{what}: {why}."), &[(Kind::Normal, "OK")]).is_some() {
            here.forget(*id);
            // Such an end is over with this, and a next time the folder is asked about anew.
            trust.retain(|t, _| t.0 != chat);
        }
    }
}

/// Ctrl+V brings text or, when there is none, nothing at all: only that the key comes up again, without having gone down.
fn copied_no_text(events: &[Input], v: &mut bool) -> bool {
    let mut hit = false;
    for e in events { match e {
        Input::Paste(_) | Input::Key { key: Key::V, pressed: true, .. } => *v = true,
        Input::Key { key: Key::V, pressed: false, .. } => hit |= !std::mem::take(v),
        _ => {}
    } }
    hit
}

// On threads of their own

fn pick(post: &Post, ctx: &Context, chat: ChatId, folder: Option<PathBuf>, what: Act) {
    let mut ask = rfd::AsyncFileDialog::new();
    if let Some(f) = folder { ask = ask.set_directory(f); }
    let paths = |all: Option<Vec<rfd::FileHandle>>| all.into_iter().flatten().map(|f| f.path().to_owned()).collect();
    // A Mac wants them made here; only the waiting is done elsewhere.
    match what {
        Act::Files => { let f = ask.set_title("Add files").pick_files(); post.job(ctx, chat, Got::Files(vec![]), move || Got::Files(paths(pollster::block_on(f)))); }
        Act::Folder => { let f = ask.set_title("Add folders").pick_folders(); post.job(ctx, chat, Got::Files(vec![]), move || Got::Files(paths(pollster::block_on(f)))); }
        _ => { let f = ask.set_title("A folder the agent may work in").pick_folders(); post.job(ctx, chat, Got::Folders(vec![]), move || Got::Folders(paths(pollster::block_on(f)))); }
    }
}

/// Pictures as pictures, where the agent takes them; of all else only where it is.
fn files(all: &[PathBuf], images: bool) -> Vec<Result<Found, String>> {
    all.iter().map(|p| {
        let shown = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
        match if images { picture(p) } else { Ok(None) } {
            Ok(Some(image)) => Ok(Found::Picture { shown, image }),
            Ok(None) => Ok(Found::Path(p.clone())),
            Err(e) => Err(format!("{shown}: {e}")),
        }
    }).collect()
}

/// `None`: a folder, or no picture an agent can be given. What kind it is follows from its first bytes, not its name.
pub(crate) fn picture(path: &Path) -> Result<Option<ImageData>, String> {
    let no = |e: std::io::Error| format!("can't be read ({e})");
    // Before it is opened: opening a pipe would wait for ever.
    if !std::fs::metadata(path).map_err(no)?.is_file() { return Ok(None); }
    let mut file = std::fs::File::open(path).map_err(no)?;
    let mut bytes = vec![];
    file.by_ref().take(12).read_to_end(&mut bytes).map_err(no)?;
    let mime = match &bytes[..] {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => "image/png",
        [0xff, 0xd8, 0xff, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P'] => "image/webp",
        _ => return Ok(None),
    };
    file.take(BIGGEST).read_to_end(&mut bytes).map_err(no)?;
    if bytes.len() as u64 > BIGGEST { return Err(TOO_BIG.into()); }
    Ok(Some(ImageData { mime: mime.into(), base64: base64(&bytes) }))
}

/// Files or a picture. `quiet`: nothing is said when there is neither.
fn copied(images: bool, quiet: bool) -> Vec<Result<Found, String>> {
    let nothing = || if quiet { vec![] } else { vec![Err("No file or picture was copied.".into())] };
    let Ok(mut board) = arboard::Clipboard::new() else { return nothing() };
    if let Ok(all) = board.get().file_list() && !all.is_empty() { return files(&all, images); }
    let Ok(i) = board.get_image() else { return nothing() };
    if !images { return vec![Err("This agent can't be given pictures.".into())]; }
    vec![png(i.width, i.height, i.bytes.into_owned()).map(|image| Found::Picture { shown: "Picture".into(), image })]
}

fn png(width: usize, height: usize, bytes: Vec<u8>) -> Result<ImageData, String> {
    let mut out = std::io::Cursor::new(vec![]);
    let picture = image::RgbaImage::from_raw(width as u32, height as u32, bytes).ok_or("The picture that was copied can't be read.")?;
    picture.write_to(&mut out, image::ImageFormat::Png).map_err(|e| format!("The picture that was copied can't be saved: {e}"))?;
    let out = out.into_inner();
    if out.len() as u64 > BIGGEST { return Err(format!("Picture: {TOO_BIG}")); }
    Ok(ImageData { mime: "image/png".into(), base64: base64(&out) })
}

/// As in `crates/cli/src/find.rs`.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let n = three.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - three.len()));
        for i in 0..4 { out.push(if i <= three.len() { LETTERS[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }); }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{self, chat};
    use egui_kittest::kittest::Queryable;
    use egui::accesskit::Role;
    use std::{cell::RefCell, sync::Arc};

    struct World { /** Something else is shown. */ behind: bool, state: State, known: Known, engine: Engine, chat: ChatId, set_up: bool }
    type Harness = egui_kittest::Harness<'static, World>;

    /// Only the box, for the chat with this number.
    fn harness(known: Known, n: usize) -> Harness {
        let mut h = Harness::builder().with_size(vec2(900.0, 500.0)).with_step_dt(0.1).build_state(|ctx, w: &mut World| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
            let line = w.known.chats[&w.chat].clone();
            let mut here = Here { known: &w.known, engine: &w.engine, now: scene::NOW, first: false, page: Page::Chats, just_opened: false, open: Some(w.chat), place: None, arrived: false, go: vec![] };
            w.state.frame(ctx, &here);
            egui::CentralPanel::default().show(ctx, |ui| if !w.behind { w.state.show(ui, &mut here, &line) });
        }, World { behind: false, state: State::default(), known, engine: Engine::Played(RefCell::default()), chat: chat(n), set_up: false });
        h.run_steps(4);
        h
    }
    fn told(h: &Harness) -> Vec<Command> { match &h.state().engine { Engine::Played(t) => t.borrow().clone(), Engine::Real(_) => vec![] } }
    fn sent(h: &Harness) -> Vec<(String, usize, When)> { told(h).into_iter().filter_map(|c| match c { Command::Send { text, attachments, when, .. } => Some((text, attachments.len(), when)), _ => None }).collect() }
    fn set_to(h: &Harness) -> Setting { told(h).into_iter().rev().find_map(|c| match c { Command::Set { setting, .. } => Some(setting), _ => None }).expect("nothing was set") }
    fn write(h: &mut Harness, words: &str) {
        let id = Id::new(("message", h.state().chat));
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(1);
        h.event(Input::Text(words.into()));
        h.run_steps(1);
    }
    fn press(h: &mut Harness, with: Modifiers, key: Key) { h.key_press_modifiers(with, key); h.run_steps(2); }
    fn click(h: &mut Harness, words: &str) { h.get_by_role_and_label(Role::Button, words).click(); h.run_steps(3); }
    fn choose(h: &mut Harness, now: &str, words: &str) { h.get_by_role_and_label(Role::ComboBox, now).click(); h.run_steps(3); h.get_by_role_and_label(Role::Button, words).click(); h.run_steps(3); }
    fn draft(h: &mut Harness) -> &mut Draft { let c = h.state().chat; h.state_mut().state.drafts.get_mut(&c).unwrap() }
    /// As the engine keeps it, for the next start.
    fn kept(h: &Harness) -> Known {
        let mut known = h.state().known.clone();
        let mut all = (**known.settings.as_ref().unwrap()).clone();
        for c in told(h) { if let Command::KeepSetting { name, value, .. } = c { match value { Some(v) => all.insert(name, v), None => all.remove(&name) }; } }
        known.settings = Some(Arc::new(all));
        known
    }
    fn agent(known: &mut Known, change: impl Fn(&mut Abilities)) { for a in Arc::make_mut(&mut known.agents) { change(&mut a.abilities); } }

    #[test]
    fn enter_sends_and_shift_enter_is_a_new_line() {
        let mut h = harness(scene::known(false), 7);
        press(&mut h, Modifiers::NONE, Key::Enter);
        click(&mut h, "Send");
        assert!(sent(&h).is_empty(), "nothing is no message");
        write(&mut h, "one");
        press(&mut h, Modifiers::SHIFT, Key::Enter);
        write(&mut h, "two");
        press(&mut h, Modifiers::NONE, Key::Enter);
        write(&mut h, "three");
        click(&mut h, "Send");
        assert_eq!(sent(&h), [("one\ntwo".into(), 0, When::Soon), ("three".into(), 0, When::Soon)]);
        write(&mut h, "x");
        assert_eq!(draft(&mut h).typed, "x", "empty after it, and the keyboard is still in it");
        assert!(h.query_by_role_and_label(Role::Button, "Stop").is_none());
    }

    #[test]
    fn while_it_works_only_what_the_agent_can() {
        let mut h = harness(scene::known(false), 2);
        assert!(h.query_by_role_and_label(Role::Button, "Send now").is_none(), "nothing to send");
        for (words, how) in [("Send now", When::Now), ("After this turn", When::After)] { write(&mut h, "a"); click(&mut h, words); assert_eq!(sent(&h).last().unwrap().2, how); }
        click(&mut h, "Stop");
        assert_eq!(told(&h).last(), Some(&Command::Stop { chat: chat(2) }));
        h.event(Input::Text("Do it like this".into()));
        h.run_steps(1);
        assert_eq!(draft(&mut h).typed, "Do it like this", "who stops it says next what to do instead");

        let mut known = scene::known(false);
        agent(&mut known, |a| (a.send_now, a.joins_turn, a.permissions) = (false, false, vec![]));
        let mut h = harness(known, 2);
        write(&mut h, "a");
        assert!(h.query_by_role_and_label(Role::Button, "Send now").is_none() && h.query_by_role_and_label(Role::ComboBox, "Ask first").is_none());
        click(&mut h, "After this turn");
        assert_eq!(sent(&h), [("a".into(), 0, When::Soon)]);
    }

    #[test]
    fn model_effort_permissions_and_folders() {
        let mut known = scene::known(false);
        let line = Arc::make_mut(Arc::make_mut(&mut known.chats).get_mut(&chat(0)).unwrap());
        line.folders = vec!["one".into(), "two".into()];
        line.model = Some("older".into());
        let mut h = harness(known, 0);
        assert!(h.query_by_role_and_label(Role::ComboBox, "High effort").is_none(), "no effort is known for this model");
        choose(&mut h, "older", "Sonnet");
        assert_eq!(set_to(&h), Setting::Model("sonnet".into()));
        choose(&mut h, "Ask first", "Plan only");
        assert_eq!(set_to(&h), Setting::Permissions(Permissions::PlanOnly));
        click(&mut h, "2 extra folders");
        click(&mut h, "Take out one");
        assert_eq!(set_to(&h), Setting::Folders(vec!["two".into()]));
        let c = h.state().chat;
        h.state().state.post.tx.send((c, Got::Folders(vec!["two".into(), "three".into()]))).unwrap();
        h.run_steps(2);
        assert_eq!(set_to(&h), Setting::Folders(vec!["one".into(), "two".into(), "three".into()]));
        Arc::make_mut(Arc::make_mut(&mut h.state_mut().known.chats).get_mut(&chat(0)).unwrap()).model = Some("opus".into());
        h.run_steps(2);
        choose(&mut h, "High effort", "Low effort");
        assert_eq!(set_to(&h), Setting::Effort("low".into()));
    }

    /// As in a chat that was started without choosing one.
    #[test]
    fn a_model_told_by_its_real_name_is_the_one_in_the_list() {
        let mut known = scene::known(false);
        Arc::make_mut(Arc::make_mut(&mut known.chats).get_mut(&chat(0)).unwrap()).model = Some("opus-full".into());
        let mut h = harness(known, 0);
        choose(&mut h, "High effort", "Low effort");
        assert_eq!(set_to(&h), Setting::Effort("low".into()));
        h.get_by_role_and_label(Role::ComboBox, "Opus").click();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Sonnet").is_some() && h.query_by_label("opus-full").is_none());
    }

    #[test]
    fn what_was_typed_stays_with_its_chat_and_over_a_restart() {
        let mut h = harness(scene::known(false), 4);
        write(&mut h, "for the pages");
        h.state_mut().chat = chat(5);
        h.run_steps(2);
        write(&mut h, "for the water");
        h.state_mut().chat = chat(4);
        h.run_steps(20);
        assert_eq!(draft(&mut h).typed, "for the pages");
        let keeps = |h: &Harness| told(h).iter().filter(|c| matches!(c, Command::KeepSetting { .. })).count();
        assert_eq!(keeps(&h), 2, "not for each letter");

        let mut again = harness(kept(&h), 5);
        assert_eq!(draft(&mut again).typed, "for the water");
        again.run_steps(20);
        assert_eq!(keeps(&again), 0, "nothing changed");
        write(&mut again, ".");
        press(&mut again, Modifiers::NONE, Key::Enter);
        assert_eq!(sent(&again).len(), 1);
        let known = kept(&again);
        assert_eq!(known.settings.as_ref().unwrap().len(), 1, "what was sent doesn't come back");

        // The user goes elsewhere, or closes the window.
        for closes in [false, true] {
            let mut h = harness(known.clone(), 5);
            write(&mut h, "quick");
            assert_eq!(keeps(&h), 0);
            h.state_mut().behind = true;
            if closes { let w = h.state_mut(); w.state.keep(&w.known, &w.engine, None); } else { h.run_steps(15); }
            assert_eq!(keeps(&h), 1);
        }
    }

    /// `known` doesn't show here what was just kept, as in the moment after it.
    #[test]
    fn a_draft_kept_just_before_enter_does_not_come_back() {
        let mut h = harness(scene::known(false), 5);
        write(&mut h, "sent");
        h.run_steps(15);
        assert_eq!(kept(&h).settings.unwrap().len(), 1);
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!((sent(&h).len(), kept(&h).settings.unwrap().len()), (1, 0));
    }

    /// After it may come a quit, and then the engine takes nothing any more.
    #[test]
    fn a_click_and_a_lost_focus_keep_it_at_once() {
        for click in [true, false] {
            let mut h = harness(scene::known(false), 5);
            write(&mut h, "quick");
            assert!(told(&h).is_empty());
            if click { h.event(Input::PointerButton { pos: egui::pos2(5.0, 5.0), button: egui::PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }); } else { h.input_mut().focused = false; }
            h.run_steps(1);
            assert_eq!(kept(&h).settings.unwrap().len(), 1);
        }
    }

    #[test]
    fn a_draft_that_is_not_kept_yet_draws_nothing_anew() {
        for locked in [true, false] {
            let mut h = harness(scene::known(false), 5);
            draft(&mut h).locked = locked;
            write(&mut h, "a");
            h.run_steps(4);
            assert!(draft(&mut h).changed.is_some() && h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay > Duration::ZERO);
        }
    }

    #[test]
    fn what_was_typed_before_the_settings_came_is_kept_a_moment_after_them() {
        let mut known = scene::known(false);
        let settings = known.settings.take();
        let mut h = harness(known, 5);
        write(&mut h, "early");
        // Its cursor would draw anew by itself.
        let id = Id::new(("message", h.state().chat));
        h.ctx.memory_mut(|m| m.surrender_focus(id));
        h.run_steps(5);
        h.state_mut().known.settings = settings;
        h.step();
        assert!(h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_secs_f64(KEEP));
        h.run_steps(12);
        assert_eq!(kept(&h).settings.unwrap()[&name(chat(5))]["text"], "early");
    }

    #[test]
    fn after_a_quit_a_draft_waits_for_the_next_engine() {
        let mut h = harness(scene::known(false), 5);
        write(&mut h, "later");
        h.state_mut().known.link = Link::Ended;
        h.run_steps(20);
        assert!(told(&h).is_empty());
        h.state_mut().known.link = Link::Coming;
        h.run_steps(2);
        assert_eq!(kept(&h).settings.unwrap().len(), 1);
    }

    #[test]
    fn a_message_that_waits_goes_out_behind_another_page_and_not_half() {
        let mut h = harness(scene::known(false), 7);
        write(&mut h, "look");
        draft(&mut h).reading = 1;
        press(&mut h, Modifiers::NONE, Key::Enter);
        write(&mut h, " at");
        draft(&mut h).reading = 0;
        h.run_steps(3);
        assert!(sent(&h).is_empty(), "the user types on");
        draft(&mut h).reading = 1;
        press(&mut h, Modifiers::NONE, Key::Enter);
        h.state_mut().behind = true;
        h.run_steps(3);
        assert!(sent(&h).is_empty());
        draft(&mut h).reading = 0;
        h.run_steps(2);
        assert_eq!(sent(&h), [("look at".into(), 0, When::Soon)]);
    }

    #[test]
    fn pictures_that_are_too_big_together_are_refused_before_it_is_sent() {
        let mut h = harness(scene::known(false), 7);
        let c = h.state().chat;
        for _ in 0..2 {
            let image = ImageData { mime: "image/png".into(), base64: "A".repeat(30 << 20) };
            h.state().state.post.tx.send((c, Got::Read(vec![Ok(Found::Picture { shown: "big.png".into(), image })]))).unwrap();
            h.run_steps(2);
        }
        assert_eq!(told(&h).len(), 1);
        h.get_by_label_contains("big.png: too big");
    }

    #[test]
    fn stop_is_there_as_long_as_a_turn_runs() {
        for (n, runs) in [(2, true), (4, false)] {
            let mut known = scene::known(false);
            // As with a message of which nobody knows whether it arrived.
            Arc::make_mut(Arc::make_mut(&mut known.chats).get_mut(&chat(n)).unwrap()).state = ChatState::YourTurn;
            assert_eq!(harness(known, n).query_by_role_and_label(Role::Button, "Stop").is_some(), runs);
        }
    }

    #[test]
    fn only_the_folders_that_were_picked_are_asked_again() {
        let folders = |all: &[&str]| all.iter().map(PathBuf::from).collect::<Vec<_>>();
        for (answer, first, then) in [("I trust it", Some("far"), folders(&["kept", "since", "far", "near"])), ("Leave it out", None, folders(&["kept", "since", "near"]))] {
            let mut known = scene::known(false);
            let line = |known: &mut Known, all| Arc::make_mut(Arc::make_mut(&mut known.chats).get_mut(&chat(0)).unwrap()).folders = all;
            line(&mut known, folders(&["kept", "old"]));
            let mut h = harness(known, 0);
            // Two are picked, and one of them again beside the answer.
            for more in [&["far", "near"][..], &["far"]] { h.state().state.post.tx.send((chat(0), Got::Folders(folders(more)))).unwrap(); h.run_steps(2); }
            assert_eq!(set_to(&h), Setting::Folders(folders(&["kept", "old", "far"])));
            let w = h.state_mut();
            for id in w.state.folders.keys() { w.known = w.known.clone().refused(*id, Command::Set { chat: chat(0), setting: Setting::Folders(vec![]) }, Problem::NotTrusted { folder: "far".into() }); }
            // Meanwhile one was taken out and one added.
            line(&mut w.known, folders(&["kept", "since"]));
            h.run_steps(2);
            let before = told(&h).len();
            click(&mut h, answer);
            let new = told(&h).split_off(before);
            assert_eq!(new.iter().find_map(|c| match c { Command::TrustFolder { folder } => folder.to_str(), _ => None }), first);
            assert_eq!(new.last(), Some(&Command::Set { chat: chat(0), setting: Setting::Folders(then) }));
        }
    }

    /// Such as one that is gone since it was picked.
    #[test]
    fn a_folder_that_can_not_be_trusted_says_why_and_can_be_left_out() {
        for (answer, trusts, then) in [("Try again", 1, vec!["far".into()]), ("Leave it out", 0, vec![])] {
            let mut h = harness(scene::known(false), 0);
            h.state().state.post.tx.send((chat(0), Got::Folders(vec!["far".into(), "near".into()]))).unwrap();
            h.run_steps(2);
            let trust = Command::TrustFolder { folder: "far".into() };
            let asks = |w: &mut World, known: Known| w.known = w.state.folders.keys().fold(known, |k, id| k.refused(*id, Command::Set { chat: chat(0), setting: Setting::Folders(vec![]) }, Problem::NotTrusted { folder: "far".into() }));
            // It didn't work in another chat either, but here nobody was asked yet.
            let known = h.state().known.clone().refused(CommandId::new(), trust.clone(), Problem::NotThere { what: "folder".into() });
            asks(h.state_mut(), known.clone());
            h.run_steps(2);
            click(&mut h, "I trust it");
            let tried = *h.state().state.trust.values().next().unwrap();
            let known = known.refused(tried, trust.clone(), Problem::NotThere { what: "folder".into() });
            // Also when it is another change that is refused, one that was on its way already.
            h.state_mut().known = known.clone().refused(CommandId::new(), Command::Set { chat: chat(0), setting: Setting::Folders(vec![]) }, Problem::NotTrusted { folder: "far".into() });
            h.run_steps(2);
            h.get_by_label_contains("far can't be trusted: there is no such folder.");
            asks(h.state_mut(), known);
            h.run_steps(2);
            h.get_by_label_contains("far can't be trusted: there is no such folder.");
            assert!(h.query_by_label_contains("Do you trust").is_none(), "the same question again, without a word");
            let before = told(&h).len();
            click(&mut h, answer);
            let new = told(&h).split_off(before);
            assert_eq!(new.iter().filter(|c| **c == trust).count(), trusts);
            assert_eq!(new.last(), Some(&Command::Set { chat: chat(0), setting: Setting::Folders([then, vec!["near".into()]].concat()) }));
        }
    }

    #[test]
    fn a_folder_is_asked_about_anew_after_an_engine_that_did_not_answer() {
        let mut h = harness(scene::known(false), 0);
        let set = Command::Set { chat: chat(0), setting: Setting::Folders(vec!["far".into()]) };
        let mut known = h.state().known.clone();
        let id = known.ask_made_up(Command::TrustFolder { folder: "far".into() }, How::NoAnswer);
        h.state_mut().state.trust.insert((chat(0), "far".into()), id);
        h.state_mut().known = known.clone();
        h.state_mut().known.ask_made_up(set.clone(), How::NoAnswer);
        h.run_steps(2);
        click(&mut h, "OK");
        h.state_mut().known = known.refused(CommandId::new(), set, Problem::NotTrusted { folder: "far".into() });
        h.run_steps(2);
        h.get_by_label_contains("Do you trust far?");
    }

    #[test]
    fn what_the_engine_keeps_is_not_written_over_unread() {
        let mut known = scene::known(false);
        let settings = known.settings.take();
        let mut h = harness(known, 4);
        write(&mut h, "new");
        h.run_steps(30);
        assert!(told(&h).is_empty());
        let mut all = (*settings.unwrap()).clone();
        all.insert(name(chat(4)), serde_json::json!({ "text": "old" }));
        all.insert(name(chat(5)), serde_json::json!([1]));
        all.insert(name(ChatId::new()), serde_json::json!({ "text": "of a deleted chat" }));
        h.state_mut().known.settings = Some(Arc::new(all));
        h.run_steps(20);
        assert_eq!(draft(&mut h).typed, "old\n\nnew");
        assert_eq!(kept(&h).settings.unwrap().len(), 2);
        h.state_mut().chat = chat(5);
        h.run_steps(2);
        write(&mut h, "other");
        h.run_steps(20);
        assert_eq!(kept(&h).settings.unwrap()[&name(chat(5))], serde_json::json!([1]));
        h.get_by_label_contains("can't be read");
    }

    #[test]
    fn one_that_is_too_long_does_not_stop_the_other_settings() {
        let mut h = harness(scene::known(false), 4);
        write(&mut h, &"long ".repeat(50_000));
        h.run_steps(15);
        assert!(told(&h).is_empty());
        h.get_by_label_contains("too long");
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(sent(&h).len(), 1);
        assert!(h.query_by_label_contains("too long").is_none());
    }

    #[test]
    fn files_and_pictures_go_with_it() {
        let folder = tempfile::tempdir().unwrap();
        let at = |name: &str, bytes: &[u8]| { let p = folder.path().join(name); std::fs::write(&p, bytes).unwrap(); p };
        let image = png(2, 1, vec![9; 8]).unwrap();
        let (note, shot, fake) = (at("note.txt", b"hello"), at("shot.dat", b"\x89PNG\r\n\x1a\n...."), at("fake.png", b"none"));
        let all = [note, shot, fake, folder.path().to_owned(), folder.path().join("gone")];
        let kinds = |images| files(&all, images).iter().map(|f| match f { Ok(Found::Path(_)) => 'p', Ok(Found::Picture { .. }) => 'i', Err(_) => 'e' }).collect::<String>();
        assert_eq!((kinds(true), kinds(false)), ("pippe".into(), "ppppp".into()));
        assert!(image.base64.starts_with("iVBORw0KGgo") && image.base64.len().is_multiple_of(4));

        let mut h = harness(scene::known(false), 7);
        h.input_mut().dropped_files = vec![egui::DroppedFile { path: Some(all[0].clone()), ..Default::default() }];
        h.step();
        h.input_mut().dropped_files.clear();
        write(&mut h, "look");
        // It waits for the file.
        press(&mut h, Modifiers::NONE, Key::Enter);
        for _ in 0..200 { if !sent(&h).is_empty() { break; } std::thread::sleep(Duration::from_millis(10)); h.run_steps(1); }
        assert_eq!(sent(&h), [("look".into(), 1, When::Soon)]);

        // A picture goes to the engine first, and the message only once it is there.
        let c = h.state().chat;
        h.state().state.post.tx.send((c, Got::Read(vec![Ok(Found::Picture { shown: "shot.png".into(), image })]))).unwrap();
        h.run_steps(2);
        assert!(matches!(told(&h).last(), Some(Command::AddImage { .. })));
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(sent(&h).len(), 1);
        let d = draft(&mut h);
        let shot = d.adding.pop().unwrap();
        assert!(!d.picture(&shot, &How::OnItsWay, 0.0) && d.picture(&shot, &How::Done(Reply::Image { name: "abc".into() }), 0.0));
        h.run_steps(2);
        assert_eq!(sent(&h).last(), Some(&(String::new(), 1, When::Soon)));

        // One that is refused holds the message back, and says why.
        write(&mut h, "with it");
        let d = draft(&mut h);
        d.wants = Some(When::Soon);
        assert!(d.picture(&shot, &How::Refused(Problem::CannotDo), 0.0));
        h.run_steps(2);
        assert_eq!(sent(&h).len(), 2);
        h.get_by_label_contains("shot.png: this agent can't do that");
        click(&mut h, "OK");
        assert!(h.query_by_label_contains("shot.png").is_none());
    }

    #[test]
    fn a_file_is_taken_out_by_a_click() {
        let mut h = harness(scene::known(false), 7);
        for n in ["a.txt", "b.txt"] { for _ in 0..2 { draft(&mut h).add(Attachment::Path { path: n.into() }, n.into(), 0, 0.0); } }
        h.run_steps(2);
        click(&mut h, "a.txt  ×");
        assert_eq!(draft(&mut h).with.iter().map(|w| w.shown.as_str()).collect::<Vec<_>>(), ["b.txt"]);
        assert_eq!(short("a very long name of a file.txt", 12), "a ve…ile.txt");
    }

    #[test]
    fn a_key_that_brings_no_text_means_a_picture() {
        let key = |pressed| Input::Key { key: Key::V, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        let mut v = false;
        assert!(!copied_no_text(&[key(true)], &mut v) && !copied_no_text(&[key(false)], &mut v), "a letter");
        assert!(!copied_no_text(&[Input::Paste("x".into()), key(false)], &mut v), "text");
        assert!(copied_no_text(&[key(false)], &mut v));
    }

    #[test]
    fn without_an_engine_it_stays_in_the_box() {
        let mut known = scene::known(false);
        known.link = Link::Ended;
        let mut h = harness(known, 7);
        write(&mut h, "hello");
        press(&mut h, Modifiers::NONE, Key::Enter);
        assert!(sent(&h).is_empty());
        assert_eq!(draft(&mut h).typed, "hello");
    }
}
