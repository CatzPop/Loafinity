//! The list of chats on the left: "Your turn" with what each chat wants and a button for it, then the projects with their chats. Below it the fullest limit
//! and what counts for all chats.
//!
//! Each frame the whole list is laid out as [`Item`]s, which only takes adding up heights, and only what is in sight is drawn. With 1,000 chats a frame takes
//! 0.25 ms, and 95 of 100 stay under 1.3 ms (a release build, measured with other builds running). `a_thousand_chats_stay_quick`
//! measures it.
//!
//! Two things guard the user's answers. "Allow" is only offered when all that would be allowed can be read right there, else the button opens the chat. And
//! it does nothing in the first half second at a place on the screen, so the second click of a double click never allows what came there meanwhile.

use crate::{chat::clean, here::*, settings};
use egui::{Align, CursorIcon, Galley, Id, Key as Press, Layout, Rect, Sense, TextWrapMode, Ui, UiBuilder, WidgetInfo, WidgetText, WidgetType, pos2, vec2};
use jiff::{Timestamp, tz::TimeZone};
use loaf_core::{Millis, command::{ChatLine, Command, Problem, Project, Reply}, event::{Answer, AskWhat, ChoiceKind, Need}, ids::*, status::ChatState};
use loaf_look::*;
use loaf_view::{GitLine, Group, How, Known};
use std::{collections::HashMap, path::PathBuf, sync::{Arc, mpsc::{Receiver, TryRecvError, channel}}, time::Duration};

/// Left and right of what is in a line, and where the text of a chat's line begins.
const SIDES: f32 = 12.0;
const TEXT_AT: f32 = SIDES + MARK + GAP;
/// How high the lines are that aren't a [`Row`].
const LABEL: f32 = 33.0;
const HEAD: f32 = 40.0;
const RENAME: f32 = 54.0;
const LINKS: f32 = 43.0;
/// So much more is drawn above and below what is in sight, so the keyboard gets to the next line.
const MORE: f32 = 80.0;

/// Seconds a line is on its way to a new place, as in `loaf_look::glide`.
const GLIDES: f64 = 0.4;
/// So long a question must have stood at its place before "Allow" counts.
const STEADY: f64 = 0.5;
/// So long something counts as told while the engine says nothing about it yet.
const TOLD: f64 = 2.0;
/// What can be allowed from the list is at most so many lines, and never longer than this.
const LINES_MOST: usize = 4;
const LONG: usize = 400;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter { #[default] All, NeedsMe, Working }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key { Chat(ChatId), Project(ProjectId), Other(u8) }

/// How an item was in the frame before.
struct Was {
    y: f32,
    /// Where it was before its last move, and when that was.
    from: f32,
    moved: f64,
    drawn: bool,
    mark: Option<Mark>,
    /// When it came in this state.
    since: Option<f64>,
    ask: Option<AskId>,
    /// Where it is on the screen, and since when the same question is there.
    on_screen: f32,
    still: f64,
    frame: u64,
}

/// An order of the projects the engine may not have told back yet.
struct Order { all: Vec<ProjectId>, command: CommandId, since: f64 }

struct Rename { project: ProjectId, name: String, begun: bool }

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    filter: Filter,
    only: Option<ProjectId>,
    /// Shows closed chats, and projects without chats.
    closed: bool,
    folded: bool,
    was: HashMap<Key, Was>,
    frame: u64,
    open: Option<ChatId>,
    rename: Option<Rename>,
    drag: Option<ProjectId>,
    order: Option<Order>,
    answered: Vec<(AskId, f64)>,
    /// What was told from here, to say so when it goes wrong.
    told: Vec<(CommandId, f64)>,
    /// The folder the user is picking.
    picking: Option<Receiver<Option<PathBuf>>>,
}

/// One thing in the scrolling part.
enum Item<'a> {
    YourTurn { any: bool },
    /// Chats that wait for the user and that the filter hides: a filter never hides that there are any.
    Hidden(usize),
    Only(&'a str),
    Chat(&'a Arc<ChatLine>, Option<Wants>),
    /// Among those that can be put in another order, or a folded one.
    Project { project: &'a Arc<Project>, ordered: bool },
    NothingWorks,
    Folded(usize),
    /// Add a project, and closed chats: so many.
    Links(usize),
}

struct Placed<'a> { key: Key, y: f32, high: f32, item: Item<'a> }

/// What a chat wants of the user, below its line.
struct Wants { words: Vec<Arc<Galley>>, button: &'static str, does: Does }
#[derive(Clone)]
enum Does { Allow { ask: AskId, choice: String }, Open }

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        egui::Frame::new().inner_margin(LIST_MARGIN).show(ui, |ui| {
            let time = ui.input(|i| i.time);
            across(ui, 14.0, |ui| {
                ui.label(strong("Loafinity"));
                if here.first { return; }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if link(ui, "New chat", true).clicked() { here.go(Go::Page(Page::NewChat)); }
                    if link(ui, "Search", here.page == Page::Search).clicked() { here.go(Go::Page(Page::Search)); }
                });
            });
            ui.add_space(10.0);
            if here.first { return across(ui, 0.0, |ui| { ui.label(side("Your chats will be listed here.")); }); }
            across(ui, 16.0, |ui| for (words, f) in [("All", Filter::All), ("Needs me", Filter::NeedsMe), ("Working", Filter::Working)] {
                if link(ui, words, self.filter == f).clicked() { self.filter = f; }
            });
            ui.add_space(8.0);
            self.picked(here, time);
            egui::TopBottomPanel::bottom(ui.id().with("end")).frame(egui::Frame::new()).show_separator_line(false).resizable(false).show_inside(ui, |ui| self.end(ui, here, time));
            egui::ScrollArea::vertical().auto_shrink(false).show_viewport(ui, |ui, view| self.list(ui, view, here, time));
        });
    }

    fn tell(&mut self, here: &Here, command: Command, time: f64) -> CommandId {
        // Tried again: how it went the last time is of no use any more.
        self.told.retain(|(id, _)| {
            let again = failed(here.known, *id) && here.known.asked.get(id).is_some_and(|a| same(&a.command, &command));
            if again { here.forget(*id); }
            !again
        });
        // Of these the answer says which chats it didn't work for.
        let id = if matches!(command, Command::PauseAll | Command::GoOn) { here.ask(command) } else { here.tell(command) };
        self.told.push((id, time));
        id
    }

    // The list

    fn list(&mut self, ui: &mut Ui, view: Rect, here: &mut Here, time: f64) {
        let known = here.known;
        if self.only.is_some_and(|p| known.projects.get(&p).is_none_or(|p| p.removed)) { self.only = None; }
        if self.rename.as_ref().is_some_and(|r| !known.projects.contains_key(&r.project)) { self.rename = None; }
        if self.order.as_ref().is_some_and(|o| in_order(known) == o.all || failed(known, o.command) || time - o.since > TOLD && !on_its_way(known, o.command)) { self.order = None; }
        self.answered.retain(|a| time - a.1 < TOLD);

        let (items, high) = self.items(ui, known);
        ui.set_min_height(high);
        let (top, width) = (ui.max_rect().min, ui.available_width());
        let place = |y: f32, high: f32| Rect::from_min_size(top + vec2(0.0, y), vec2(width, high));
        // Only the user's own choice of another chat brings it in sight; the list doesn't run after a chat.
        let find = (here.open != self.open).then_some(here.open).flatten();
        self.open = here.open;
        let seen = |y: f32, high: f32| y + high > view.top() - MORE && y < view.bottom() + MORE;
        let zone = TimeZone::system();
        let tokens = settings::tokens(known);
        let mut next: Option<Millis> = None;
        self.frame += 1;

        let ordered: Vec<(ProjectId, f32)> = items.iter().filter_map(|i| if let Item::Project { project, ordered: true } = &i.item { Some((project.id, i.y)) } else { None }).collect();
        // Below the last project that can be moved.
        let below = items.iter().skip_while(|i| !matches!(i.item, Item::Project { ordered: true, .. })).find(|i| matches!(i.item, Item::Folded(_) | Item::Links(_))).map_or(high, |i| i.y);

        for i in &items {
            let now = if let Item::Chat(c, _) = &i.item { Some(mark(c)) } else { None };
            let ask = if let Item::Chat(c, _) = &i.item { c.asks.first().map(|a| &a.id) } else { None };
            let w = self.was.entry(i.key).or_insert_with(|| Was { y: i.y, from: i.y, moved: f64::NEG_INFINITY, drawn: false, mark: now, since: None, ask: ask.cloned(), on_screen: top.y + i.y, still: time, frame: 0 });
            if w.y != i.y { (w.from, w.y, w.moved) = (w.y, i.y, time); }
            if w.mark != now { (w.mark, w.since) = (now, Some(time)); }
            if w.ask.as_ref() != ask { (w.ask, w.still) = (ask.cloned(), time); }
            // Also when the list was scrolled, or became shorter and slid down.
            if w.on_screen != top.y + i.y { (w.on_screen, w.still) = (top.y + i.y, time); }
            w.frame = self.frame;
            let gliding = time - w.moved < GLIDES && seen(w.from, i.high);
            let held = matches!(i.key, Key::Project(p) if self.drag == Some(p));
            if !seen(i.y, i.high) && !gliding && !held { w.drawn = false; continue; }

            // Known by what it shows and not by its place, so a click stays with it when the list changes under the mouse.
            let id = Id::new(("side", i.key));
            // One that was out of sight comes in from the border it was behind.
            if !w.drawn && w.moved == time {
                let from = w.from.clamp(view.top() - i.high, view.bottom());
                glide(&mut ui.new_child(UiBuilder::new().id(id.with("from")).max_rect(place(i.y, i.high))), id, from, |_| ());
            }
            w.drawn = true;
            let (since, steady) = (w.since, time - w.still >= STEADY);
            let mut child = ui.new_child(UiBuilder::new().id(id).max_rect(place(i.y, i.high)).layout(Layout::top_down(Align::Min)));
            glide(&mut child, id, i.y, |ui| match &i.item {
                Item::YourTurn { any } => { your_turn(ui, *any); }
                Item::Hidden(n) => if amber(ui, &if self.only.is_some() && self.filter != Filter::Working { format!("Your turn: {n} in other projects") } else { format!("Your turn: {n}") }) {
                    (self.filter, self.only) = (Filter::All, None);
                },
                Item::Only(name) => across(ui, 16.0, |ui| { ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if link(ui, "Show all", false).clicked() { self.only = None; }
                    ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(egui::Label::new(text(format!("Only {name}"))).truncate()));
                }); }),
                Item::NothingWorks => across(ui, 0.0, |ui| { ui.label(side("Nothing is working")); }),
                Item::Folded(n) => across(ui, 0.0, |ui| {
                    ui.add_space(16.0);
                    if link(ui, &format!("{n} {} without chats", if *n == 1 { "project" } else { "projects" }), self.folded).clicked() { self.folded = !self.folded; }
                }),
                Item::Links(closed) => { ui.add_space(16.0); across(ui, 16.0, |ui| {
                    if link(ui, "Add project", false).clicked() { self.pick(ui, here); }
                    if *closed > 0 && link(ui, &if self.closed { "Hide closed".into() } else { format!("{closed} closed") }, false).clicked() { self.closed = !self.closed; }
                }); }
                Item::Project { project, ordered: moves } => self.project(ui, here, project, moves.then_some(&ordered), time),
                Item::Chat(c, wants) => {
                    let right = right(c, here.now, tokens, &zone);
                    if right.1 { let left = until_other(here.now.saturating_sub(c.changed)); next = Some(next.map_or(left, |n| n.min(left))); }
                    if (Row { mark: Some(mark(c)), name: &c.title, agent: here.agent(c), right: &right.0, open: here.open == Some(c.id), still: c.paused, since }).show(ui).clicked() { here.go(Go::Chat(c.id)); }
                    if let Some(w) = wants && self.wants(ui, here, c, w) { match &w.does {
                        Does::Open => { here.go(Go::Chat(c.id)); here.go(Go::Tab(c.id, Tab::Chat)); }
                        Does::Allow { ask, choice } if steady => {
                            self.answered.push((ask.clone(), time));
                            self.tell(here, Command::Answer { chat: c.id, ask: ask.clone(), answer: Answer::Choice { id: choice.clone(), reason: None } }, time);
                        }
                        Does::Allow { .. } => {}
                    } }
                }
            });
            // The keyboard went on to one that is out of sight.
            let focused = ui.ctx().memory(|m| m.focused()).and_then(|f| ui.ctx().read_response(f)).filter(|r| r.gained_focus() && child.min_rect().contains_rect(r.rect)).is_some();
            if focused { ui.scroll_to_rect(place(i.y, i.high), None); }
        }
        if let Some(i) = find.and_then(|c| items.iter().find(|i| i.key == Key::Chat(c))) { ui.scroll_to_rect(place(i.y, i.high), None); }
        if self.was.len() > items.len() { self.was.retain(|_, w| w.frame == self.frame); }
        self.dragging(ui, here, top.y, &ordered, below, time);
        // "2 min" becomes "3 min" also when nothing else happens.
        if let Some(left) = next { ui.ctx().request_repaint_after(Duration::from_millis(left)); }
        if !self.answered.is_empty() || self.order.is_some() { ui.ctx().request_repaint_after(Duration::from_secs_f64(TOLD)); }
    }

    /// All of it from top to bottom, and how high it is.
    fn items<'a>(&self, ui: &Ui, known: &'a Known) -> (Vec<Placed<'a>>, f32) {
        let list = &known.list;
        let (mut all, mut y) = (Vec::with_capacity(known.chats.len() + known.projects.len() + 8), 0.0);
        let mut add = |key, high: f32, item| { all.push(Placed { key, y, high, item }); y += high; };
        let here = |p: ProjectId| self.only.is_none_or(|o| o == p);

        if let Some(p) = self.only.and_then(|p| known.projects.get(&p)) { add(Key::Other(0), LABEL, Item::Only(&p.name)); }
        let turn = list.your_turn.iter().filter(|c| self.filter != Filter::Working && here(c.project));
        let shown = turn.clone().count();
        let hidden = list.your_turn.len() - shown;
        if hidden > 0 { add(Key::Other(1), LABEL, Item::Hidden(hidden)); }
        if self.filter != Filter::Working && (shown > 0 || hidden == 0) { add(Key::Other(2), LABEL, Item::YourTurn { any: shown > 0 }); }
        for c in turn { let w = wants(ui, c); add(Key::Chat(c.id), Row::HEIGHT + w.high(), Item::Chat(c, Some(w))); }

        let mut groups: Vec<&Group> = list.projects.iter().collect();
        if let Some(o) = &self.order { groups.sort_by_key(|g| o.all.iter().position(|p| *p == g.project.id)); }
        let heading = |p: ProjectId| if self.rename.as_ref().is_some_and(|r| r.project == p) { RENAME } else { HEAD };
        let mut works = false;
        // One alone is shown whole, also when it is among the folded ones.
        let folded = |g: &Group| self.only.is_none() && list.folded.iter().any(|f| f.project.id == g.project.id);
        let (first, last): (Vec<_>, Vec<_>) = groups.into_iter().chain(&list.folded).filter(|g| here(g.project.id)).partition(|g| !folded(g));
        for g in first {
            let chats = g.chats.iter().filter(|c| match self.filter { Filter::All => true, Filter::NeedsMe => false, Filter::Working => c.paused || matches!(c.state, ChatState::Working | ChatState::Waiting) });
            let closed = g.closed.iter().filter(|_| self.closed && self.filter == Filter::All);
            let mut chats = chats.chain(closed).peekable();
            if self.filter != Filter::All && chats.peek().is_none() { continue; }
            works = true;
            add(Key::Project(g.project.id), heading(g.project.id), Item::Project { project: &g.project, ordered: self.filter == Filter::All && self.only.is_none() });
            for c in chats { add(Key::Chat(c.id), Row::HEIGHT, Item::Chat(c, None)); }
        }
        if self.filter == Filter::Working && !works { add(Key::Other(3), LABEL, Item::NothingWorks); }
        if self.filter == Filter::All {
            if !last.is_empty() { add(Key::Other(4), LINKS, Item::Folded(last.len())); }
            for g in last.into_iter().filter(|g| self.folded || self.closed && !g.closed.is_empty()) {
                add(Key::Project(g.project.id), heading(g.project.id), Item::Project { project: &g.project, ordered: false });
                for c in g.closed.iter().filter(|_| self.closed) { add(Key::Chat(c.id), Row::HEIGHT, Item::Chat(c, None)); }
            }
            let closed = list.projects.iter().chain(&list.folded).filter(|g| here(g.project.id)).map(|g| g.closed.len()).sum();
            add(Key::Other(5), LINKS, Item::Links(closed));
        }
        (all, y)
    }

    /// Below the line of a chat: what it wants, and the button. Gives whether that was clicked.
    fn wants(&self, ui: &mut Ui, here: &Here, chat: &ChatLine, w: &Wants) -> bool {
        let (rect, all) = ui.allocate_exact_size(vec2(ui.available_width(), w.high()), Sense::hover());
        let size = button_size(ui, w.button);
        let middle = rect.top() + 5.0 + (rect.height() - 13.0) / 2.0;
        let place = Rect::from_min_size(pos2(rect.right() - SIDES - size.x, middle - size.y / 2.0), size);
        let words = Rect::from_min_size(pos2(rect.left() + TEXT_AT, middle - w.size().y / 2.0), w.size());
        let mut at = words.min;
        for w in &w.words { ui.painter().galley(at, w.clone(), TEXT); at.y += w.size().y; }
        let r = ui.interact(words, all.id.with("words"), Sense::hover());
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, all_words(chat)));
        r.on_hover_ui(|ui| { ui.label(text(all_words(chat))); });

        let mut ui = ui.new_child(UiBuilder::new().id_salt("button").max_rect(place));
        if let Does::Allow { ask, .. } = &w.does && (self.answered.iter().any(|a| a.0 == *ask) || here.known.answering(chat.id, ask).is_some_and(|(id, _)| on_its_way(here.known, id))) {
            ui.label(side("Sent"));
            return false;
        }
        button(&mut ui, Kind::Small, w.button).clicked()
    }

    // Projects

    /// The name above its chats. `ordered`: all that can be put in another order, with their places.
    fn project(&mut self, ui: &mut Ui, here: &mut Here, project: &Project, ordered: Option<&Vec<(ProjectId, f32)>>, time: f64) {
        if let Some(r) = self.rename.as_mut().filter(|r| r.project == project.id) {
            ui.add_space(8.0);
            let typed = Input { id: Id::new(("rename project", project.id)), hint: "Name", lines: 0, enter_ends: true }.show(ui, &mut r.name);
            if !std::mem::replace(&mut r.begun, true) { return typed.text.request_focus(); }
            if !typed.enter && !typed.text.lost_focus() { return; }
            let name = r.name.trim().to_owned();
            self.rename = None;
            if typed.enter && !name.is_empty() && name != project.name { self.tell(here, Command::RenameProject { project: project.id, name }, time); }
            return;
        }
        let git = here.known.git.get(&project.id).map(git_words).unwrap_or_default();
        let place = Rect::from_min_size(ui.available_rect_before_wrap().min, vec2(ui.available_width(), HEAD));
        // That something can be done with it shows under the mouse.
        let more = self.drag.is_none() && ui.rect_contains_pointer(place);
        let name = if project.name.is_empty() { "A project" } else { &project.name };
        if let Some(ordered) = ordered && ordered.len() > 1 {
            // Not for the keyboard: that has "Move up" and "Move down". Below the heading, else it would take the clicks too.
            let d = ui.interact(place, ui.id().with("drag"), Sense::DRAG);
            if d.dragged() && ui.input(|i| i.pointer.is_decidedly_dragging()) { self.drag = Some(project.id); }
        }
        let r = heading(ui, name, &if more { format!("{git}   More").trim_start().to_owned() } else { git });

        let at = ordered.and_then(|o| o.iter().position(|p| p.0 == project.id));
        let mut can = vec!["Rename", if self.only.is_some() { "Show all projects" } else { "Only this project" }];
        if at.is_some_and(|n| n > 0) { can.push("Move up"); }
        if at.is_some_and(|n| n + 1 < ordered.map_or(0, Vec::len)) { can.push("Move down"); }
        can.push("Remove from the list");
        let r = r.on_hover_cursor(CursorIcon::PointingHand);
        let picked = egui::Popup::menu(&r).gap(-6.0).frame(egui::Frame::new()).show(|ui| choice_list(ui, &can, usize::MAX)).and_then(|l| l.inner);
        let Some(picked) = picked else { return };
        // A click closes it by itself, a key doesn't.
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&r));
        match (can[picked], at, ordered) {
            ("Rename", ..) => self.rename = Some(Rename { project: project.id, name: project.name.clone(), begun: false }),
            ("Only this project", ..) => (self.only, self.filter) = (Some(project.id), Filter::All),
            ("Show all projects", ..) => self.only = None,
            ("Move up", Some(n), Some(o)) => self.put(here, project.id, o, n - 1, time),
            ("Move down", Some(n), Some(o)) => self.put(here, project.id, o, n + 2, time),
            _ => { self.tell(here, Command::RemoveProject { project: project.id }, time); }
        }
    }

    /// While a project is dragged: a line where it would come, and there it goes when it is let go.
    fn dragging(&mut self, ui: &Ui, here: &Here, top: f32, ordered: &[(ProjectId, f32)], below: f32, time: f64) {
        let Some(project) = self.drag else { return };
        let (at, down, dt) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_down(), i.stable_dt.min(0.1)));
        if ui.input(|i| i.key_pressed(Press::Escape)) || !ordered.iter().any(|o| o.0 == project) { self.drag = None; return; }
        // Escape means "back" on a page, and doesn't come here then; egui has let go of it all the same.
        if down && ui.ctx().dragged_id().is_none() { self.drag = None; return; }
        // Outside the window there is no place: it stays where it was.
        let Some(at) = at else { if !down { self.drag = None; } return };
        let places: Vec<f32> = ordered.iter().map(|o| o.1).chain([below]).collect();
        let slot = (0..places.len()).min_by(|a, b| (places[*a] + top - at.y).abs().total_cmp(&(places[*b] + top - at.y).abs())).unwrap_or(0);
        if !down { self.drag = None; return self.put(here, project, ordered, slot, time); }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        let line = Rect::from_min_size(pos2(ui.max_rect().left() + SIDES, top + places[slot] + 7.0), vec2(ui.available_width() - 2.0 * SIDES, 2.0));
        ui.painter().rect_filled(line, 1.0, TEXT);
        let clip = ui.clip_rect();
        let faster = |far: f32| (40.0 - far).clamp(0.0, 40.0) * 20.0 * dt;
        let by = faster(at.y - clip.top()) - faster(clip.bottom() - at.y);
        if by != 0.0 { ui.scroll_with_delta_animation(vec2(0.0, by), egui::style::ScrollAnimation::none()); ui.ctx().request_repaint(); }
    }

    /// Puts a project before the one that is number `slot` of those shown, or behind the last.
    fn put(&mut self, here: &Here, project: ProjectId, shown: &[(ProjectId, f32)], slot: usize, time: f64) {
        let is = |n: Option<usize>| n.and_then(|n| shown.get(n)).is_some_and(|p| p.0 == project);
        if is(Some(slot)) || is(slot.checked_sub(1)) { return; }
        // All of them are named, so those that aren't shown keep their place too.
        let mut all = self.order.as_ref().map_or_else(|| in_order(here.known), |o| o.all.clone());
        all.retain(|p| *p != project);
        let of = |n: usize| shown.get(n).and_then(|s| all.iter().position(|p| *p == s.0));
        let at = of(slot).or_else(|| of(shown.len().checked_sub(1)?).map(|n| n + 1)).unwrap_or(all.len());
        all.insert(at, project);
        let command = self.tell(here, Command::OrderProjects { projects: all.clone() }, time);
        self.order = Some(Order { all, command, since: time });
    }

    /// Lets the user pick a folder. The window goes on meanwhile.
    fn pick(&mut self, ui: &Ui, here: &Here) {
        // Never in a picture or a test, and never two.
        if matches!(here.engine, Engine::Played(_)) || self.picking.is_some() { return; }
        // Asked for on this thread, because a Mac wants that, and waited for on another.
        let folder = rfd::AsyncFileDialog::new().set_title("A folder to work in").pick_folder();
        let (tell, told) = channel();
        let ctx = ui.ctx().clone();
        let waits = std::thread::Builder::new().name("pick a folder".into()).spawn(move || {
            let _ = tell.send(pollster::block_on(folder).map(|f| f.path().to_owned()));
            ctx.request_repaint();
        });
        if waits.is_ok() { self.picking = Some(told); }
    }
    fn picked(&mut self, here: &Here, time: f64) {
        let Some(picked) = &self.picking else { return };
        match picked.try_recv() {
            Ok(folder) => {
                self.picking = None;
                // It has no chat yet, so it is among the folded ones.
                if let Some(folder) = folder { (self.folded, self.only, self.filter) = (true, None, Filter::All); self.tell(here, Command::AddProject { folder }, time); }
            }
            Err(TryRecvError::Disconnected) => self.picking = None,
            Err(TryRecvError::Empty) => {}
        }
    }

    // Below the list

    fn end(&mut self, ui: &mut Ui, here: &mut Here, time: f64) {
        egui::Frame::new().inner_margin(egui::Margin { left: SIDES as i8, right: SIDES as i8, top: 12, bottom: 0 }).show(ui, |ui| {
            let known = here.known;
            self.wrong(ui, here, time);
            if let Some((agent, l)) = known.limits(here.now).first() {
                limit(ui, &format!("{}, {}", agent.name, window(&l.window)), (l.used_percent / 100.0) as f32);
                ui.add_space(6.0);
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                if link(ui, "Settings", here.page == Page::Settings).clicked() { here.go(Go::Page(Page::Settings)); }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let asked = |told: &[(CommandId, f64)], c: &Command| told.iter().any(|t| on_its_way(known, t.0) && known.asked.get(&t.0).is_some_and(|a| a.command == *c));
                    let paused = known.chats.values().any(|c| c.paused);
                    // One that was begun after the pause can be paused too.
                    let works = known.chats.values().any(|c| !c.paused && c.state == ChatState::Working);
                    for (show, words, sent, command) in [(works || !paused, "Pause all", "Pausing", Command::PauseAll), (paused, "Go on with all", "Going on", Command::GoOn)] {
                        if !show { continue; }
                        if asked(&self.told, &command) { ui.label(side(sent)); } else if link(ui, words, false).clicked() { self.tell(here, command, time); }
                    }
                });
            });
        });
    }

    /// Says what was told from here and didn't work, one at a time, until the user has read it.
    fn wrong(&mut self, ui: &mut Ui, here: &Here, time: f64) {
        self.told.retain(|(id, at)| match here.known.asked.get(id) {
            None => time - at < TOLD,
            // Answered on another screen, or the agent went on without it: the line shows that itself.
            Some(a) if matches!(a.how, How::Refused(Problem::AlreadyAnswered | Problem::AskGone)) => { here.forget(*id); false }
            Some(a) if matches!(&a.how, How::Done(r) if !matches!(r, Reply::Did { left, .. } if !left.is_empty())) => { here.forget(*id); false }
            Some(_) => true,
        });
        let wrong = self.told.iter().find_map(|(id, _)| {
            let a = here.known.asked.get(id)?;
            if let How::Done(Reply::Did { left, .. }) = &a.how { return Some((*id, left_words(here.known, &a.command, left))); }
            let why = match &a.how { How::Refused(p) => p.to_string(), How::NoAnswer => "the engine didn't say whether it is done".into(), _ => return None };
            Some((*id, format!("{}: {why}.", didnt(&a.command))))
        });
        let Some((id, words)) = wrong else { return };
        ui.add(egui::Label::new(text(words)).wrap());
        ui.add_space(2.0);
        if link(ui, "OK", false).clicked() { here.forget(id); self.told.retain(|t| t.0 != id); }
        ui.add_space(12.0);
    }
}

/// Things beside each other, as far from the sides as what is in a line of the list.
fn across(ui: &mut Ui, between: f32, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(SIDES as i8, 0)).show(ui, |ui| ui.horizontal(|ui| { ui.spacing_mut().item_spacing.x = between; add(ui); }));
}

/// "Your turn" to click on.
fn amber(ui: &mut Ui, words: &str) -> bool {
    egui::Frame::new().inner_margin(egui::Margin::symmetric(SIDES as i8, 6)).show(ui, |ui| ui.add(egui::Label::new(text(words).color(AMBER)).truncate().sense(Sense::click())).on_hover_cursor(CursorIcon::PointingHand).clicked()).inner
}

/// As `loaf_look::button` makes it.
fn button_size(ui: &Ui, words: &str) -> egui::Vec2 { lay(ui, small(words), TextWrapMode::Extend, f32::INFINITY).size() + vec2(22.0, 6.0) }
fn lay(ui: &Ui, words: egui::RichText, how: TextWrapMode, width: f32) -> Arc<Galley> { WidgetText::from(words).into_galley(ui, Some(how), width.max(0.0), egui::TextStyle::Body) }

impl Wants {
    fn size(&self) -> egui::Vec2 { self.words.iter().fold(egui::Vec2::ZERO, |all, w| vec2(all.x.max(w.size().x), all.y + w.size().y)) }
    fn high(&self) -> f32 { 5.0 + self.size().y.max(SMALL * LINES + 6.0) + 8.0 }
}

fn wants(ui: &Ui, c: &ChatLine) -> Wants {
    let room = |button| ui.available_width() - TEXT_AT - GAP - button_size(ui, button).x - SIDES;
    let one = |words: &str, button| Wants { words: vec![lay(ui, side(clean(words.lines().next().unwrap_or_default())), TextWrapMode::Truncate, room(button))], button, does: Does::Open };
    let Some(ask) = c.asks.first() else {
        return match &c.need { Some(Need::Reply(t)) => one(t, "Reply"), Some(Need::Decision(t)) => one(t, "Answer"), _ => one(UNCLEAR, "Open") };
    };
    let AskWhat::Approval { options, .. } = &ask.what else { return one(question(c), "Answer") };
    let once = options.iter().find(|o| o.what == ChoiceKind::AllowOnce);
    let (title, details) = (ask.title.trim(), ask.details.trim_end());
    let bare = details.trim().is_empty();
    // Nothing says what is done with it: a file alone doesn't tell that it will be deleted.
    let nameless = title.is_empty() || title.trim_matches('`') == details.trim();
    // An agent may write any title, so one is left out only when it surely says no more than the command below it.
    let command = !bare && (title == "Run a command" || ticked(title) == Some(details.trim()));
    if !bare && nameless || title.len() + details.len() > LONG { return one(&(if title.is_empty() { details } else { title }).chars().take(LONG).collect::<String>(), "Open"); }
    let all = format!("{}\n{details}", if command { "" } else { title });
    let whole = all.trim_matches('\n');
    // Hidden signs and what an agent gives as JSON are read in the chat.
    let short = !whole.trim().is_empty() && whole.len() <= LONG && whole.lines().count() <= LINES_MOST && !details.trim_start().starts_with(['{', '[']) && clean(whole) == whole;
    if let Some(once) = once.filter(|_| short) {
        let wrap = |t| lay(ui, t, TextWrapMode::Wrap, room("Allow"));
        let words: Vec<_> = (!command).then(|| wrap(side(title))).into_iter().chain((!bare).then(|| wrap(mono(details)))).collect();
        if words.iter().map(|w| w.rows.len()).sum::<usize>() <= LINES_MOST { return Wants { words, button: "Allow", does: Does::Allow { ask: ask.id.clone(), choice: once.id.clone() } }; }
    }
    one(&ask.title, "Open")
}

/// The command in a title such as "Run `npm test`", when there is nothing else in it.
fn ticked(title: &str) -> Option<&str> {
    ["Run ", "Execute "].into_iter().find_map(|w| title.strip_prefix(w))?.strip_prefix('`')?.strip_suffix('`').filter(|c| !c.contains('`'))
}

const UNCLEAR: &str = "A message may not have arrived";

fn question(c: &ChatLine) -> &str {
    match c.asks.first() { Some(a) => match &a.what { AskWhat::Questions { questions } if !questions.is_empty() => &questions[0].text, _ => &a.title }, None => UNCLEAR }
}

/// What a chat wants, whole but for something endless.
fn all_words(c: &ChatLine) -> String {
    let (first, then) = match (c.asks.first(), &c.need) {
        (Some(a), _) => (question(c), a.details.trim_end()),
        (None, Some(Need::Reply(t) | Need::Decision(t))) => (t.as_str(), ""),
        _ => (question(c), ""),
    };
    // Cut before anything else is done with it: a question can hold a whole file.
    let mut lines = first.lines().chain(then.lines());
    let mut some = String::new();
    for l in lines.by_ref().take(20) {
        if !some.is_empty() { some.push('\n'); }
        let room = 1500_usize.saturating_sub(some.chars().count());
        if let Some((n, _)) = l.char_indices().nth(room) { some += &l[..n]; return clean(&some) + "…"; }
        some += l;
    }
    if lines.next().is_some() { some += "\n…"; }
    clean(&some)
}

fn on_its_way(known: &Known, id: CommandId) -> bool { known.asked.get(&id).is_some_and(|a| matches!(a.how, How::OnItsWay | How::Saved(_))) }

/// All projects as the engine has them.
fn in_order(known: &Known) -> Vec<ProjectId> {
    let mut all: Vec<_> = known.projects.values().map(|p| (p.place, p.id)).collect();
    all.sort_unstable();
    all.into_iter().map(|p| p.1).collect()
}

/// It was refused or not wholly done, or nobody knows how it went.
fn failed(known: &Known, id: CommandId) -> bool { known.asked.get(&id).is_some_and(|a| matches!(a.how, How::Refused(_) | How::NoAnswer | How::Done(_))) }

/// Whether the second one is the user trying the first again, or the other way round.
fn same(a: &Command, b: &Command) -> bool {
    use Command as C;
    match (a, b) {
        (C::Answer { chat: a, ask: x, .. }, C::Answer { chat: b, ask: y, .. }) => a == b && x == y,
        (C::RenameProject { project: a, .. }, C::RenameProject { project: b, .. }) | (C::RemoveProject { project: a }, C::RemoveProject { project: b }) => a == b,
        (C::AddProject { folder: a }, C::AddProject { folder: b }) => a == b,
        (C::OrderProjects { .. }, C::OrderProjects { .. }) | (C::PauseAll | C::GoOn, C::PauseAll | C::GoOn) => true,
        _ => false,
    }
}

/// Those a pause or its end didn't work for.
fn left_words(known: &Known, c: &Command, left: &[ChatId]) -> String {
    let mut names: Vec<_> = left.iter().take(3).map(|c| known.chats.get(c).map_or("a chat", |c| &c.title).to_owned()).collect();
    if left.len() > names.len() { names.push(format!("{} more", left.len() - names.len())); }
    format!("{}: {}.", if *c == Command::PauseAll { "Can still go on by itself" } else { "Still paused" }, names.join(", "))
}

fn didnt(c: &Command) -> &'static str {
    match c {
        Command::Answer { .. } => "The answer didn't go through",
        Command::AddProject { .. } => "The project wasn't added",
        Command::RenameProject { .. } => "The project wasn't renamed",
        Command::RemoveProject { .. } => "The project wasn't removed",
        Command::OrderProjects { .. } => "The project wasn't moved",
        Command::PauseAll => "Not everything was paused",
        Command::GoOn => "Not everything goes on",
        _ => "That didn't work",
    }
}

fn git_words(g: &GitLine) -> String {
    [(g.changed, "changed"), (g.to_push, "to push"), (g.to_pull, "to pull")].into_iter().filter(|(n, _)| *n > 0).map(|(n, w)| format!("{n} {w}")).collect::<Vec<_>>().join(", ")
}

/// The name of the time a limit counts over.
fn window(name: &str) -> String { if name == "five_hour" { "5 hours".into() } else { name.replace('_', " ") } }

/// What stands on the right of a chat, and whether that is a time.
fn right(c: &ChatLine, now: Millis, tokens: bool, zone: &TimeZone) -> (String, bool) {
    // Finished and not looked at yet: the word is the news.
    if c.paused && c.state != ChatState::YourTurn || !matches!(c.state, ChatState::YourTurn | ChatState::Done) || c.state == ChatState::Done && c.unseen { return (word(c).into(), false); }
    let used = c.tokens.context.or_else(|| c.tokens.input.map(|n| n + c.tokens.output.unwrap_or(0)));
    match used.filter(|_| tokens) {
        Some(n) if n < 1000 => (n.to_string(), false),
        Some(n) if n < 1_000_000 => (format!("{}k", n / 1000), false),
        Some(n) => (format!("{:.1}M", n as f64 / 1e6), false),
        None => (when(now, c.changed, zone), true),
    }
}

const MINUTE: Millis = 60_000;

pub(crate) fn when(now: Millis, then: Millis, zone: &TimeZone) -> String {
    let minutes = now.saturating_sub(then) / MINUTE;
    let day = |t: Millis| i64::try_from(t).ok().and_then(|t| Timestamp::from_millisecond(t).ok()).map(|t| t.to_zoned_datetime(zone.clone()).date());
    let (Some(today), Some(that)) = (day(now), day(then)) else { return String::new() };
    let days = (today - that).get_days();
    match minutes {
        0 => "now".into(),
        1..60 => format!("{minutes} min"),
        // Late last night is still hours ago.
        _ if days < 1 || minutes < 12 * 60 => format!("{} h", minutes / 60),
        _ if days == 1 => "Yesterday".into(),
        _ if days < 7 => that.strftime("%A").to_string(),
        _ if today.year() == that.year() => that.strftime("%-d %b").to_string(),
        _ => that.strftime("%-d %b %Y").to_string(),
    }
}

/// So long until the words of [`when`] can be others.
fn until_other(gone: Millis) -> Millis { let every = if gone < 60 * MINUTE { MINUTE } else { 60 * MINUTE }; every - gone % every }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{App, scene::{self, chat}};
    use egui::{Modifiers, Pos2, Vec2};
    use egui_kittest::{Harness, kittest::Queryable};
    use std::cell::RefCell;

    struct World { app: App, known: Known, calm: bool, set_up: bool }
    type H = Harness<'static, World>;

    fn window(known: Known, calm: bool) -> H {
        let app = App::new(Engine::Played(RefCell::default()));
        let mut h = Harness::builder().with_size(vec2(1280.0, 800.0)).with_step_dt(0.1).build_state(|ctx, w: &mut World| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, w.calm); }
            w.app.frame(ctx, &w.known, scene::NOW);
        }, World { app, known, calm, set_up: false });
        h.run_steps(10);
        h
    }
    /// Where something in the list is, by a part of what it says.
    fn find(h: &H, words: &str) -> Option<Rect> { h.query_all_by_label_contains(words).map(|n| n.rect()).find(|r| r.left() < 310.0) }
    fn at(h: &H, words: &str) -> Rect { find(h, words).unwrap_or_else(|| panic!("{words} isn't in the list")) }
    fn click_at(h: &mut H, p: Pos2) { h.hover_at(p); h.step(); h.drag_at(p); h.step(); h.drop_at(p); h.step(); }
    fn click(h: &mut H, words: &str) { let p = at(h, words).center(); click_at(h, p); h.run_steps(3); }
    /// The same for something that says just this, as in a menu.
    fn pick(h: &mut H, words: &str) { let p = h.query_all_by_label(words).map(|n| n.rect()).find(|r| r.left() < 310.0).unwrap_or_else(|| panic!("no {words}")).center(); click_at(h, p); h.run_steps(3); }
    /// What was told, but for what the frame keeps for itself.
    fn told(h: &H) -> Vec<Command> { let Engine::Played(t) = &h.state().app.engine else { return vec![] }; t.borrow().iter().filter(|c| !matches!(c, Command::KeepSetting { .. } | Command::Looked { .. })).cloned().collect() }
    /// The same chats, with some of them changed.
    fn with(change: impl Fn(usize, &mut ChatLine)) -> Known {
        let old = scene::known(false);
        let chats = (0..9).map(|n| { let mut c = (*old.chats[&chat(n)]).clone(); change(n, &mut c); c }).collect();
        known(old.projects.values().map(|p| (**p).clone()).collect(), chats, &old)
    }
    fn known(projects: Vec<Project>, chats: Vec<ChatLine>, old: &Known) -> Known {
        let picture = loaf_core::command::Picture { projects, chats, agents: old.agents.to_vec(), ..Default::default() };
        Known { git: old.git.clone(), open: old.open.clone(), ..Known::made_up(picture, []) }
    }
    fn asks(c: &mut ChatLine, id: &str, details: &str) { c.state = ChatState::YourTurn; let mut a = scene::known(false).chats[&chat(0)].asks[0].clone(); (a.id, a.title, a.details) = (id.into(), "Run a command".into(), details.into()); c.asks = vec![a]; }

    #[test]
    fn allow_answers_from_the_list_and_a_double_click_answers_nothing_else() {
        let two = || with(|n, c| if n == 3 { asks(c, "other", "npm run other") });
        let mut h = window(two(), true);
        let p = at(&h, "Allow").center();
        click_at(&mut h, p);
        let first = told(&h);
        assert!(matches!(&first[..], [Command::Answer { chat: c, ask, answer: Answer::Choice { id, reason: None } }] if *c == chat(0) && ask.0 == "ask-run" && id == "yes"), "{first:?}");
        assert!(find(&h, "Sent").is_some());
        // It goes on, and the next one that waits comes under the mouse.
        h.state_mut().known = with(|n, c| match n { 0 => (c.state, c.asks) = (ChatState::Working, vec![]), 3 => asks(c, "other", "npm run other"), _ => {} });
        h.step();
        click_at(&mut h, p);
        assert_eq!(told(&h).len(), 1, "not read yet");
        h.run_steps(6);
        click(&mut h, "Allow");
        assert!(matches!(&told(&h)[1..], [Command::Answer { chat: c, .. }] if *c == chat(3)), "{:?}", told(&h));
        // Another question of the same chat is another question.
        h.state_mut().known = with(|n, c| if n == 3 { asks(c, "third", "npm run third") } else if n == 0 { (c.state, c.asks) = (ChatState::Working, vec![]) });
        h.step();
        click_at(&mut h, p);
        assert_eq!(told(&h).len(), 2);
    }

    #[test]
    fn only_what_can_be_read_whole_is_allowed_from_the_list() {
        let button = |details: &str| { let h = window(with(|n, c| match n { 0 => asks(c, "a", details), 1 => c.state = ChatState::Done, _ => {} }), true); (find(&h, "Allow").is_some(), h.query_all_by_label("Open").count()) };
        for whole in ["npm run migrate", "cd shop\nnpm run migrate -- --all --to the-newest-one"] { assert_eq!(button(whole), (true, 0), "{whole}"); }
        for part in ["{\n  \"file_path\": \"a\"\n}", "a\nb\nc\nd\ne", &"echo and so on ".repeat(20), "echo \u{1b}[2K", "rm -rf build\u{200b}", "echo \u{202e}olleh"] { assert_eq!(button(part), (false, 1), "{part}"); }
        // A file alone doesn't say what is done with it.
        let h = window(with(|n, c| if n == 0 { asks(c, "a", "src/main.rs"); c.asks[0].title = "Delete a file".into(); }), true);
        assert_eq!((find(&h, "Allow").is_some(), wants_high(&h)), (true, 2 * 21), "with its title");
        // An agent writes any title, so it is left out only when it says no more than the command.
        let says = |title: &str, details: &str| { let h = window(with(|n, c| match n { 0 => { asks(c, "a", details); c.asks[0].title = title.into(); } 1 => c.state = ChatState::Done, _ => {} }), true); find(&h, "Allow").map(|_| at(&h, details).height().round() as i32 / 21) };
        assert_eq!([says("Run a command", "npm test"), says("Run `npm test`", "npm test"), says("Execute `npm test`", "npm test")], [Some(1); 3]);
        assert_eq!([says("Run it on the server", "npm test"), says("delete", "shop/delete-me.txt"), says("Delete `a.txt`", "a.txt")], [Some(2); 3]);
        assert_eq!([says("", "src/main.rs"), says("src/main.rs", "src/main.rs"), says("`src/main.rs`", "src/main.rs")], [None; 3], "nobody says what is done with it");
        // An agent that has no plain "yes" is answered in the chat.
        let h = window(with(|n, c| if n == 0 && let AskWhat::Approval { options, .. } = &mut c.asks[0].what { options.remove(0); }), true);
        assert!(find(&h, "Allow").is_none());
    }

    /// How high the words are that say what the first chat wants.
    fn wants_high(h: &H) -> i32 { at(h, "src/main.rs").height().round() as i32 }

    #[test]
    fn a_second_click_allows_nothing_when_the_list_slides_down() {
        let many = |n: usize| {
            let old = scene::known(false);
            let chats = (0..n).map(|n| { let mut c = ChatLine { id: chat(100 + n), changed: scene::NOW - n as u64 * MINUTE, ..(*old.chats[&chat(0)]).clone() }; asks(&mut c, &format!("ask-{n}"), &format!("npm run {n}")); c }).collect();
            known(old.projects.values().map(|p| (**p).clone()).collect(), chats, &old)
        };
        let mut h = window(many(20), true);
        pick(&mut h, "Needs me");
        h.hover_at(pos2(150.0, 400.0));
        h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, -5000.0), modifiers: Modifiers::NONE });
        h.run_steps(20);
        let last = |h: &H| h.query_all_by_label("Allow").map(|n| n.rect().center()).max_by(|a, b| a.y.total_cmp(&b.y)).unwrap();
        let p = last(&h);
        click_at(&mut h, p);
        assert!(matches!(&told(&h)[..], [Command::Answer { ask, .. }] if ask.0 == "ask-19"), "{:?}", told(&h));
        h.state_mut().known = many(19);
        h.run_steps(2);
        let under = last(&h);
        assert!((under - p).length() < 40.0, "the one before it is there now: {p} {under}");
        click_at(&mut h, under);
        assert_eq!(told(&h).len(), 1);
        h.run_steps(6);
        click_at(&mut h, under);
        assert_eq!(told(&h).len(), 2);
    }

    #[test]
    fn a_question_as_long_as_a_file_is_cut_before_it_is_shown() {
        let words = |details: &str| { let known = with(|n, c| if n == 0 { asks(c, "a", details) }); all_words(&known.chats[&chat(0)]) };
        assert_eq!(words("npm test"), "Run a command\nnpm test");
        assert_eq!(words(&"line\n".repeat(300_000)).lines().count(), 21);
        let one = words(&"é".repeat(1_000_000));
        assert!(one.chars().count() == 1501 && one.ends_with("é…"), "{}", one.chars().count());
        assert_eq!(words(&"line\n".repeat(19)).lines().count(), 20, "whole, so nothing is cut");
    }

    #[test]
    fn a_filter_never_hides_that_a_chat_waits_for_the_user() {
        let mut h = window(scene::known(false), true);
        assert!(at(&h, "Fix the order form").top() < at(&h, "Bakery site").top());
        click(&mut h, "Needs me");
        assert!(find(&h, "Sort photos").is_none() && find(&h, "Allow").is_some());
        pick(&mut h, "Working");
        assert!(find(&h, "Sort photos").is_some() && find(&h, "Make search faster").is_some() && find(&h, "Rename the old pages").is_none() && find(&h, "Allow").is_none());
        click(&mut h, "Your turn: 2");
        assert!(find(&h, "Allow").is_some() && find(&h, "Rename the old pages").is_some());
        click(&mut h, "Garden app"); pick(&mut h, "Only this project");
        assert!(find(&h, "Watering reminders").is_some() && find(&h, "Rename the old pages").is_none());
        click(&mut h, "Your turn: 1 in other projects");
        assert!(find(&h, "Rename the old pages").is_some());
    }

    #[test]
    fn projects_are_renamed_moved_and_removed() {
        let old = scene::known(false);
        let ids = in_order(&old);
        let mut h = window(old, true);
        click(&mut h, "Garden app"); pick(&mut h, "Rename");
        h.event(egui::Event::Text(" 2".into())); h.run_steps(2);
        h.key_press_modifiers(Modifiers::NONE, Press::Enter); h.run_steps(3);
        assert_eq!(told(&h), [Command::RenameProject { project: ids[1], name: "Garden app 2".into() }]);
        click(&mut h, "Garden app"); pick(&mut h, "Move down");
        let moved = vec![ids[0], ids[2], ids[1], ids[3]];
        assert_eq!(told(&h)[1], Command::OrderProjects { projects: moved });
        assert!(at(&h, "Photo sorter").top() < at(&h, "Garden app").top(), "at once, before the engine said so");
        // The engine never did it, so it is as it was again.
        h.run_steps(25);
        assert!(at(&h, "Garden app").top() < at(&h, "Photo sorter").top());
        click(&mut h, "Home server"); pick(&mut h, "Remove from the list");
        assert_eq!(told(&h)[2], Command::RemoveProject { project: ids[3] });

        let drag = |h: &mut H, escape: bool| {
            let (from, to) = (at(h, "Home server").center(), at(h, "Bakery site").center_top());
            h.hover_at(from); h.step(); h.drag_at(from); h.step(); h.hover_at(from - Vec2::new(0.0, 30.0)); h.step(); h.hover_at(to); h.run_steps(2);
            if escape { h.key_press_modifiers(Modifiers::NONE, Press::Escape); h.run_steps(2); }
            h.drop_at(to); h.run_steps(2);
        };
        drag(&mut h, true);
        assert_eq!(told(&h).len(), 3);
        // On a page Escape means "back" as well.
        h.key_press_modifiers(Modifiers::COMMAND, Press::Comma); h.run_steps(2);
        drag(&mut h, true);
        assert_eq!(told(&h).len(), 3);
        drag(&mut h, false);
        assert_eq!(told(&h)[3..], [Command::OrderProjects { projects: vec![ids[3], ids[0], ids[1], ids[2]] }]);
    }

    #[test]
    fn closed_chats_and_projects_without_chats_are_shown_when_asked_for() {
        let mut h = window(with(|n, c| match n { 0 => asks(c, "a", "npm run migrate"), 4 | 7 | 8 => c.state = ChatState::Closed, _ => {} }), true);
        assert!(find(&h, "Rename the old pages").is_none() && find(&h, "Home server").is_none());
        click(&mut h, "1 project without chats");
        assert!(find(&h, "Home server").is_some() && find(&h, "Back up every night").is_none());
        click(&mut h, "3 closed");
        assert!(find(&h, "Rename the old pages").is_some() && find(&h, "Back up every night").is_some());
        click(&mut h, "Hide closed");
        assert!(find(&h, "Rename the old pages").is_none());
        click(&mut h, "Pause all");
        assert_eq!(told(&h), [Command::PauseAll]);
        h.state_mut().known = with(|n, c| if n == 2 { (c.state, c.paused) = (ChatState::Stopped, true) });
        h.run_steps(2);
        assert!(find(&h, "Pause all").is_none());
        click(&mut h, "Go on with all");
        assert_eq!(told(&h)[1..], [Command::GoOn]);
    }

    #[test]
    fn a_line_glides_to_its_new_place() {
        let mut h = window(scene::known(false), false);
        let before = at(&h, "Sort photos").top();
        h.state_mut().known = with(|n, c| if n == 2 { c.state = ChatState::YourTurn; c.need = Some(Need::Reply("Which day?".into())) });
        h.run_steps(2);
        let under_way = at(&h, "Sort photos").top();
        h.run_steps(8);
        let there = at(&h, "Sort photos").top();
        assert!(there < under_way && under_way < before, "{before} {under_way} {there}");
    }

    #[test]
    fn times_are_short_words() {
        let zone = TimeZone::UTC;
        let ago = |minutes: u64| when(scene::NOW, scene::NOW - minutes * MINUTE, &zone);
        // It is Tuesday, 30 December 2025, 15:00.
        assert_eq!([0, 59, 60, 180, 1440, 2880, 7 * 1440, 400 * 1440].map(ago), ["now", "59 min", "1 h", "3 h", "Yesterday", "Sunday", "23 Dec", "25 Nov 2024"]);
        assert_eq!(when(scene::NOW, scene::NOW + 1, &zone), "now", "another clock");
        assert_eq!([0, 90_000, 61 * MINUTE].map(until_other), [MINUTE, 30_000, 59 * MINUTE]);
    }

    #[test]
    fn tokens_stand_beside_a_chat_when_the_user_wants_them() {
        use loaf_core::event::Tokens;
        let says = |context, input, output, change: fn(&mut ChatLine)| {
            let mut c = (*scene::known(false).chats[&chat(4)]).clone();
            (c.state, c.unseen, c.paused, c.changed) = (ChatState::Done, false, false, scene::NOW - 5 * MINUTE);
            c.tokens = Tokens { context, input, output, ..Default::default() };
            change(&mut c);
            [false, true].map(|tokens| right(&c, scene::NOW, tokens, &TimeZone::UTC).0)
        };
        let number = |context, input, output| { let [time, tokens] = says(context, input, output, |_| ()); assert_eq!(time, "5 min"); tokens };
        assert_eq!([number(Some(999), Some(5000), None), number(Some(1000), None, None), number(None, Some(41_000), Some(900)), number(Some(999_999), None, None), number(Some(1_250_000), None, None)], ["999", "1k", "41k", "999k", "1.2M"]);
        assert_eq!(number(None, None, Some(7)), "5 min", "not known, so the time is better than nothing");
        assert_eq!(says(Some(5000), None, None, |c| c.state = ChatState::YourTurn), ["5 min", "5k"]);
        // What it does is said either way.
        assert_eq!(says(Some(5000), None, None, |c| c.unseen = true), ["Done"; 2]);
        assert_eq!(says(Some(5000), None, None, |c| c.paused = true), ["Paused"; 2]);
        assert_eq!(says(Some(5000), None, None, |c| c.state = ChatState::Working), ["Working"; 2]);

        // From the page to the list.
        let mut h = window(with(|n, c| if n == 4 { c.state = ChatState::Done; c.unseen = false; c.tokens = Tokens { context: Some(123_456), ..Default::default() }; }), true);
        assert!(find(&h, "123k").is_none());
        h.key_press_modifiers(Modifiers::COMMAND, Press::Comma); h.run_steps(3);
        let p = h.get_by_label("Time").rect().center(); click_at(&mut h, p); h.run_steps(3);
        let p = h.get_by_label("Tokens").rect().center(); click_at(&mut h, p); h.run_steps(3);
        let Engine::Played(t) = &h.state().app.engine else { unreachable!() };
        let kept = t.borrow().iter().rev().find_map(|c| match c { Command::KeepSetting { name, value: Some(v), .. } if name == "number" => Some(v.clone()), _ => None }).expect("it is kept");
        h.state_mut().known.settings = Some(Arc::new([("number".to_owned(), kept)].into()));
        h.run_steps(2);
        assert!(find(&h, "123k").is_some());
    }

    /// The list alone, to get at what it keeps for itself. The last one: the fonts are there from the second frame on.
    type Alone = (State, Engine, Known, bool);
    #[test]
    fn a_picked_folder_is_added_and_all_projects_are_shown() {
        let one = *scene::known(false).projects.keys().next().unwrap();
        let begin = || State { only: Some(one), filter: Filter::Working, ..State::default() };
        let mut h = Harness::builder().with_size(vec2(310.0, 800.0)).build_ui_state(|ui, (s, engine, known, set_up): &mut Alone| {
            if !std::mem::replace(set_up, true) { return loaf_look::apply(ui.ctx()); }
            let mut here = Here { known, engine, now: scene::NOW, first: false, page: Page::Chats, just_opened: false, open: None, place: None, arrived: false, go: vec![] };
            s.show(ui, &mut here);
        }, (begin(), Engine::Played(RefCell::default()), scene::known(false), false));
        let told = |h: &Harness<Alone>| { let Engine::Played(t) = &h.state().1 else { unreachable!() }; t.borrow().clone() };
        let folder = PathBuf::from("made-up/shop");
        // Still picking, then put away: nothing changes.
        let (tell, picking) = channel();
        h.state_mut().0.picking = Some(picking);
        h.run_steps(2);
        assert!(h.state().0.picking.is_some());
        tell.send(None).unwrap();
        h.run_steps(2);
        let s = &h.state().0;
        assert!(s.picking.is_none() && s.only == Some(one) && s.filter == Filter::Working && told(&h).is_empty());
        // The one who waits for it is gone without a word: it can be asked for again.
        h.state_mut().0.picking = Some(channel().1);
        h.run_steps(2);
        assert!(h.state().0.picking.is_none() && told(&h).is_empty());

        let (tell, picking) = channel();
        h.state_mut().0.picking = Some(picking);
        tell.send(Some(folder.clone())).unwrap();
        h.run_steps(3);
        let s = &h.state().0;
        assert!(s.picking.is_none() && s.only.is_none() && s.filter == Filter::All && s.folded);
        assert_eq!(told(&h), [Command::AddProject { folder }], "once");
    }

    #[test]
    fn a_long_list_scrolls_while_a_project_is_dragged_to_its_edge() {
        let old = scene::known(false);
        let some = old.projects.values().next().unwrap();
        let projects: Vec<_> = (0..30).map(|n| Project { id: ProjectId::new(), name: format!("Project {n}."), place: n, removed: false, ..(**some).clone() }).collect();
        let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
        let chats = ids.iter().map(|p| ChatLine { id: ChatId::new(), project: *p, state: ChatState::Done, asks: vec![], need: None, ..(*old.chats[&chat(4)]).clone() }).collect();
        let mut h = window(known(projects, chats, &old), true);
        let (from, bottom) = (at(&h, "Project 0.").center(), at(&h, "Settings").top() - 40.0);
        let top = at(&h, "Needs me").bottom() + 15.0;
        assert!(find(&h, "Project 29.").is_none());
        h.hover_at(from); h.step(); h.drag_at(from); h.step(); h.hover_at(from + Vec2::new(0.0, 30.0)); h.step();
        // In the middle it stands still.
        let before = at(&h, "Project 3.").top();
        h.hover_at(pos2(from.x, 400.0)); h.run_steps(5);
        assert_eq!(at(&h, "Project 3.").top(), before);
        let steps = |h: &mut H, there: &str| { let mut n = 0; while find(h, there).is_none() { n += 1; assert!(n < 200, "never at {there}"); h.step(); } n };
        h.hover_at(pos2(from.x, bottom));
        let down = steps(&mut h, "Project 29.");
        assert!(down > 3, "not in one jump: {down}");
        assert!(find(&h, "Project 1.").is_none());
        h.hover_at(pos2(from.x, top));
        steps(&mut h, "Project 1.");
        h.hover_at(pos2(from.x, bottom)); h.run_steps(200);
        h.drop_at(pos2(from.x, bottom)); h.run_steps(3);
        let last: Vec<_> = ids[1..].iter().chain(&ids[..1]).copied().collect();
        assert_eq!(told(&h), [Command::OrderProjects { projects: last }]);
    }

    /// `cargo test -p loaf-window --release a_thousand -- --nocapture` says how long a frame takes.
    #[test]
    fn a_thousand_chats_stay_quick() {
        let old = scene::known(false);
        let some: Vec<_> = old.chats.values().cloned().collect();
        let chats = (0..1000).map(|n| ChatLine { id: ChatId::new(), title: format!("Chat {n}"), ..(*some[n % some.len()]).clone() }).collect();
        let known = known(old.projects.values().map(|p| (**p).clone()).collect(), chats, &old);
        let ctx = egui::Context::default();
        loaf_look::apply(&ctx);
        let (mut state, engine) = (State::default(), Engine::Played(RefCell::default()));
        let mut times = vec![];
        let mut shapes = 0;
        for n in 0..200 {
            let input = egui::RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(310.0, 800.0))), time: Some(f64::from(n) / 60.0), ..Default::default() };
            let out = ctx.run(input, |ctx| { egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                let mut here = Here { known: &known, engine: &engine, now: scene::NOW, first: false, page: Page::Chats, just_opened: false, open: None, place: None, arrived: false, go: vec![] };
                let begin = std::time::Instant::now();
                state.show(ui, &mut here);
                times.push(begin.elapsed());
            }); });
            shapes = out.shapes.len();
        }
        times.sort();
        println!("1,000 chats: half of the frames under {:?}, 95 of 100 under {:?}, {shapes} shapes", times[times.len() / 2], times[times.len() * 95 / 100]);
        assert_eq!(state.was.len(), 1000 + 6);
        assert!(shapes < 500, "only what is in sight is drawn: {shapes}");
    }
}
