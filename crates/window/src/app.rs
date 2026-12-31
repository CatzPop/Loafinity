//! The frame: where the list, the pages and the panes stand, what is open, and what a shortcut does. It draws no chat itself.

use crate::{chat, code, compose, here::*, keys::{self, Does}, new_chat, panes::{NARROW, Panes}, search, settings, side, system};
use egui::{Align, Context, CursorIcon, Id, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};
use loaf_core::{Millis, command::{ChatLine, Command}, ids::{ChatId, CommandId}, status::ChatState};
use loaf_look::*;
use loaf_view::{Known, Link};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc, time::{Duration, Instant}};

/// The setting that holds [`Kept`], and the kind of screen it is kept for.
const OPEN_NOW: &str = "open";
pub const SCREEN: &str = "window";
/// What was just changed gets so long to reach the engine when the window closes: on a busy PC one second was too short. Less than the 10 seconds a next
/// start waits for this one (`only_one` in `system.rs`).
/// On Linux the window is still seen meanwhile (`vanish`), but that is better than a lost draft.
const LAST_WORDS: Duration = Duration::from_secs(5);
/// Seconds: a change is kept when it stays so long, a chat counts as looked at after so long, and an engine that is away may be so for so long unsaid.
const STAYS: f64 = 1.0;
const LOOKED: f64 = 2.0;
const AWAY: f64 = 2.0;

/// What comes back at the next start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Kept { panes: Panes, list: f32 }
impl Default for Kept { fn default() -> Self { Self { panes: Panes::default(), list: LIST_WIDTH } } }

#[derive(Default)]
struct Screens { side: side::State, chat: chat::State, compose: compose::State, code: code::State, new_chat: new_chat::State, search: search::State, settings: settings::State, system: system::State }

pub struct App {
    pub engine: Engine,
    open: Kept,
    page: Page,
    /// The page that was drawn last.
    was: Option<Page>,
    /// What the engine has of `open`; `None`: not known yet, so nothing is written over it.
    kept: Option<Kept>,
    changed: Option<(Kept, f64)>,
    /// Since when there is no connection, or no settings.
    away: Option<f64>,
    unread: Option<f64>,
    /// They may still come in a moment, so no other chat flashes up meanwhile.
    waits: bool,
    /// The panes as the window opened them by itself, and whether the user did something in them before the settings came.
    alone: Panes,
    chose: bool,
    /// How wide the place of the panes is.
    wide: f32,
    /// What the keyboard is at.
    focus: Option<Id>,
    /// The same on every page, as it was drawn last; and whether the window was in the tray since then.
    keyboard: Option<Id>,
    was_hidden: bool,
    /// For so many frames it doesn't say which pane is in use: an arrow key of a shortcut moves it too.
    quiet: u8,
    /// What the bars told the engine and when, to say when it isn't done.
    told: Vec<(Command, Instant)>,
    place: Option<(ChatId, u64)>,
    /// Unseen chats on the screen: up to which event, since when, and whether the engine was told.
    looking: BTreeMap<ChatId, (u64, f64, bool)>,
    shown: Vec<ChatId>,
    rename: Option<Rename>,
    delete: Option<ChatId>,
    screens: Screens,
}

/// `begun`: the box had the keyboard.
struct Rename { chat: ChatId, typed: String, begun: bool }

/// What was clicked in the bar above a chat.
enum Bar { Tab(Tab), Split, Close, Rename, Named(String), PutAway, Reopen, Delete, DeleteNow }

impl App {
    pub fn new(engine: Engine) -> Self {
        Self { engine, open: Kept::default(), page: Page::Chats, was: None, kept: None, changed: None, away: None, unread: None, waits: false, alone: Panes::default(), chose: false, wide: f32::INFINITY, focus: None, keyboard: None, was_hidden: false, quiet: 0, told: vec![], place: None, looking: BTreeMap::new(), shown: vec![], rename: None, delete: None, screens: Screens::default() }
    }

    pub fn go(&mut self, to: Go, known: &Known) {
        match to {
            Go::Chat(c) | Go::Place(c, _) => {
                (self.page, self.place, self.chose) = (Page::Chats, None, true);
                self.open.panes.open(c);
                if let Go::Place(_, seq) = to {
                    // What was said is only there.
                    self.open.panes.tab(c, Tab::Chat);
                    self.place = Some((c, seq));
                    // Asked for only once the view follows it.
                    self.show();
                    if let Engine::Real(v) = &self.engine { v.reach(c, seq); }
                }
            }
            Go::Tab(c, tab) => { (self.page, self.chose) = (Page::Chats, true); self.open.panes.tab(c, tab); }
            Go::Page(p) => self.page = p,
            Go::Quit { stop_chats } => {
                self.keep(None);
                self.screens.compose.keep(known, &self.engine, None);
                // How the last one went is of no use any more, and would come up again after this one. Nor is one that never went out: it would still be done when an
                // engine comes, after the user said to stay.
                let on = matches!(known.link, Link::On { .. });
                if let Engine::Real(v) = &self.engine { for (id, _) in known.asked.iter().filter(|(_, a)| matches!(a.command, Command::Quit { .. }) && !(on && a.how == loaf_view::How::OnItsWay)) { v.forget(*id); } }
                self.engine.tell(Command::Quit { stop_chats });
            }
        }
        self.settle(known);
    }

    fn does(&mut self, does: Does, known: &Known) {
        let panes = &mut self.open.panes;
        let tab = |t| panes.chat().map(|c| Go::Tab(c, t));
        let go = match does {
            Does::NewChat => Some(Go::Page(Page::NewChat)),
            Does::Search => Some(Go::Page(Page::Search)),
            Does::Settings => Some(Go::Page(Page::Settings)),
            Does::Back => Some(Go::Page(Page::Chats)),
            Does::Chat => tab(Tab::Chat),
            Does::Code => tab(Tab::Code),
            Does::Console => tab(Tab::Console),
            Does::Next | Does::Previous => {
                let all = listed(known);
                let at = panes.chat().and_then(|c| all.iter().position(|x| *x == c));
                let n = match (at, does) { (Some(n), Does::Next) => n + 1, (Some(n), _) => n + all.len() - 1, (None, _) => 0 };
                (!all.is_empty()).then(|| Go::Chat(all[n % all.len()]))
            }
            Does::Split => { self.split(known); None }
            // Not behind another page, where nobody sees it.
            Does::NextPane if self.page == Page::Chats => { if panes.all.len() > 1 { panes.next(); self.chose = true; } None }
            Does::ClosePane if self.page == Page::Chats => { if panes.all.len() > 1 { panes.close(panes.on); self.chose = true; } None }
            Does::NextPane | Does::ClosePane | Does::InTheBox => None,
        };
        if let Some(go) = go { self.go(go, known); }
    }

    /// For a picture: the page for searching as it is after this search.
    pub(crate) fn searched(&mut self, with: search::State) { self.screens.search = with; }

    pub(crate) fn split(&mut self, known: &Known) {
        let panes = &mut self.open.panes;
        if panes.widths(self.wide).get(panes.on).is_some_and(|w| *w < 2.0 * NARROW) { return; }
        if let Some(c) = beside(panes, known) { panes.split(c); (self.page, self.chose) = (Page::Chats, true); }
    }

    /// Drops what is gone, and never leaves nothing open while there is a chat.
    fn settle(&mut self, known: &Known) {
        if !known.told { return; }
        self.open.panes.keep(|c| known.chats.contains_key(&c));
        if self.open.panes.all.is_empty() && !self.waits && let Some(c) = listed(known).first() { self.open.panes.open(*c); self.alone = self.open.panes.clone(); }
        self.place = self.place.filter(|(c, _)| self.open.panes.has(*c));
        if self.delete.is_some_and(|c| !self.open.panes.has(c)) { self.delete = None; }
        if self.rename.as_ref().is_some_and(|r| !self.open.panes.has(r.chat)) { self.rename = None; }
    }

    /// Tells the view which chats are on the screen.
    fn show(&mut self) {
        let now: Vec<_> = self.open.panes.all.iter().map(|p| p.chat).collect();
        if now != self.shown { if let Engine::Real(v) = &self.engine { v.show(now.iter().copied()); } self.shown = now; }
    }

    /// Brings back what was open, once the engine told it.
    fn bring_back(&mut self, ctx: &Context, known: &Known, time: f64) {
        if self.kept.is_some() { return; }
        match &known.settings {
            Some(s) => {
                // Something that isn't understood is as good as nothing: it's only which chats were open.
                let kept: Kept = s.get(OPEN_NOW).and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default();
                // What the user did meanwhile stays; what the window did by itself doesn't.
                if !self.chose && self.open.panes == self.alone && !kept.panes.all.is_empty() { self.open.panes = kept.panes.clone(); }
                if self.open.list == LIST_WIDTH { self.open.list = kept.list; }
                (self.kept, self.unread, self.waits) = (Some(kept), None, false);
            }
            None if known.told => {
                let left = AWAY - (time - *self.unread.get_or_insert(time));
                self.waits = left > 0.0;
                if self.waits { ctx.request_repaint_after(Duration::from_secs_f64(left)); }
            }
            None => {}
        }
    }

    /// Lets the engine keep what is open, when it stays like this for a moment. `now`: at once, as the window closes.
    pub fn keep(&mut self, ctx: Option<&Context>) {
        let Some(kept) = self.kept.as_mut().filter(|k| **k != self.open) else { self.changed = None; return };
        if let Some(ctx) = ctx {
            let time = ctx.input(|i| i.time);
            if self.changed.as_ref().is_none_or(|c| c.0 != self.open) { self.changed = Some((self.open.clone(), time)); }
            let left = STAYS - self.changed.as_ref().map_or(0.0, |c| time - c.1);
            if left > 0.0 { return ctx.request_repaint_after(Duration::from_secs_f64(left)); }
        }
        *kept = self.open.clone();
        self.changed = None;
        self.engine.tell(Command::KeepSetting { screen: SCREEN.into(), name: OPEN_NOW.into(), value: serde_json::to_value(&self.open).ok() });
    }

    /// The window is closed. Chats go on.
    pub fn end(mut self) {
        self.keep(None);
        if let Engine::Real(v) = &self.engine { self.screens.compose.keep(&v.known(), &self.engine, None); }
        if let Engine::Real(v) = self.engine {
            // Nobody is left to read these answers, and an agent can take long.
            for (id, _) in v.known().asked.iter().filter(|(_, a)| matches!(a.command, Command::AskAgent { .. } | Command::Search { .. })) { v.forget(*id); }
            let gone = matches!(v.known().link, Link::Trouble { .. } | Link::Ended); v.finish(if gone { Duration::from_secs(1) } else { LAST_WORDS });
        }
    }

    pub fn frame(&mut self, ctx: &Context, known: &Known, now: Millis) {
        let time = ctx.input(|i| i.time);
        self.bring_back(ctx, known, time);
        self.settle(known);
        let first = known.told && known.chats.is_empty() && known.projects.is_empty();
        for does in keys::pressed(ctx, self.page != Page::Chats && !egui::Popup::is_any_open(ctx)) { self.quiet = 3; self.does(does, known); }
        // Without a chat there is only the page for a new one.
        let page = if self.page == Page::Chats && self.open.panes.all.is_empty() && !self.waits { Page::NewChat } else { self.page };
        let just_opened = self.was != Some(page);

        let mut here = Here { known, engine: &self.engine, now, first, page, just_opened, open: (page == Page::Chats).then(|| self.open.panes.chat()).flatten(), place: self.place, arrived: false, go: vec![] };
        let (mut bars, mut place) = (vec![], Rect::NOTHING);
        let was_away = self.screens.system.hidden();
        self.screens.system.frame(ctx, &mut here);
        // The frame in which it goes to the tray is still a whole one: a click on "Start" just before the one on the cross can be in it too.
        // Not the first one after a start at login: nobody saw that page yet.
        let away = self.screens.system.hidden() && (was_away || self.was.is_none());
        self.screens.compose.frame(ctx, &here);
        if away || page != Page::NewChat { self.screens.new_chat.hear(ctx, &mut here); }
        if away {
            let go = here.go;
            self.was_hidden = true;
            for go in go { self.go(go, known); }
            self.show();
            return self.keep(Some(ctx));
        }
        // egui forgets it when it isn't drawn.
        if std::mem::take(&mut self.was_hidden) && let Some(id) = self.keyboard { ctx.memory_mut(|m| m.request_focus(id)); }
        // Before that it only says "Starting".
        if known.told { self.was = Some(page); }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BACK)).show(ctx, |ui| {
            let all = ui.max_rect();
            if !known.told { return waiting(ui, &here, all); }
            let most = (all.width() / 2.0).max(LIST_LEAST);
            let list = self.open.list.clamp(LIST_LEAST, most);
            let (left, mut right) = all.split_left_right_at_x(all.left() + list);
            ui.painter().vline(left.right() - 0.5, left.y_range(), egui::Stroke::new(1.0_f32, LINE));
            part(ui, "list", left.with_max_x(left.right() - 1.0), |ui| self.screens.side.show(ui, &mut here));

            if let Some((words, button)) = trouble(known, &mut self.away, time, ctx) {
                let used = part(ui, "trouble", right.shrink2(vec2(EDGES, 12.0)), |ui| {
                    if notice(ui, &words, button.map(|b| (Kind::Normal, b)).as_slice()).is_some() { here.again(); }
                    ui.min_rect().height()
                });
                right.min.y += used + 24.0;
            }
            if let Some((id, words)) = refused(known, &self.told) {
                let used = part(ui, "refused", right.shrink2(vec2(EDGES, 12.0)), |ui| {
                    if notice(ui, &words, &[(Kind::Normal, "OK")]).is_some() { here.forget(id); self.told.retain(|t| known.asked.get(&id).is_none_or(|a| a.command != t.0)); }
                    ui.min_rect().height()
                });
                right.min.y += used + 24.0;
            }
            place = right;
            let s = &mut self.screens;
            match page {
                Page::NewChat => part(ui, "new chat", right, |ui| s.new_chat.show(ui, &mut here)),
                Page::Search => part(ui, "search", right, |ui| s.search.show(ui, &mut here)),
                Page::Settings => part(ui, "settings", right, |ui| s.settings.show(ui, &mut here)),
                Page::Chats => bars = panes(ui, right, &mut self.open.panes, s, &mut here, &mut self.rename, &mut self.delete),
            }
            // Last, so it lies above what is beside it.
            if let Some(x) = border(ui, "list border", left.right(), left.y_range(), || self.open.list = LIST_WIDTH) { self.open.list = (x - all.left()).clamp(LIST_LEAST, most); }
        });
        let (go, arrived) = (here.go, here.arrived);
        self.wide = place.width();
        if page == Page::Chats { self.at_a_pane(ctx, place); }
        self.keyboard = ctx.memory(|m| m.focused());
        if arrived { self.place = None; }
        for (chat, bar) in bars { self.bar(chat, bar, known); }
        for go in go { self.go(go, known); }
        self.show();
        self.look(ctx, known, page, time);
        self.keep(Some(ctx));
        // What was clicked shows now, not when the mouse moves again.
        if ctx.input(|i| i.pointer.any_click() || i.events.iter().any(|e| matches!(e, egui::Event::Key { .. }))) { ctx.request_repaint(); }
    }

    fn tell(&mut self, command: Command, known: &Known) {
        // Tried again: how it went the last time is of no use any more.
        if let Engine::Real(v) = &self.engine { for (id, _) in known.asked.iter().filter(|(_, a)| again(&a.command, &command) && a.how != loaf_view::How::OnItsWay) { v.forget(*id); } }
        self.told.retain(|t| !again(&t.0, &command));
        self.told.push((command.clone(), Instant::now()));
        self.engine.tell(command);
    }

    /// The pane where the keyboard went to is the one in use, and one that is clicked or typed in was chosen by the user.
    fn at_a_pane(&mut self, ctx: &Context, place: Rect) {
        let focus = ctx.memory(|m| m.focused());
        let (pressed, typed) = ctx.input(|i| (i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|p| place.contains(p)), i.events.iter().any(|e| matches!(e, egui::Event::Text(_)))));
        // What is typed in the list changes no pane.
        let at = focus.and_then(|id| ctx.read_response(id));
        // Where all of a click came in this frame, only asking takes the keyboard out of a box that just got it, as after "Send".
        if let Some(id) = focus { ctx.memory_mut(|m| if !m.has_focus(id) { m.request_focus(id); }); }
        let typed = typed && at.as_ref().is_some_and(|r| place.contains(r.rect.center()));
        if !self.open.panes.all.is_empty() && (pressed || typed) { self.chose = true; }
        self.quiet = self.quiet.saturating_sub(1);
        if std::mem::replace(&mut self.focus, focus) == focus || self.quiet > 0 { return; }
        // An open list lies above another pane than its own.
        let Some(r) = at.filter(|r| r.layer_id.order == egui::Order::Background && place.contains(r.rect.center())) else { return };
        let mut x = place.left();
        for (n, width) in self.open.panes.widths(place.width()).into_iter().enumerate() {
            x += width;
            if r.rect.center().x < x { self.open.panes.on = n; return; }
        }
    }

    fn bar(&mut self, chat: ChatId, bar: Bar, known: &Known) {
        match bar {
            Bar::Tab(tab) => self.open.panes.tab(chat, tab),
            Bar::Split => { self.open.panes.open(chat); self.split(known); }
            Bar::Close => if let Some(n) = self.open.panes.all.iter().position(|p| p.chat == chat) { self.open.panes.close(n); },
            Bar::Rename => self.rename = known.chats.get(&chat).map(|c| Rename { chat, typed: c.title.clone(), begun: false }),
            Bar::PutAway => {
                self.tell(Command::Close { chat }, known);
                // On to the next one, as nobody looks at a chat that was put away.
                if let Some(c) = beside(&self.open.panes, known) { self.open.panes.open(c); }
            }
            // This also starts the agent: the engine knows no other way than this or a message. It costs no tokens, an idle agent is ended again after a
            // while, and who reopens a chat mostly wants to go on with it.
            Bar::Reopen => { self.engine.tell(Command::Resume { chat }); }
            Bar::Named(title) => self.tell(Command::Rename { chat, title }, known),
            Bar::DeleteNow => self.tell(Command::Delete { chat }, known),
            Bar::Delete => self.delete = Some(chat),
        }
    }

    /// A finished chat that is on the screen for a moment counts as looked at, for every screen.
    fn look(&mut self, ctx: &Context, known: &Known, page: Page, time: f64) {
        let there = page == Page::Chats && ctx.input(|i| i.focused);
        let mut now = BTreeMap::new();
        for p in self.open.panes.all.iter().filter(|p| there && p.tab == Tab::Chat) {
            let (Some(line), Some(open)) = (known.chats.get(&p.chat), known.open.get(&p.chat)) else { continue };
            if !line.unseen || !open.ready { continue; }
            let seq = open.last();
            let mut l = self.looking.get(&p.chat).copied().filter(|l| l.0 == seq).unwrap_or((seq, time, false));
            if !l.2 && time - l.1 >= LOOKED { l.2 = true; self.engine.tell(Command::Looked { chat: p.chat, seq: Some(seq) }); }
            if !l.2 { ctx.request_repaint_after(Duration::from_secs_f64(LOOKED - (time - l.1))); }
            now.insert(p.chat, l);
        }
        self.looking = now;
    }
}

const LIST_LEAST: f32 = 220.0;

/// The chats that aren't closed, in the order of the list.
fn listed(known: &Known) -> Vec<ChatId> { known.list.your_turn.iter().chain(known.list.projects.iter().flat_map(|g| &g.chats)).map(|c| c.id).collect() }
/// The first one that isn't open yet.
fn beside(panes: &Panes, known: &Known) -> Option<ChatId> { listed(known).into_iter().find(|c| !panes.has(*c)) }

/// Draws `add` in its own place, and nothing outside of it.
fn part<R>(ui: &mut Ui, id: impl std::hash::Hash, place: Rect, add: impl FnOnce(&mut Ui) -> R) -> R {
    let mut ui = ui.new_child(UiBuilder::new().id_salt(id).max_rect(place).layout(Layout::top_down(Align::Min)));
    ui.shrink_clip_rect(place);
    add(&mut ui)
}

/// A border to drag: gives where it should be. Two clicks: `back` to how it was.
fn border(ui: &Ui, id: impl std::hash::Hash, x: f32, y: egui::Rangef, back: impl FnOnce()) -> Option<f32> {
    let r = ui.interact(Rect::from_x_y_ranges(x - 3.0..=x + 3.0, y), ui.id().with(id), Sense::click_and_drag()).on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal);
    if r.double_clicked() { back(); }
    r.dragged().then(|| r.interact_pointer_pos()).flatten().map(|p| p.x)
}

/// Before any engine told anything: an empty list would be a lie.
fn waiting(ui: &mut Ui, here: &Here, all: Rect) {
    // Without a word it would go out much later, when there is an engine again.
    if settings::quit_trouble(here.known).is_some() { return part(ui, "quit", Rect::from_center_size(all.center(), vec2(all.width().min(620.0) - 2.0 * EDGES, 140.0)), |ui| { settings::quit_notice(ui, here); }); }
    part(ui, "waiting", Rect::from_center_size(all.center(), vec2(all.width().min(620.0) - 2.0 * EDGES, 140.0)), |ui| match &here.known.link {
        Link::Trouble { why } => {
            ui.label(title("The engine isn't there"));
            ui.add_space(8.0);
            ui.label(text("It runs your chats and keeps what was said. Without it nothing can be shown."));
            ui.label(side(format!("Why: {why}")));
            ui.add_space(16.0);
            if button(ui, Kind::Main, "Try again").clicked() { here.again(); }
        }
        Link::Ended => { ui.label(title("Loafinity has quit")); ui.add_space(16.0); if button(ui, Kind::Main, "Start again").clicked() { here.again(); } }
        Link::Coming | Link::On { .. } => { ui.vertical_centered(|ui| { ui.add_space(50.0); ui.label(side("Starting")) }); }
    });
}

/// What to say above the chats while there is no engine, and the button when the user can do something.
fn trouble(known: &Known, away: &mut Option<f64>, time: f64, ctx: &Context) -> Option<(String, Option<&'static str>)> {
    match &known.link {
        Link::On { .. } => { *away = None; None }
        Link::Trouble { why } => Some((format!("The engine isn't there, so nothing here is new and nothing goes out. Why: {why}"), Some("Try again"))),
        Link::Ended => Some(("The engine has quit. What is shown here is from before that.".into(), Some("Start again"))),
        Link::Coming => {
            let left = AWAY - (time - *away.get_or_insert(time));
            if left > 0.0 { ctx.request_repaint_after(Duration::from_secs_f64(left)); return None; }
            Some(("Looking for the engine. What you write goes out when it is there.".into(), None))
        }
    }
}

fn panes(ui: &mut Ui, all: Rect, open: &mut Panes, s: &mut Screens, here: &mut Here, rename: &mut Option<Rename>, delete: &mut Option<ChatId>) -> Vec<(ChatId, Bar)> {
    let mut bars = vec![];
    let widths = open.widths(all.width());
    let split = beside(open, here.known).is_some();
    let mut x = all.left();
    for (n, (p, width)) in open.all.clone().into_iter().zip(&widths).enumerate() {
        let place = Rect::from_min_max(pos2(x, all.top()), pos2(x + width, all.bottom()));
        x = place.right();
        let Some(line) = here.known.chats.get(&p.chat) else { continue };
        // A click anywhere in it, but not in a list that lies above it.
        if ui.rect_contains_pointer(place) && ui.input(|i| i.pointer.any_pressed()) { open.on = n; }
        let inner = if n > 0 { ui.painter().vline(place.left() + 0.5, place.y_range(), egui::Stroke::new(1.0_f32, LINE)); place.with_min_x(place.left() + 1.0) } else { place };
        // By the chat, so what is typed or folded stays with it.
        part(ui, p.chat, inner, |ui| {
            let how = How { tab: p.tab, on: open.on == n, alone: widths.len() == 1, split: split && *width >= 2.0 * NARROW };
            if let Some(b) = bar(ui, here, line, how, rename) { bars.push((p.chat, b)); }
            if *delete == Some(p.chat) { egui::Frame::new().inner_margin(egui::Margin::symmetric(EDGES as i8, 12)).show(ui, |ui| {
                match notice(ui, "Delete this chat and all that was said in it? This can't be undone.", &[(Kind::Normal, "Delete"), (Kind::Main, "Keep")]) {
                    Some(0) => { bars.push((p.chat, Bar::DeleteNow)); *delete = None; }
                    Some(_) => *delete = None,
                    None => {}
                }
            }); }
            let id = ui.id();
            match p.tab {
                Tab::Chat => {
                    egui::TopBottomPanel::bottom(id.with("compose")).frame(egui::Frame::new()).show_separator_line(false).resizable(false).show_inside(ui, |ui| s.compose.show(ui, here, line));
                    egui::CentralPanel::default().frame(egui::Frame::new()).show_inside(ui, |ui| s.chat.show(ui, here, line));
                }
                tab => s.code.show(ui, here, line, tab),
            }
        });
    }
    let mut x = all.left();
    for (n, width) in widths.iter().enumerate().take(widths.len().saturating_sub(1)) {
        let left = x;
        x += width;
        let mut even = false;
        if let Some(to) = border(ui, ("pane border", n), x, all.y_range(), || even = true) { open.drag(n, to - left, all.width()); }
        if even { for p in &mut open.all { p.share = 1.0; } }
    }
    bars
}

struct How { tab: Tab, on: bool, alone: bool, split: bool }

/// The bar above a chat: its name, its state, the tabs, and what can be done with all of it.
fn bar(ui: &mut Ui, here: &Here, line: &Arc<ChatLine>, how: How, rename: &mut Option<Rename>) -> Option<Bar> {
    let mut done = None;
    top(ui, mark(line), line.paused, |ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        if how.alone {
            let closed = line.state == ChatState::Closed;
            match more(ui, &["Rename", if closed { "Reopen" } else { "Close chat" }, "Delete"]) { Some(0) => done = Some(Bar::Rename), Some(1) => done = Some(if closed { Bar::Reopen } else { Bar::PutAway }), Some(_) => done = Some(Bar::Delete), None => {} }
        } else if link(ui, "Close", false).on_hover_text(text("Only this side: the chat goes on")).clicked() { done = Some(Bar::Close); }
        if how.split && link(ui, "Split", false).clicked() { done = Some(Bar::Split); }
        if how.alone && let Some(n) = line.tokens.context.or_else(|| line.tokens.input.map(|n| n + line.tokens.output.unwrap_or(0))) { ui.label(side(tokens(n))); }
        for tab in Tab::ALL.into_iter().rev() { if link(ui, tab.word(), how.tab == tab).clicked() { done = Some(Bar::Tab(tab)); } }

        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            if let Some(n) = rename.as_mut().filter(|r| r.chat == line.id) {
                let r = Input { id: Id::new(("rename", line.id)), hint: "Name", lines: 0, enter_ends: true }.show(ui, &mut n.typed);
                let name = n.typed.trim();
                if r.enter && !name.is_empty() && name != line.title { done = Some(Bar::Named(name.into())); }
                let over = r.enter || n.begun && r.text.lost_focus();
                if !std::mem::replace(&mut n.begun, true) { r.text.request_focus(); }
                if over { *rename = None; }
                return;
            }
            // The state is always whole, the name gives way last.
            let word = text(word(line)).color(mark(line).text_colour());
            let wide = |ui: &Ui, t: egui::RichText| egui::WidgetText::from(t).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x + 16.0;
            let free = ui.available_width() - wide(ui, word.clone());
            let name = if how.alone || how.on { strong(&line.title) } else { strong(&line.title).color(SIDE) };
            let name_wide = wide(ui, name.clone()).min(free);
            let cut = |ui: &mut Ui, wide: f32, t| ui.scope(|ui| { ui.set_max_width(wide - 16.0); ui.add(egui::Label::new(t).truncate()) });
            if name_wide > 40.0 { cut(ui, name_wide, name); }
            let agent = here.agent(line);
            let whose = if how.alone && !here.project(line).is_empty() { format!("{}, {agent}", here.project(line)) } else { agent.to_owned() };
            if free - name_wide > 50.0 { let w = wide(ui, side(&whose)).min(free - name_wide); cut(ui, w, side(whose)); }
            ui.label(word);
        });
    }));
    done
}

/// A word with an arrow that opens a list of things to do. (`choice` is as wide as its widest and marks one of them.)
fn more(ui: &mut Ui, all: &[&str]) -> Option<usize> {
    ui.spacing_mut().item_spacing.x = 6.0;
    let (arrow, _) = ui.allocate_exact_size(vec2(8.0, 4.0), Sense::hover());
    let r = link(ui, "More", egui::Popup::is_id_open(ui.ctx(), Id::new("more")));
    let colour = if r.hovered() || egui::Popup::is_id_open(ui.ctx(), Id::new("more")) { TEXT } else { SIDE };
    ui.painter().line(vec![arrow.left_top(), arrow.center_bottom(), arrow.right_top()], egui::Stroke::new(1.5_f32, colour));
    ui.spacing_mut().item_spacing.x = 16.0;
    ui.add_space(10.0);
    let picked = egui::Popup::menu(&r).id(Id::new("more")).gap(4.0).frame(egui::Frame::NONE).show(|ui| choice_list(ui, all, usize::MAX)).and_then(|l| l.inner);
    // A click closes it by itself, a key doesn't.
    if picked.is_some() { egui::Popup::close_id(ui.ctx(), Id::new("more")); }
    picked
}

/// Whether the second one is the user trying the first again.
fn again(a: &Command, b: &Command) -> bool {
    use Command as C;
    matches!((a, b), (C::Close { chat: a }, C::Close { chat: b }) | (C::Delete { chat: a }, C::Delete { chat: b }) | (C::Rename { chat: a, .. }, C::Rename { chat: b, .. }) if a == b)
}

/// What the bars told and the engine didn't do, the oldest first. It stands above the page, because that chat may not be open any more. The screens say
/// it of what they told themselves, and the chat of `Resume`.
fn refused(known: &Known, told: &[(Command, Instant)]) -> Option<(CommandId, String)> {
    known.asked.iter().filter(|(_, a)| told.iter().any(|t| t.0 == a.command && t.1 <= a.since)).find_map(|(id, a)| {
        let (chat, what) = match &a.command { Command::Close { chat } => (chat, "closed"), Command::Delete { chat } => (chat, "deleted"), Command::Rename { chat, .. } => (chat, "renamed"), _ => return None };
        let name = known.chats.get(chat).map_or("A chat", |c| &c.title);
        match &a.how {
            loaf_view::How::Refused(why) => Some((*id, format!("{name}: it isn't {what}. Why: {why}"))),
            loaf_view::How::NoAnswer => Some((*id, format!("{name}: the engine didn't say whether it is {what}."))),
            _ => None,
        }
    })
}

fn tokens(n: u64) -> String { if n < 1000 { format!("{n} tokens") } else if n < 1_000_000 { format!("{}k tokens", n / 1000) } else { format!("{:.1}M tokens", n as f64 / 1e6) } }
