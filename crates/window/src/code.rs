//! The tabs Code (which files the chat changed, and how) and Console (which commands it ran, and what they said).
//!
//! Both show only what is in the chat's history. What is known of it may begin somewhere in the middle: Code asks for all of it, as a list with files
//! missing would be wrong, and Console for more when the user gets near its top. Only the lines on the screen are laid out.

use crate::here::*;
use egui::{Color32, Id, Label, Rect, ScrollArea, Sense, Ui, UiBuilder, pos2, vec2};
use loaf_core::{command::ChatLine, event::*, ids::*};
use loaf_look::*;
use loaf_view::{Link, OpenChat};
use std::{borrow::Cow, collections::{BTreeMap, HashMap, HashSet}, ops::Range, sync::Arc};

/// What it keeps between two frames.
#[derive(Default)]
pub struct State { chats: HashMap<ChatId, Chat> }

#[derive(Default)]
struct Chat {
    /// What `story` was read from.
    from: Option<Arc<OpenChat>>,
    story: Story,
    /// Lines that came and went, by event and which of its files.
    counts: HashMap<(u64, usize), (usize, usize)>,
    /// The file whose changes are shown, by [`File::key`].
    picked: Option<String>,
    diff: Diff,
    console: Console,
}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine, tab: Tab) {
        self.chats.retain(|c, _| here.known.open.contains_key(c));
        let Some(open) = here.known.open.get(&line.id) else { return };
        let chat = self.chats.entry(line.id).or_default();
        chat.read(open);
        if let Some(why) = &open.trouble {
            let again = egui::Frame::new().inner_margin(egui::Margin::symmetric(EDGES as i8, 12)).show(ui, |ui| notice(ui, why, &[(Kind::Normal, "Try again")])).inner;
            if again.is_some() { here.again(); here.older(line.id); }
        }
        if !open.ready { return; }
        let wants = match tab {
            Tab::Console => chat.console.show(ui, line.id, open, &chat.story.commands),
            _ => { chat.files(ui, open); true }
        };
        // Asking again while it is on its way does nothing.
        if wants && open.more && open.trouble.is_none() && matches!(here.known.link, Link::On { .. }) { here.older(line.id); }
    }
}

/// What the history says about files and commands. Places are those in [`OpenChat::events`].
#[derive(Default)]
struct Story { files: Vec<File>, commands: Vec<Command> }

/// A file the chat changed.
struct File {
    /// Its path, with the same signs between folders on every system.
    key: String,
    path: String,
    /// Its name, with as many folders as it takes to tell it from the others.
    name: String,
    /// The event, and which of its files.
    changes: Vec<(usize, usize)>,
    lines: String,
}

struct Command { start: usize, how: How }

#[derive(Clone, Copy, Debug, PartialEq)]
enum How { Runs, /** For the user's yes. */ Waits, Ended(usize), /** The agent ended before it, or the end was lost. */ Unknown }

impl Chat {
    fn read(&mut self, open: &Arc<OpenChat>) {
        if self.from.as_ref().is_some_and(|f| Arc::ptr_eq(f, open)) { return; }
        // What is remembered goes by the numbers of events, and those say something else when the history was read anew: it may be another one.
        let goes_on = self.from.as_ref().and_then(|f| f.events.first()).is_none_or(|e| open.events.get(e.seq.wrapping_sub(open.first()) as usize).is_some_and(|now| Arc::ptr_eq(e, now)));
        if !goes_on { self.counts.clear(); self.console.blocks.clear(); }
        // Text that is being written changes nothing here.
        if self.from.as_ref().is_none_or(|f| !Arc::ptr_eq(&f.events, &open.events)) { self.story = Story::of(&open.events, &mut self.counts); }
        self.console.stale = true;
        self.from = Some(open.clone());
    }
}

impl Story {
    fn of(events: &[Arc<Event>], counts: &mut HashMap<(u64, usize), (usize, usize)>) -> Self {
        let (mut files, mut commands): (Vec<File>, Vec<Command>) = (vec![], vec![]);
        let (mut places, mut running) = (HashMap::<String, usize>::new(), HashMap::<&ToolId, usize>::new());
        let (mut asks, mut edits) = (HashMap::<&AskId, &ToolId>::new(), HashMap::<&ToolId, &str>::new());
        for (n, e) in events.iter().enumerate() {
            match &e.body {
                EventBody::ToolStarted { tool, what: ToolKind::Command, .. } => { running.insert(tool, commands.len()); commands.push(Command { start: n, how: How::Runs }); }
                EventBody::ToolStarted { tool, what: ToolKind::Edit, input, .. } => if let Some(path) = ["file_path", "notebook_path", "path"].iter().find_map(|k| input[*k].as_str()) { edits.insert(tool, path); },
                EventBody::Asked { ask: Ask { id, tool: Some(tool), .. } } => { asks.insert(id, tool); }
                EventBody::AskAnswered { ask, .. } | EventBody::AskGone { ask } => { asks.remove(ask); }
                EventBody::ToolEnded { tool, ok, files: changed, .. } => {
                    if let Some(c) = running.remove(tool) { commands[c].how = How::Ended(n); }
                    // One that failed, or got a "no", tells what it would have changed.
                    // One that went well and names no file did change the one it was given.
                    let given = edits.remove(tool).filter(|_| changed.is_empty());
                    for (part, path) in changed.iter().map(|f| &*f.path).chain(given).enumerate().filter(|_| *ok) {
                        let key = path.replace('\\', "/");
                        let place = *places.entry(key.clone()).or_insert_with(|| { files.push(File { key, path: path.to_owned(), name: String::new(), changes: vec![], lines: String::new() }); files.len() - 1 });
                        files[place].changes.push((n, part));
                    }
                }
                EventBody::RunEnded { .. } => { for (_, c) in running.drain() { commands[c].how = How::Unknown; } asks.clear(); }
                _ => {}
            }
        }
        for tool in asks.values() { if let Some(c) = running.get(tool) { commands[*c].how = How::Waits; } }
        for f in &mut files {
            let (mut added, mut removed) = (0, 0);
            for &(n, part) in &f.changes {
                let e = &events[n];
                let (a, r) = *counts.entry((e.seq, part)).or_insert_with(|| rows(diff_of(e, part).unwrap_or_default()).fold((0, 0), |(a, r), row| match row { Part::Line(Change::Added, _) => (a + 1, r), Part::Line(Change::Removed, _) => (a, r + 1), _ => (a, r) }));
                (added, removed) = (added + a, removed + r);
            }
            f.lines = [('+', added), ('−', removed)].into_iter().filter(|(_, n)| *n > 0).map(|(sign, n)| format!("{sign}{n}")).collect::<Vec<_>>().join(" ");
        }
        name(&mut files);
        Self { files, commands }
    }
}

/// Gives each file the shortest name that no other has.
fn name(files: &mut [File]) {
    let mut left: Vec<usize> = (0..files.len()).collect();
    for folders in 0.. {
        let mut same = BTreeMap::<String, Vec<usize>>::new();
        for n in left.drain(..) {
            let parts: Vec<_> = files[n].key.split('/').filter(|p| !p.is_empty()).collect();
            let (above, own) = parts.split_at(parts.len().saturating_sub(1));
            let above = &above[above.len().saturating_sub(folders)..];
            // With all its folders it can't be told apart any further.
            let whole = above.len() < folders;
            files[n].name = match own.first() { None => files[n].path.clone(), Some(own) if above.is_empty() => (*own).to_owned(), Some(own) => format!("{own} ({})", above.join("/")) };
            if !whole { same.entry(files[n].name.clone()).or_default().push(n); }
        }
        left = same.into_values().filter(|s| s.len() > 1).flatten().collect();
        if left.is_empty() { return; }
    }
}

fn diff_of(e: &Event, part: usize) -> Option<&str> { match &e.body { EventBody::ToolEnded { files, .. } => files.get(part)?.diff.as_deref(), _ => None } }

/// A line of a change: where a piece begins in the file, or a line of code by its place in the text.
enum Part { From(u64), Line(Change, Range<usize>) }

fn rows(diff: &str) -> impl Iterator<Item = Part> {
    let mut at = 0;
    diff.split_inclusive('\n').filter_map(move |l| {
        let from = at;
        at += l.len();
        let line = l.trim_end_matches(['\n', '\r']);
        let to = from + line.len();
        // "@@ -12,3 +14,5 @@"
        if let Some(h) = line.strip_prefix("@@") { return Some(Part::From(h.split_once('+').and_then(|(_, n)| n.split([',', ' ']).next()?.parse().ok()).unwrap_or(0))); }
        match line.as_bytes().first() {
            Some(b'+') => Some(Part::Line(Change::Added, from + 1..to)),
            Some(b'-') => Some(Part::Line(Change::Removed, from + 1..to)),
            Some(b' ') => Some(Part::Line(Change::Same, from + 1..to)),
            // "\ No newline at end of file"
            Some(b'\\') => None,
            _ => Some(Part::Line(Change::Same, from..to)),
        }
    })
}

// Code

/// The changes of one file as they stand below each other.
#[derive(Default)]
struct Diff { of: Vec<(Arc<Event>, usize)>, rows: Vec<Row>, /** Of the longest line, as far as it is known. */ width: f32, for_width: f32 }
enum Row { Words(String), Code { of: usize, change: Change, place: Range<usize> } }

/// A line isn't shown further than this: some files are one line of a million letters.
const LONGEST: usize = 2000;
const ABOVE: f32 = 14.0;

impl Diff {
    /// `letter`: how wide one is.
    fn read(&mut self, events: &[Arc<Event>], file: &File, letter: f32) {
        if self.for_width == letter && self.of.len() == file.changes.len() && self.of.iter().zip(&file.changes).all(|((a, p), (n, q))| Arc::ptr_eq(a, &events[*n]) && p == q) { return; }
        *self = Self { of: file.changes.iter().map(|(n, part)| (events[*n].clone(), *part)).collect(), for_width: letter, ..Self::default() };
        let mut most = 0;
        for (of, (e, part)) in self.of.iter().enumerate() {
            let again = if of > 0 { "Changed again" } else { "" };
            let Some(diff) = diff_of(e, *part) else { self.rows.push(Row::Words([again, "The agent didn't say what changed"].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(". "))); continue };
            let (before, mut lines) = (self.rows.len(), 0);
            for (nr, row) in rows(diff).enumerate() { match row {
                Part::From(line) => match (nr == 0 && of > 0, line > 1) {
                    (true, true) => self.rows.push(Row::Words(format!("{again}, from line {line}"))),
                    (true, false) => self.rows.push(Row::Words(again.into())),
                    (false, true) => self.rows.push(Row::Words(format!("From line {line}"))),
                    (false, false) => {}
                },
                Part::Line(change, place) => {
                    let text = &diff[place.clone()];
                    most = most.max(text.chars().take(LONGEST).map(|c| if c == '\t' { 4 } else { 1 }).sum());
                    lines += 1;
                    self.rows.push(Row::Code { of, change, place });
                }
            } }
            if lines == 0 { self.rows.truncate(before); self.rows.push(Row::Words(if of > 0 { "Changed again. No line is different" } else { "No line is different" }.into())); }
        }
        // The sign in front, and what `code` leaves free left and right.
        self.width = (most + 1) as f32 * letter + 40.0;
    }

    fn show(&mut self, ui: &mut Ui, id: Id) {
        ScrollArea::both().id_salt(id).auto_shrink(false).show_viewport(ui, |ui, view| {
            let width = self.width.max(ui.available_width());
            let (all, _) = ui.allocate_exact_size(vec2(width, 2.0 * ABOVE + self.rows.len() as f32 * CODE_LINE), Sense::hover());
            for n in seen(view.y_range(), ABOVE, CODE_LINE, self.rows.len()) {
                let place = Rect::from_min_size(all.min + vec2(0.0, ABOVE + n as f32 * CODE_LINE), vec2(width, CODE_LINE));
                match &self.rows[n] {
                    Row::Words(words) => { at(ui, id.with(n), place.translate(vec2(20.0, 1.0)), |ui| ui.add(Label::new(small(words).color(SIDE)).extend())); }
                    Row::Code { of, change, place: text } => {
                        let (e, part) = &self.of[*of];
                        let line = short(&diff_of(e, *part).unwrap_or_default()[text.clone()]);
                        // Letters of some languages are wider than was counted.
                        let took = at(ui, id.with(n), place, |ui| { code(ui, [(*change, &*line)]); ui.min_rect().width() });
                        if took > width + 0.5 { self.width = took; ui.ctx().request_repaint(); }
                    }
                }
            }
        });
    }
}

fn short(line: &str) -> Cow<'_, str> { match line.char_indices().nth(LONGEST) { Some((n, _)) => format!("{} …", &line[..n]).into(), None => line.into() } }

/// Which of `count` lines of this height are on the screen, when the first one begins at `from`.
fn seen(view: egui::Rangef, from: f32, high: f32, count: usize) -> Range<usize> {
    let to = (((view.max - from) / high).ceil().max(0.0) as usize).min(count);
    (((view.min - from) / high).floor().max(0.0) as usize).min(to)..to
}

/// Draws `add` in a place that is already kept free. What is in it goes by `id` alone, so what is selected stays selected while lines come and go above it.
fn at<R>(ui: &mut Ui, id: Id, place: Rect, add: impl FnOnce(&mut Ui) -> R) -> R { add(&mut ui.new_child(UiBuilder::new().global_scope(true).id_salt(id).max_rect(place))) }

fn letter(ui: &Ui) -> f32 { ui.fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(SMALL), '0')).max(1.0) }

impl Chat {
    fn files(&mut self, ui: &mut Ui, open: &OpenChat) {
        let files = &self.story.files;
        let Some(first) = files.first() else {
            ui.add_space(EDGES);
            column(ui, |ui| ui.label(side(if open.more { "No changed files in the newest part. Older parts aren't here yet." } else { "This chat hasn't changed any files" })));
            return;
        };
        // It stays the same one when files from before it come in above it.
        let picked = self.picked.as_ref().and_then(|p| files.iter().position(|f| f.key == *p));
        // While older events are missing, the one the user picked may be among them.
        if picked.is_none() && (self.picked.is_none() || !open.more) { self.picked = Some(first.key.clone()); }
        let on = picked.unwrap_or(0);
        let all = ui.available_rect_before_wrap();
        let (left, right) = all.split_left_right_at_x(all.left() + if all.width() < 600.0 { 150.0 } else { 220.0 });
        ui.painter().vline(left.right() - 0.5, left.y_range(), egui::Stroke::new(1.0_f32, LINE));
        let mut clicked = None;
        let id = ui.id();
        at(ui, id.with("files"), Rect::from_min_max(left.min + vec2(8.0, 12.0), pos2(left.right() - 9.0, left.bottom())), |ui| {
            if open.more { ui.label(side("Older files aren't here yet")); ui.add_space(6.0); }
            ui.spacing_mut().item_spacing.y = 0.0;
            ScrollArea::vertical().auto_shrink(false).show_rows(ui, loaf_look::Row::HEIGHT, files.len(), |ui, seen| for n in seen {
                let f = &files[n];
                let r = ui.push_id(&f.key, |ui| loaf_look::Row { name: &f.name, right: &f.lines, open: n == on, ..Default::default() }.show(ui)).inner;
                if r.on_hover_text(text(&f.path)).clicked() { clicked = Some(n); }
            });
        });
        let file = &files[on];
        self.diff.read(&open.events, file, letter(ui));
        let shown = id.with(("diff", &file.key));
        at(ui, shown, right, |ui| { ui.shrink_clip_rect(right); self.diff.show(ui, shown); });
        if let Some(n) = clicked { self.picked = Some(files[n].key.clone()); ui.ctx().request_repaint(); }
    }
}

// Console

/// How high a line is: whole pixels, as egui sets the lines of a text that way.
fn row(ui: &Ui) -> f32 { let pixels = ui.ctx().pixels_per_point(); (SMALL * LINES * pixels).round() / pixels }
const TOP: f32 = 20.0;
/// Between a command and what it said, and below that.
const UNDER: f32 = 2.0;
const AFTER: f32 = 18.0;
/// Older commands are asked for when the top is this near.
const NEAR: f32 = 600.0;

#[derive(Default)]
struct Console {
    /// By the event that started it.
    blocks: HashMap<u64, Block>,
    /// Where each command begins, and at last where the next one would.
    tops: Vec<f32>,
    order: Vec<u64>,
    /// How wide a line may be, how high the window on it was, and how high a row is.
    size: (f32, f32, f32),
    /// Something may have changed since `tops` was made.
    stale: bool,
    /// What stood at the top of the screen: the command, and how far below its beginning. `None`: the end is shown, and stays shown.
    held: Option<(u64, f32)>,
}

/// A command with what it said, cut into lines.
struct Block { how: How, command: Lines, said: Lines, last: Option<(&'static str, Color32)> }

impl Block {
    fn rows(&self) -> usize { self.said.rows + usize::from(self.last.is_some()) }
    fn height(&self, row: f32) -> f32 { (self.command.rows + self.rows()) as f32 * row + UNDER + AFTER }
}

/// Text as a terminal would show it. A line of it that is too wide goes on below, and is still one line for who copies it.
#[derive(Default)]
struct Lines { text: String, /** On which row each line begins, and its place in the text. */ all: Vec<(usize, Range<usize>)>, rows: usize, fit: Fit }

/// What a row has room for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Fit { /** Letters of plain text, as nearly all is. */ letters: usize, /** How wide one is. */ one: f32 }
impl Fit {
    fn new(ui: &Ui, width: f32) -> Self {
        // As it comes out, which differs a little from what the font says.
        let one = (ui.painter().layout_no_wrap("0".repeat(100), egui::FontId::monospace(SMALL), TEXT).size().x / 100.0).max(1.0);
        Self { letters: ((width / one) as usize).max(10), one }
    }
    /// Half a letter more than fits, so that no rounding makes another row of it.
    fn width(self) -> f32 { (self.letters as f32 + 0.5) * self.one }
}

impl Lines {
    fn new(raw: &str) -> Self { Self { text: clean(raw).trim_start_matches('\n').trim_end().to_owned(), ..Self::default() } }
    fn fit(mut self, fit: Fit, wide: impl FnMut(char) -> f32) -> Self {
        if self.fit != fit { (self.all, self.rows) = if self.text.is_empty() { (vec![], 0) } else { wrap(&self.text, fit, wide) }; self.fit = fit; }
        self
    }
    /// Those that have a row among these.
    fn on(&self, rows: Range<usize>) -> impl Iterator<Item = (usize, &str)> {
        let first = self.all.partition_point(|l| l.0 <= rows.start).saturating_sub(1);
        self.all[first..].iter().take_while(move |l| !rows.is_empty() && l.0 < rows.end).map(|l| (l.0, &self.text[l.1.clone()]))
    }
}

impl Console {
    /// Gives whether older commands are wanted.
    fn show(&mut self, ui: &mut Ui, chat: ChatId, open: &OpenChat, commands: &[Command]) -> bool {
        if commands.is_empty() {
            ui.add_space(EDGES);
            column(ui, |ui| ui.label(side(if open.more { "No commands in the newest part. Older parts aren't here yet." } else { "This chat hasn't run any commands" })));
            return true;
        }
        let size = (ui.available_width() - 2.0 * EDGES, ui.available_height(), row(ui));
        let row = size.2;
        let changed = std::mem::take(&mut self.stale) || self.size != size;
        if changed { self.size = size; self.lay(ui, open, commands); }
        let mut area = ScrollArea::vertical().id_salt("console").auto_shrink(false);
        // Only when something changed, else it would hold on to who scrolls.
        if changed {
            let held = self.held.and_then(|(seq, below)| Some(self.tops[self.order.binary_search(&seq).ok()?] + below));
            area = area.vertical_scroll_offset(held.unwrap_or_else(|| self.high() - size.1).max(0.0));
        }
        let out = area.show_viewport(ui, |ui, view| {
            let (all, _) = ui.allocate_exact_size(vec2(ui.available_width(), self.high()), Sense::hover());
            if open.more { at(ui, Id::new((chat, "older")), Rect::from_min_size(all.min + vec2(EDGES, TOP), vec2(size.0, row)), |ui| ui.label(small("Older commands aren't here yet").color(SIDE))); }
            let first = self.tops.partition_point(|t| *t <= view.min.y).saturating_sub(1);
            for (seq, top) in self.order.iter().zip(&self.tops).skip(first).take_while(|(_, t)| **t < view.max.y) {
                let b = &self.blocks[seq];
                let mut lines = |from: f32, what: &str, lines: &Lines, colour| for (n, line) in lines.on(seen(view.y_range(), from, row, lines.rows)) {
                    let mut job = egui::text::LayoutJob::default();
                    mono_small(line).color(colour).append_to(&mut job, ui.style(), egui::FontSelection::Default, egui::Align::Min);
                    (job.wrap.max_width, job.wrap.break_anywhere) = (lines.fit.width(), true);
                    let words = ui.painter().layout_job(job);
                    let place = Rect::from_min_size(all.min + vec2(EDGES, from + n as f32 * row), words.size());
                    at(ui, Id::new((chat, seq, what, n)), place, |ui| ui.add(Label::new(words).extend()));
                };
                lines(*top, "command", &b.command, TEXT);
                let under = top + b.command.rows as f32 * row + UNDER;
                lines(under, "said", &b.said, SIDE);
                if let Some((words, colour)) = b.last {
                    let place = Rect::from_min_size(all.min + vec2(EDGES, under + b.said.rows as f32 * row), vec2(size.0, row));
                    at(ui, Id::new((chat, seq, "last")), place, |ui| ui.label(small(words).color(colour)));
                }
            }
        });
        let top = out.state.offset.y;
        let end = top + out.inner_rect.height() >= self.high() - 1.0;
        let first = self.tops.partition_point(|t| *t <= top).saturating_sub(1).min(self.order.len() - 1);
        self.held = (!end).then(|| (self.order[first], top - self.tops[first]));
        top < NEAR
    }

    fn high(&self) -> f32 { self.tops.last().copied().unwrap_or_default() }

    /// Finds the place of every command. What was cleaned and cut into lines before isn't done again while it is the same.
    fn lay(&mut self, ui: &Ui, open: &OpenChat, commands: &[Command]) {
        let (fit, row) = (Fit::new(ui, self.size.0), self.size.2);
        let off = fit.one / letter(ui);
        let wide = |c: char| if c.is_ascii() { fit.one } else { ui.fonts_mut(|f| f.glyph_width(&egui::FontId::monospace(SMALL), c)) * off };
        let mut top = TOP + if open.more { row + AFTER } else { 0.0 };
        self.order.clear();
        self.tops.clear();
        for c in commands {
            let e = &open.events[c.start];
            let EventBody::ToolStarted { tool, title, input, .. } = &e.body else { continue };
            // An end by its number: older events that come in move its place.
            let how = if let How::Ended(n) = c.how { How::Ended(open.events[n].seq as usize) } else { c.how };
            let had = self.blocks.remove(&e.seq);
            let block = match had {
                Some(b) if b.how == how && matches!(how, How::Ended(_) | How::Unknown) => Block { command: b.command.fit(fit, wide), said: b.said.fit(fit, wide), ..b },
                had => {
                    let command = had.map_or_else(|| Lines::new(&command(input, title)), |b| b.command).fit(fit, wide);
                    let (said, ok) = match c.how {
                        How::Ended(n) => match &open.events[n].body { EventBody::ToolEnded { output, ok, .. } => (&**output, *ok), _ => ("", true) },
                        _ => (open.writing.iter().find_map(|w| match &w.live { Live::Tool { tool: t, piece } if t == tool => Some(&**piece), _ => None }).unwrap_or(""), true),
                    };
                    let said = Lines::new(said).fit(fit, wide);
                    let last = match how {
                        How::Runs => Some(("Still running", Mark::Working.text_colour())),
                        How::Waits => Some(("Waits for your answer", Mark::YourTurn.text_colour())),
                        How::Unknown => Some(("Cut off: how it ended isn't known", SIDE)),
                        How::Ended(_) if !ok => Some(("Didn't succeed", Mark::Stopped.text_colour())),
                        How::Ended(_) => (said.rows == 0).then_some(("It said nothing", SIDE)),
                    };
                    Block { how, command, said, last }
                }
            };
            self.tops.push(top);
            self.order.push(e.seq);
            top += block.height(row);
            self.blocks.insert(e.seq, block);
        }
        self.tops.push(top);
        // A history that was read anew may have others.
        if self.blocks.len() > self.order.len() { let there: HashSet<_> = self.order.iter().collect(); self.blocks.retain(|s, _| there.contains(s)); }
    }
}

/// What was run, with all that comes with it, such as another folder. An agent that doesn't tell it in the usual place has said something in the title.
fn command(input: &serde_json::Value, title: &str) -> String {
    let word = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), Into::into);
    let words = |v: &serde_json::Value| match v { serde_json::Value::Null => String::new(), serde_json::Value::Array(a) => a.iter().map(word).collect::<Vec<_>>().join(" "), v => word(v) };
    let run = words(&input["command"]);
    if run.trim().is_empty() { return title.into(); }
    // These say nothing about what runs.
    let idle = |k: &str, v: &serde_json::Value| matches!(k, "command" | "args" | "description" | "variant" | "timeout") || v.is_null() || *v == false;
    let mut lines = vec![[run, words(&input["args"])].join(" ").trim_end().to_owned()];
    lines.extend(input.as_object().into_iter().flatten().filter(|(k, v)| !idle(k, v)).map(|(k, v)| format!("{k}: {}", word(v))));
    lines.join("\n")
}

/// What a terminal would show in the end: no colours, no line that was written over, spaces for tabs.
fn clean(raw: &str) -> Cow<'_, str> {
    if !raw.bytes().any(|b| b < b' ' && b != b'\n' || b == 0x7f) { return raw.into(); }
    let mut out = String::with_capacity(raw.len());
    // Where the line begins and how many letters it has; and whether the next letter goes to its beginning.
    let (mut line, mut letters, mut back) = (0, 0, false);
    let mut all = raw.chars().peekable();
    while let Some(c) = all.next() {
        match c {
            '\n' => { out.push('\n'); (line, letters, back) = (out.len(), 0, false); }
            '\r' => back = true,
            '\u{8}' => if out.len() > line { out.pop(); letters -= 1; },
            '\u{1b}' => match all.next() {
                // Never past the end of the line: one that was cut off would take all that follows with it.
                Some('[') => while all.next_if(|c| *c != '\n').is_some_and(|c| !('@'..='~').contains(&c)) {},
                // A title or a link, until a bell or "ESC \".
                Some(']') => while let Some(c) = all.next_if(|c| *c != '\n') {
                    if c == '\u{1b}' { all.next_if_eq(&'\\'); }
                    if matches!(c, '\u{7}' | '\u{1b}') { break; }
                },
                Some('(' | ')') => { all.next_if(|c| *c != '\n'); }
                Some('\n') => { out.push('\n'); (line, letters, back) = (out.len(), 0, false); }
                _ => {}
            },
            c if c.is_control() && c != '\t' => {}
            c => {
                if std::mem::take(&mut back) { out.truncate(line); letters = 0; }
                let times = if c == '\t' { 8 - letters % 8 } else { 1 };
                for _ in 0..times { out.push(if c == '\t' { ' ' } else { c }); }
                letters += times;
            }
        }
    }
    out.into()
}

/// A line longer than this many letters is cut in pieces, as each one on the screen is laid out whole.
const PIECE: usize = 4000;

/// On which row each line begins, its place in the text, and how many rows there are. Broken after any letter, as a terminal does.
fn wrap(text: &str, fit: Fit, mut wide: impl FnMut(char) -> f32) -> (Vec<(usize, Range<usize>)>, usize) {
    let (mut all, mut row, mut at) = (vec![], 0, 0);
    let piece = (PIECE / fit.letters).max(1);
    for line in text.split('\n') {
        let end = at + line.len();
        if line.is_ascii() {
            while end - at > piece * fit.letters { all.push((row, at..at + piece * fit.letters)); row += piece; at += piece * fit.letters; }
            all.push((row, at..end));
            row += (end - at).div_ceil(fit.letters).max(1);
        } else {
            let (mut from, mut rows, mut sum) = (at, 1, 0.0);
            for (n, c) in line.char_indices() {
                let w = wide(c);
                if sum + w > fit.width() && sum > 0.0 {
                    if rows == piece { all.push((row, from..at + n)); row += rows; (from, rows) = (at + n, 0); }
                    (rows, sum) = (rows + 1, 0.0);
                }
                sum += w;
            }
            all.push((row, from..end));
            row += rows;
        }
        at = end + 1;
    }
    (all, row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{App, Engine, Go, scene::{self, chat}};
    use egui_kittest::kittest::Queryable;
    use loaf_core::command::Picture;
    use loaf_view::Known;
    use serde_json::json;
    use std::cell::RefCell;

    struct World { app: App, known: Known, set_up: bool }
    type Harness = egui_kittest::Harness<'static, World>;

    fn events(bodies: Vec<EventBody>) -> Vec<Event> { bodies.into_iter().zip(1..).map(|(body, seq)| Event { pos: seq, chat: chat(0), seq, at: 0, origin: None, body }).collect() }
    fn began(tool: &str, what: ToolKind, input: serde_json::Value) -> EventBody { EventBody::ToolStarted { tool: tool.into(), name: "n".into(), what, title: format!("title {tool}"), input } }
    fn ended(tool: &str, ok: bool, output: &str, files: &[(&str, Option<&str>)]) -> EventBody { EventBody::ToolEnded { tool: tool.into(), ok, output: output.into(), files: files.iter().map(|(p, d)| FileChange { path: (*p).into(), diff: d.map(Into::into) }).collect() } }
    fn ran(tool: &str, output: &str) -> [EventBody; 2] { [began(tool, ToolKind::Command, json!({ "command": format!("run {tool}") })), ended(tool, true, output, &[])] }

    fn known(bodies: Vec<EventBody>, writing: Vec<Live>) -> Known {
        let k = scene::known(false);
        let line = (**k.chats.get(&chat(0)).unwrap()).clone();
        Known::made_up(Picture { pos: 0, projects: k.projects.values().map(|p| (**p).clone()).collect(), areas: vec![], chats: vec![line], agents: vec![] }, [(chat(0), events(bodies), writing)])
    }
    fn harness(known: Known, tab: Tab) -> Harness { sized(known, tab, vec2(1280.0, 800.0), 1.0) }
    fn sized(known: Known, tab: Tab, size: egui::Vec2, scale: f32) -> Harness {
        let mut app = App::new(Engine::Played(RefCell::default()));
        app.go(Go::Chat(chat(0)), &known);
        app.go(Go::Tab(chat(0), tab), &known);
        let mut h = Harness::builder().with_size(size).with_pixels_per_point(scale).with_step_dt(0.1).build_state(|ctx, w: &mut World| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, true); }
            w.app.frame(ctx, &w.known, scene::NOW);
        }, World { app, known, set_up: false });
        h.run_steps(4);
        h
    }
    fn there(h: &Harness, words: &str) -> bool { h.query_all_by_label_contains(words).next().is_some() }
    fn high(h: &Harness, words: &str) -> f32 { h.get_by_label(words).rect().top() }
    /// One that is on the screen.
    fn seen_line(h: &Harness) -> String { (0..60).flat_map(|c| (0..50).map(move |l| format!("c{c} line {l}"))).find(|w| h.query_by_label(w).is_some()).unwrap() }
    fn wheel(h: &mut Harness, by: f32) {
        h.hover_at(pos2(800.0, 400.0));
        h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, by), modifiers: Default::default() });
        h.run_steps(15);
    }

    #[test]
    fn a_terminals_signs_are_gone() {
        assert!(matches!(clean("a\nb …"), Cow::Borrowed(_)));
        for (raw, shown) in [
            ("\u{1b}[1;31mred\u{1b}[0m\r\nnext\r\r\n", "red\nnext\n"), ("10%\r50%\r100%\ndone\r", "100%\ndone"), ("a\tb\n12345678\tc", "a       b\n12345678        c"),
            ("\u{1b}]8;;http://x\u{1b}\\link\u{1b}]0;title\u{7}!", "link!"), ("ab\u{8}c\n\u{8}d\u{7}", "ac\nd"), ("é\r\u{1b}[Kü\u{1b}", "ü"), ("\u{1b}(Bx\u{1b}[", "x"), ("\u{1b}]0;title\nfailed\u{1b}[\nx\u{1b}\ny", "\nfailed\nx\ny"),
        ] { assert_eq!(clean(raw), shown, "{raw:?}"); }
    }

    #[test]
    fn long_lines_go_on_below() {
        let cut = |text: &str, letters| { let (all, rows) = wrap(text, Fit { letters, one: 1.0 }, |c| if c == '漢' { 2.0 } else { 1.0 }); (all.into_iter().map(|(row, r)| (row, text[r].to_owned())).collect::<Vec<_>>(), rows) };
        let is = |all: &[(usize, &str)], rows| (all.iter().map(|(n, t)| (*n, (*t).to_owned())).collect::<Vec<_>>(), rows);
        assert_eq!(cut("", 4), is(&[(0, "")], 1));
        assert_eq!(cut("abcd\n\nabcdefghi\nx", 4), is(&[(0, "abcd"), (1, ""), (2, "abcdefghi"), (5, "x")], 6));
        assert_eq!(cut("漢漢漢\nx", 5), is(&[(0, "漢漢漢"), (2, "x")], 3));
        for text in ["x".repeat(3 * PIECE + 1), "é".repeat(3 * PIECE + 1)] {
            let (all, rows) = cut(&text, 100);
            assert_eq!((all.len(), all[1].0, rows), (4, 40, 121));
            assert_eq!(all.into_iter().map(|a| a.1).collect::<String>(), text);
        }
    }

    /// Else lines would lie over each other, or have holes between them.
    #[test]
    fn as_many_rows_are_kept_free_as_are_drawn() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let long = format!("{}\nthe next\n{}\nthe last", "0123456789".repeat(77), "é–漢ab".repeat(150));
            for wide in [900.0, 1111.0, 1280.0] {
                let h = sized(known(ran("c", &long).into(), vec![]), Tab::Console, vec2(wide, 1500.0), scale);
                let place = |w: &str| h.get_by_label_contains(w).rect();
                let all = [place("run c"), place("0123"), place("the next"), place("é–"), place("the last")];
                for (n, pair) in all.windows(2).enumerate() { let gap = pair[1].top() - pair[0].bottom() - if n == 0 { UNDER * scale } else { 0.0 }; assert!(gap.abs() < 1.0, "{gap} after {n}, {scale} {wide}: {all:?}"); }
            }
        }
    }

    #[test]
    fn any_size_draws() {
        let mut all: Vec<_> = ran("c", "said\nmore").into();
        all.push(ended("a", true, "", &[("p/a.rs", Some("@@ -1 +9 @@\n-a\n+b\n"))]));
        for tab in [Tab::Code, Tab::Console] { for size in [vec2(1.0, 1.0), vec2(200.0, 90.0), vec2(640.0, 400.0), vec2(5000.0, 300.0)] { sized(known(all.clone(), vec![]), tab, size, 1.0); } }
    }

    #[test]
    fn a_command_is_told_whole() {
        assert_eq!(command(&json!({ "command": "git", "args": ["push", "--force"], "cwd": "other", "is_background": false, "timeout": 5, "description": "d" }), "t"), "git push --force\ncwd: other");
        assert_eq!((command(&json!({ "command": ["a", "b"] }), "t"), command(&json!({ "command": " " }), "t"), command(&json!(null), "t")), ("a b".into(), "t".into(), "t".into()));
    }

    #[test]
    fn a_change_is_read_line_by_line() {
        let read = |d: &str| rows(d).map(|r| match r { Part::From(n) => format!("@{n}"), Part::Line(c, p) => format!("{c:?} {}", &d[p]) }).collect::<Vec<_>>();
        assert_eq!(read("@@ -1,2 +14,3 @@\n same\n-old\r\n+++new\n\\ No newline at end of file\n\n@@ odd"), ["@14", "Same same", "Removed old", "Added ++new", "Same ", "@0"]);
        assert_eq!(read(""), [""; 0]);
    }

    #[test]
    fn files_are_found_once_with_a_name_of_their_own() {
        let one = Some("@@ -1 +1,2 @@\n-a\n+b\n+c\n");
        let all = events(vec![
            ended("a", true, "", &[("p/src/one/mod.rs", one), ("p/src/two/mod.rs", None)]), ended("b", false, "", &[("p/no.rs", one)]),
            ended("c", true, "", &[("p\\src\\one\\mod.rs", one), ("p/main.rs", Some("@@ -0,0 +1 @@\n+x\n"))]), ended("d", true, "", &[("mod.rs", None), ("", None)]),
            began("e", ToolKind::Edit, json!({ "notebook_path": "p/n.ipynb" })), ended("e", true, "", &[]), began("f", ToolKind::Edit, json!({ "file_path": "p/refused.rs" })), ended("f", false, "", &[]),
        ]).into_iter().map(Arc::new).collect::<Vec<_>>();
        let s = Story::of(&all, &mut HashMap::new());
        assert_eq!(s.files.iter().map(|f| (&*f.name, &*f.lines, f.changes.len())).collect::<Vec<_>>(), [("mod.rs (one)", "+4 −2", 2), ("mod.rs (two)", "", 1), ("main.rs", "+1", 1), ("mod.rs", "", 1), ("", "", 1), ("n.ipynb", "", 1)]);
    }

    #[test]
    fn a_file_is_picked_and_its_changes_are_shown() {
        let first = "@@ -1 +1 @@\n-old\n+new\n@@ -40 +40 @@\n+far\n";
        let mut h = harness(known(vec![ended("a", true, "", &[("p/a.rs", Some(first)), ("p/b.rs", None)]), ended("b", true, "", &[("p/a.rs", Some("@@ -7 +7 @@\n+again\n")), ("p/c.rs", Some("@@ -0,0 +1,0 @@\n"))])], vec![]), Tab::Code);
        for words in ["-old", "+new", "From line 40", "+far", "Changed again, from line 7", "+again"] { assert!(there(&h, words), "{words}"); }
        h.get_by_label("b.rs").click(); h.run_steps(3);
        assert!(there(&h, "The agent didn't say what changed") && !there(&h, "+new"));
        h.get_by_label("c.rs").click(); h.run_steps(3);
        assert!(there(&h, "No line is different"));

        // Older events come in: the same file stays open.
        let mut all = vec![ended("z", true, "", &[("p/older.rs", Some("@@ -1 +1 @@\n+older\n"))])];
        all.extend(h.state().known.open[&chat(0)].events.iter().map(|e| e.body.clone()));
        h.state_mut().known = known(all, vec![]);
        h.run_steps(3);
        assert!(there(&h, "older.rs, +1") && there(&h, "No line is different"));

        // Read anew, and as yet without the one that was picked.
        let whole = h.state().known.clone();
        let open = Arc::make_mut(h.state_mut().known.open.get_mut(&chat(0)).unwrap());
        (open.events, open.more) = (Arc::new(open.events[..2].to_vec()), true);
        h.run_steps(2);
        assert!(there(&h, "+older"));
        h.state_mut().known = whole;
        h.run_steps(2);
        assert!(there(&h, "No line is different"), "it is open again");
    }

    #[test]
    fn a_huge_change_draws_only_what_is_seen() {
        let mut diff = format!("@@ -0,0 +1,100001 @@\n+{}\n", "x".repeat(1 << 20));
        for n in 0..100_000 { diff += &format!("+line {n}\n"); }
        let mut h = harness(known(vec![ended("a", true, "", &[("a", Some(&diff))])], vec![]), Tab::Code);
        let drawn = |h: &Harness| h.query_all_by_label_contains("+line ").count();
        assert!((10..60).contains(&drawn(&h)), "{}", drawn(&h));
        assert!(h.query_all_by_label_contains("+xxx").all(|x| x.rect().width() < 20_000.0));
        wheel(&mut h, -100_000.0);
        assert!((10..60).contains(&drawn(&h)) && !there(&h, "+line 0"));
    }

    #[test]
    fn commands_say_how_they_ended() {
        let mut all = vec![began("lost", ToolKind::Command, json!({})), EventBody::RunEnded { run: RunId(Default::default()), end: RunEnd::Lost }];
        all.extend(ran("quiet", "\n"));
        all.extend([began("bad", ToolKind::Command, json!({ "command": ["git", "push"] })), ended("bad", false, "\u{1b}[31mrefused", &[]), began("read", ToolKind::Read, json!({ "command": "not a command" })), began("now", ToolKind::Command, json!({ "command": "test" }))]);
        let mut h = harness(known(all.clone(), vec![Live::Tool { tool: "now".into(), piece: "1 passed\n".into() }]), Tab::Console);
        for words in ["title lost", "Cut off: how it ended isn't known", "run quiet", "It said nothing", "git push", "refused", "Didn't succeed", "test", "1 passed", "Still running"] { h.get_by_label(words); }
        assert!(!there(&h, "not a command"));
        // First the user has to allow it.
        let ask = Ask { id: "q".into(), tool: Some("now".into()), title: String::new(), details: String::new(), what: AskWhat::Questions { questions: vec![] } };
        let mut asked = all.clone();
        asked.push(EventBody::Asked { ask });
        h.state_mut().known = known(asked.clone(), vec![]);
        h.run_steps(2);
        assert!(there(&h, "Waits for your answer") && !there(&h, "Still running"));
        asked.push(EventBody::AskAnswered { ask: "q".into(), answer: Answer::Skipped });
        h.state_mut().known = known(asked, vec![]);
        h.run_steps(2);
        assert!(!there(&h, "Waits for your answer") && there(&h, "Still running"));
        // It says more, then ends.
        h.state_mut().known = known(all.clone(), vec![Live::Tool { tool: "now".into(), piece: "1 passed\n2 passed\n".into() }]);
        h.run_steps(2);
        h.get_by_label("2 passed");
        all.push(ended("now", true, "all passed", &[]));
        h.state_mut().known = known(all, vec![]);
        h.run_steps(2);
        h.get_by_label("all passed");
        assert!(!there(&h, "Still running") && !there(&h, "1 passed"));
    }

    #[test]
    fn the_end_stays_in_sight_and_who_reads_above_is_not_moved() {
        let long = |n: usize| ran(&format!("c{n}"), &(0..50).map(|l| format!("c{n} line {l}")).collect::<Vec<_>>().join("\n"));
        let some = |r: Range<usize>| known(r.flat_map(long).collect(), vec![]);
        let mut h = harness(some(10..20), Tab::Console);
        assert!(there(&h, "c19 line 49") && !there(&h, "c10 line 0"), "it begins at the end");
        assert!(h.query_all_by_label_contains(" line ").count() < 60);
        h.state_mut().known = some(10..21);
        h.run_steps(2);
        assert!(there(&h, "c20 line 49"), "a new one is followed");

        wheel(&mut h, 3000.0);
        let words = seen_line(&h);
        let was = high(&h, &words);
        // One more at the end.
        h.state_mut().known = some(10..22);
        h.run_steps(2);
        assert_eq!(high(&h, &words), was);
        // And older ones above it: the numbers of the events that are here stay the same.
        let numbered = |more: bool| {
            let mut k = some(5..22);
            let open = Arc::make_mut(k.open.get_mut(&chat(0)).unwrap());
            if more { open.events = Arc::new(open.events[10..].to_vec()); open.more = true; }
            k
        };
        h.state_mut().known = numbered(true);
        h.run_steps(2);
        wheel(&mut h, 1000.0);
        let words = seen_line(&h);
        let was = high(&h, &words);
        h.state_mut().known = numbered(false);
        h.run_steps(2);
        assert_eq!(high(&h, &words), was);
        wheel(&mut h, 1e6);
        assert!(there(&h, "c5 line 0"));
    }

    #[test]
    fn nothing_there_is_said_plainly() {
        for (tab, none) in [(Tab::Code, "This chat hasn't changed any files"), (Tab::Console, "This chat hasn't run any commands")] {
            let mut h = harness(known(vec![EventBody::TurnStarted], vec![]), tab);
            h.get_by_label(none);
            Arc::make_mut(h.state_mut().known.open.get_mut(&chat(0)).unwrap()).more = true;
            h.run_steps(2);
            assert!(!there(&h, none) && there(&h, "Older parts aren't here yet"));
            let mut other = h.state().known.clone();
            let mut broken = OpenChat::default();
            broken.trouble = Some("the disk is broken".into());
            other.open.insert(chat(0), Arc::new(broken));
            h.state_mut().known = other;
            h.run_steps(2);
            assert!(there(&h, "the disk is broken") && !there(&h, "Older parts") && !there(&h, none));
        }
    }
}
