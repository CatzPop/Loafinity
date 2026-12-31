//! The open chat: all that was said and done in it.
//!
//! [`build`] makes rows of the events, only when there are other events. A row is laid out only while it is on screen; how high it was then is kept, and
//! until then guessed. What the user reads is held by the row it is in ([`At`]), so nothing that comes above or below moves it. What isn't history yet
//! (questions, messages that wait, what is being written) stands under the rows.
//!
//! Not shown: a changed setting (it stands under the box to type in, and an agent tells its own names for them at each start), and lines the plug-in doesn't
//! know (they are raw, and kept in the history).

use crate::here::*;
use egui::{Align, Label, Layout, Popup, Rect, RichText, ScrollArea, SetOpenCommand, Ui, UiBuilder, text::LayoutJob, pos2, vec2};
use loaf_core::{Millis, command::*, event::*, ids::*, status::ChatState};
use loaf_look::*;
use loaf_view::{How, Link, OpenChat};
use pulldown_cmark as md;
use std::{collections::{BTreeMap, BTreeSet, HashMap, HashSet}, ops::Range, rc::Rc, sync::Arc};

/// How high a row is taken for until it was on screen.
const GUESS: f32 = 60.0;
/// Between a message and what is said about it.
const CLOSE: f32 = 4.0;
/// So many lines of what a command said; all of it is in the Console tab.
const LINES_SHOWN: usize = 12;
/// To an agent whose turn ended early. What it was doing it knows itself.
const GO_ON: &str = "Go on with what you were doing.";

/// What it keeps between two frames.
#[derive(Default)]
pub struct State { chats: HashMap<ChatId, One> }

#[derive(Default)]
struct One {
    /// What `built` was made of.
    of: Option<Arc<Vec<Arc<Event>>>>,
    built: Built,
    at: At,
    width: f32,
    /// How high the part under the rows was, and what the rows are seen in.
    tail: f32,
    high: f32,
    /// Left free above the first row. A chat that doesn't fill its place stands just above the box, where the next words come: what is opened in it
    /// moves up what is above, as below it a question could go out of sight.
    space: f32,
    /// By the number of any step in it: folded steps that are open.
    unfolded: BTreeSet<u64>,
    /// The row that was just opened, until it is known how high it became.
    opened: Option<u64>,
    drafts: HashMap<AskId, Draft>,
    /// When something first stood under the rows, for its movement.
    began: HashMap<egui::Id, f64>,
    sending: usize,
}

/// Where the user is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum At { /** At the newest, and staying there. */ #[default] End, /** The top of the screen is this far below the top of this row. */ Row(u64, f32) }

/// An answer that isn't given yet.
#[derive(Default)]
struct Draft { /** The "no" that was clicked, and why. */ no: Option<(String, String)>, begun: bool, picked: BTreeSet<(usize, usize)>, own: Vec<String> }

#[derive(Default)]
struct Built {
    rows: Vec<Row>,
    /// Messages that wait, and those of which nobody knows whether they arrived.
    open: Vec<usize>,
    stop: Option<Stop>,
    turn: Option<Millis>,
    /// Messages and questions stand where they were sent or answered: by the number of their event, the key of that row. [`UNDER`]: they still stand
    /// under the rows.
    placed: HashMap<u64, u64>,
    /// Tools that run.
    runs: HashSet<ToolId>,
}
const UNDER: u64 = u64::MAX;

/// Why the last turn ended early.
struct Stop { key: u64, why: String, /** In the middle of something. */ middle: bool, /** The agent said why, and hasn't been started again since. */ told: bool }

struct Row { /** Counts up, and stays when older rows come. */ key: u64, what: What, high: Option<f32>, since: f64, text: Option<Rc<Vec<Block>>> }

/// Numbers are places in the events.
#[derive(Debug, PartialEq)]
enum What { You(usize), Said(usize), Did(Vec<Step>), Files(Vec<usize>), Note(String), Notice(String) }

#[derive(Debug, PartialEq)]
struct Step { at: usize, seq: u64, end: Option<usize>, /** Its agent ended first. */ cut: bool }

fn build(open: &OpenChat) -> Built {
    use EventBody as E;
    let mut b = Built::default();
    let (mut added, mut tools, mut asks, mut files, mut unclear) = (BTreeMap::new(), HashMap::new(), HashMap::new(), vec![], HashSet::new());
    fn push(b: &mut Built, key: u64, what: What) {
        if let Some(Stop { key, why, middle: true, .. }) = b.stop.take() { b.rows.push(Row { key, what: What::Note(why), high: None, since: f64::NEG_INFINITY, text: None }); }
        b.rows.push(Row { key, what, high: None, since: f64::NEG_INFINITY, text: None });
    }
    for (n, e) in open.events.iter().enumerate() {
        let key = e.seq * 2;
        match &e.body {
            E::MessageAdded { message, .. } => { added.insert(*message, n); }
            E::MessageMoved { message, state } => match state {
                // It stands where the agent got it, not where it was written.
                MessageState::Sent | MessageState::TakenUp | MessageState::Answered => if !matches!(open.messages.get(message), Some(MessageState::Waiting | MessageState::Unclear | MessageState::TakenBack)) && let Some(at) = added.remove(message) { b.placed.insert(open.events[at].seq, key); push(&mut b, key, What::You(at)); },
                // The user may still want its words.
                MessageState::TakenBack => if let Some(at) = added.remove(message) && let E::MessageAdded { text, attachments, .. } = &open.events[at].body {
                    b.placed.insert(open.events[at].seq, key);
                    push(&mut b, key, What::Note(format!("{}: {}", if unclear.contains(message) { "Nobody can tell whether the agent got this" } else { "Not sent" }, whole(text, attachments))));
                },
                MessageState::Unclear => { unclear.insert(*message); }
                MessageState::Waiting => {}
            },
            E::Text { text, .. } => if !text.trim().is_empty() { push(&mut b, key, What::Said(n)); },
            E::Thinking { .. } | E::ToolStarted { .. } => {
                if !matches!(b.rows.last(), Some(Row { what: What::Did(_), .. })) || b.stop.as_ref().is_some_and(|s| s.middle) { push(&mut b, key, What::Did(vec![])); }
                let row = b.rows.len() - 1;
                if let Some(Row { what: What::Did(steps), .. }) = b.rows.last_mut() {
                    if let E::ToolStarted { tool, .. } = &e.body { tools.insert(tool.clone(), (row, steps.len())); }
                    steps.push(Step { at: n, seq: e.seq, end: None, cut: false });
                }
            }
            E::ToolEnded { tool, files: changed, .. } => {
                if let Some((row, step)) = tools.remove(tool) && let What::Did(steps) = &mut b.rows[row].what { steps[step].end = Some(n); }
                if !changed.is_empty() { files.push(n); }
            }
            E::Asked { ask } => { asks.insert(ask.id.clone(), (ask, e.seq)); }
            E::AskAnswered { ask, answer } => if let Some((ask, seq)) = asks.remove(ask) { b.placed.insert(seq, key); push(&mut b, key, What::Note(answered(ask, answer))); },
            E::AskGone { ask } => if let Some((ask, seq)) = asks.remove(ask) { b.placed.insert(seq, key); push(&mut b, key, What::Note(format!("No longer asked: {}", about(ask)))); },
            E::TurnStarted => b.turn = Some(e.at),
            E::TurnEnded { end, .. } => {
                b.turn = None;
                if !files.is_empty() { push(&mut b, key, What::Files(std::mem::take(&mut files))); }
                let why = match end {
                    TurnEnd::Finished => { b.stop = None; continue }
                    TurnEnd::Stopped => "This turn was stopped.".into(),
                    TurnEnd::CutOff => match b.stop.take() { Some(s) => s.why, None => "The agent ended in the middle of this.".into() },
                    TurnEnd::Failed { reason, why: FailWhy::Limit } => format!("The limit of the plan is reached. {reason}"),
                    TurnEnd::Failed { reason, why: FailWhy::SignIn } => format!("Sign in with the agent's own program first. {reason}"),
                    TurnEnd::Failed { reason, .. } => format!("It went wrong: {reason}"),
                };
                b.stop = Some(Stop { key: key + 1, why, middle: true, told: matches!(end, TurnEnd::Failed { .. }) });
            }
            E::RunEnded { end, .. } => {
                for (_, (row, step)) in tools.drain() { if let What::Did(steps) = &mut b.rows[row].what { steps[step].cut = true; } }
                asks.clear();
                let in_turn = b.turn.take().is_some();
                // That it then ended too says less than why.
                if !in_turn && b.stop.as_ref().is_some_and(|s| s.told) { continue; }
                let middle = in_turn || b.stop.as_ref().is_some_and(|s| s.middle);
                let why = match end {
                    RunEnd::Asked => continue,
                    RunEnd::Died { code } => format!("The agent ended by itself{}. Nothing that was said is lost.", code.map_or(String::new(), |c| format!(" (code {c})"))),
                    RunEnd::Lost => "Stopped, for example because the PC restarted. Nothing that was said is lost.".into(),
                    RunEnd::CouldNotStart { reason } => format!("The agent couldn't start: {reason}"),
                };
                b.stop = Some(Stop { key: key + 1, why, middle, told: false });
            }
            E::Notice { level, text } => push(&mut b, key, if *level == NoticeLevel::Info { What::Note(text.clone()) } else { What::Notice(text.clone()) }),
            E::Closed => push(&mut b, key, What::Note("Closed".into())),
            E::RunStarted { .. } => if let Some(s) = &mut b.stop { s.told = false; },
            E::SessionKnown { .. } | E::TokensUsed { .. } | E::LimitsSeen { .. } | E::SettingChanged { .. } | E::TitleChanged { .. } | E::Reopened | E::Unknown { .. } => {}
        }
    }
    b.open = added.into_iter().filter(|(m, _)| matches!(open.messages.get(m), Some(MessageState::Waiting | MessageState::Unclear))).map(|(_, n)| n).collect();
    b.open.sort_unstable();
    b.placed.extend(b.open.iter().map(|n| open.events[*n].seq).chain(asks.into_values().map(|a| a.1)).map(|seq| (seq, UNDER)));
    b.runs = tools.into_keys().collect();
    b
}

/// What was asked, in one line.
fn about(ask: &Ask) -> String {
    if !matches!(ask.what, AskWhat::Approval { .. }) { return clean(&ask.title); }
    // What isn't simple comes as JSON, and that begins with a bracket.
    let json = serde_json::from_str::<serde_json::Value>(&ask.details).unwrap_or_default();
    let first = json["command"].as_str().unwrap_or(&ask.details).lines().next().unwrap_or_default();
    clean(if first.chars().any(char::is_alphanumeric) { first } else { &ask.title })
}

fn answered(ask: &Ask, answer: &Answer) -> String {
    match (answer, &ask.what) {
        (Answer::Choice { id, reason }, AskWhat::Approval { options, .. }) => {
            let said = options.iter().find(|o| o.id == *id).map_or(id, |o| &o.label);
            format!("{said}: {}{}", about(ask), reason.as_ref().map_or(String::new(), |r| format!("\nYou said: {r}")))
        }
        (Answer::Questions { answers }, AskWhat::Questions { questions }) => answers.iter().map(|a| {
            let q = questions.iter().find(|q| q.id == a.question);
            let picked = a.options.iter().map(|o| q.and_then(|q| q.options.iter().find(|x| x.id == *o)).map_or(o, |x| &x.label));
            format!("{} {}", q.map_or(&a.question, |q| &q.text), picked.chain(&a.text).cloned().collect::<Vec<_>>().join(", "))
        }).collect::<Vec<_>>().join("\n"),
        _ => format!("Skipped: {}", about(ask)),
    }
}

/// Signs that show nothing, or turn the line around, are written out: the user decides on what is really run.
pub(crate) fn clean(s: &str) -> String {
    let hidden = |c: char| c.is_control() && !matches!(c, '\n' | '\t') || matches!(c, '\u{ad}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}');
    s.replace("\r\n", "\n").chars().fold(String::new(), |mut out, c| { if hidden(c) { out.extend(c.escape_unicode()); } else { out.push(c); } out })
}

fn many(n: usize, one: &str) -> String { if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") } }
fn took(ms: Millis) -> String { match ms / 1000 { s @ 0..60 => format!("{s} s"), s @ 60..3600 => format!("{} min", s / 60), s => format!("{} h {} min", s / 3600, s / 60 % 60) } }

/// "Read 3 files, edited 2 files, ran 1 command".
fn sum(steps: &[Step], events: &[Arc<Event>], live: bool) -> String {
    let (mut done, mut failed, mut now) = (Vec::<(ToolKind, BTreeSet<String>)>::new(), 0, None);
    for s in steps {
        let EventBody::ToolStarted { tool, what, title, .. } = &events[s.at].body else { continue };
        if live && s.end.is_none() && !s.cut { now = Some(title); continue; }
        // The same file twice is one file.
        let mut each = if matches!(what, ToolKind::Read | ToolKind::Edit) { vec![title.clone()] } else { vec![tool.0.clone()] };
        if let Some(EventBody::ToolEnded { ok, files, .. }) = s.end.map(|n| &events[n].body) {
            if !ok { failed += 1; if *what == ToolKind::Edit { continue; } }
            if *what == ToolKind::Edit && !files.is_empty() { each = files.iter().map(|f| f.path.clone()).collect(); }
        }
        match done.iter_mut().find(|d| d.0 == *what) { Some(d) => d.1.extend(each), None => done.push((*what, each.into_iter().collect())) }
    }
    let mut parts: Vec<_> = done.into_iter().map(|(what, each)| { let n = each.len(); match what {
        ToolKind::Read => format!("read {}", many(n, "file")),
        ToolKind::Edit => format!("edited {}", many(n, "file")),
        ToolKind::Command => format!("ran {}", many(n, "command")),
        ToolKind::Search => format!("searched {}", many(n, "time")),
        ToolKind::Web => format!("looked on the web {}", many(n, "time")),
        ToolKind::Agent => format!("started {}", many(n, "helper")),
        ToolKind::Other => format!("used {}", many(n, "other tool")),
    } }).collect();
    if failed > 0 { parts.push(format!("{failed} failed")); }
    if let Some(now) = now { parts.push(format!("now: {now}")); }
    if parts.is_empty() { parts.push("thought about it".into()); }
    let s = parts.join(", ");
    s.chars().take(1).flat_map(char::to_uppercase).chain(s.chars().skip(1)).collect()
}

/// Lines that came and went, of these ends of tools, and how many files.
fn changed(ends: &[usize], events: &[Arc<Event>]) -> (usize, String) {
    let (mut paths, mut plus, mut minus) = (BTreeSet::new(), 0, 0);
    for n in ends { if let EventBody::ToolEnded { files, .. } = &events[*n].body { for f in files {
        paths.insert(&f.path);
        // Nothing before the first "@@": those lines name the files.
        for l in f.diff.iter().flat_map(|d| d.lines().skip_while(|l| !l.starts_with("@@"))) { match l.as_bytes().first() { Some(b'+') => plus += 1, Some(b'-') => minus += 1, _ => {} } }
    } } }
    (paths.len(), if plus + minus == 0 { String::new() } else { format!("+{plus} −{minus}") })
}

impl State {
    pub fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine) {
        self.chats.retain(|c, _| here.known.chats.contains_key(c));
        let Some(open) = here.known.open.get(&line.id) else { return };
        if !open.ready {
            ui.add_space(EDGES);
            column(ui, |ui| match &open.trouble { Some(why) => { notice(ui, why, &[]); } None => { ui.label(side("Loading")); } });
            return;
        }
        self.chats.entry(line.id).or_default().show(ui, here, line, open);
    }
}

impl One {
    fn show(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine, open: &OpenChat) {
        let time = ui.input(|i| i.time);
        let fresh = self.of.is_none();
        let sending = here.known.sending(line.id).count();
        if self.of.as_ref().is_none_or(|of| !Arc::ptr_eq(of, &open.events)) { self.rebuild(open, time); }
        // What the user just sent is what they want to see.
        if sending > self.sending { self.at = At::End; }
        self.sending = sending;
        if let Some((_, seq)) = here.place.filter(|p| p.0 == line.id) && (open.first() <= seq || !open.more) {
            let key = self.built.placed.get(&seq).copied().unwrap_or(seq * 2 + 1);
            self.at = self.built.rows.get(self.row(key)).filter(|_| key != UNDER).map_or(At::End, |r| At::Row(r.key, -EDGES));
            here.arrived();
        }

        let width = (ui.available_width() - 2.0 * EDGES).clamp(0.0, COLUMN);
        if self.width != width { self.width = width; for r in &mut self.built.rows { r.high = None; } }
        self.high = ui.available_height();
        self.space = 0.0;
        self.space = (self.high - self.total()).max(0.0);
        if let Some(key) = self.opened && let n = self.row(key) && let Some(high) = self.built.rows.get(n).and_then(|r| r.high) {
            self.opened = None;
            // What was clicked stays where it is, unless what it opened wouldn't be seen.
            if let At::Row(at, down) = self.at {
                let (y, now) = (self.top(n), self.top(self.row(at)) + down);
                self.at = At::Row(key, now.max((y + high + EDGES - self.high).min(y - EDGES)).max(0.0) - y);
            }
        }
        let wanted = match self.at {
            _ if self.space > 0.0 => 0.0,
            At::End => self.total() - self.high,
            At::Row(key, down) => self.top(self.row(key)) + down,
        }.max(0.0);
        let (mut other, mut toggled) = (false, None);
        let out = ScrollArea::vertical().id_salt(("chat", line.id)).auto_shrink(false).vertical_scroll_offset(wanted).show_viewport(ui, |ui, seen| {
            let before = self.total();
            let all = ui.max_rect();
            let left = all.left() + (all.width() - width) / 2.0;
            let place = |y: f32| Rect::from_min_size(pos2(left, all.top() + y), vec2(width, 10_000.0));
            if open.more { ui.new_child(UiBuilder::new().max_rect(place(self.space + 2.0))).label(side("Loading older messages")); }
            let mut y = self.top(0);
            for n in 0..self.built.rows.len() {
                let high = self.built.rows[n].high.unwrap_or(GUESS);
                if y + high >= seen.top() && y <= seen.bottom() {
                    // By its key, so what is selected in it stays selected when others come.
                    let mut ui = ui.new_child(UiBuilder::new().id(egui::Id::new(("row", line.id, self.built.rows[n].key))).max_rect(place(y)));
                    if self.draw(&mut ui, here, line, open, n) { toggled = Some(n); }
                    let now = ui.min_rect().height();
                    if self.built.rows[n].high.is_none_or(|h| (h - now).abs() > 0.5) { self.built.rows[n].high = Some(now); other = true; }
                    y += now + MESSAGE_GAP;
                } else { y += high + MESSAGE_GAP; }
            }
            if y <= seen.bottom() || self.tail == 0.0 {
                let mut ui = ui.new_child(UiBuilder::new().id(egui::Id::new(("tail", line.id))).max_rect(place(y)));
                ui.spacing_mut().item_spacing.y = MESSAGE_GAP;
                self.under(&mut ui, here, line, open, fresh, time);
                let now = ui.min_rect().height();
                if (self.tail - now).abs() > 0.5 { self.tail = now; other = true; }
            }
            ui.allocate_rect(Rect::from_min_size(all.min, vec2(all.width(), self.total())), egui::Sense::hover());
            other |= (before - self.total()).abs() > 0.5;
        });
        let (offset, end) = (out.state.offset.y, self.total() - out.inner_rect.height());
        self.high = out.inner_rect.height();
        // After a click that opens something it is held by a row, also at the end.
        if offset >= end - 1.0 && toggled.is_none() || self.at == At::End && offset >= wanted - 0.5 && toggled.is_none() { self.at = At::End; }
        // Held by the same row until the user scrolls: another one may still get its height.
        else if self.at == At::End || toggled.is_some() || (offset - wanted).abs() > 0.5 {
            let mut y = self.top(0);
            for r in &self.built.rows {
                let next = y + r.high.unwrap_or(GUESS) + MESSAGE_GAP;
                self.at = At::Row(r.key, offset - y);
                if next > offset { break; }
                y = next;
            }
        }
        if let Some(n) = toggled && let What::Did(steps) = &self.built.rows[n].what {
            let was = steps.iter().any(|s| self.unfolded.contains(&s.seq));
            for s in steps { self.unfolded.remove(&s.seq); }
            if !was && let Some(s) = steps.first() { self.unfolded.insert(s.seq); self.opened = Some(self.built.rows[n].key); }
            self.built.rows[n].high = None;
            ui.ctx().request_repaint();
        }
        // Drawn once more before anybody sees it, now that the heights are known.
        if other { ui.ctx().request_discard("the chat has another height"); ui.ctx().request_repaint(); }
        if open.more && offset < 1.5 * self.high { here.older(line.id); }
    }

    fn rebuild(&mut self, open: &OpenChat, time: f64) {
        let old = std::mem::replace(&mut self.built, build(open));
        // Older ones slide in nowhere, and neither does what stood below already as it was being sent.
        let last = if self.sending > 0 { None } else { old.rows.last().map(|r| r.key) };
        let mut old = old.rows.into_iter().peekable();
        for r in &mut self.built.rows {
            while old.next_if(|o| o.key < r.key).is_some() {}
            if let Some(o) = old.next_if(|o| o.key == r.key) { (r.high, r.since) = (o.high, o.since); if o.what == r.what { r.text = o.text; } }
            else if last.is_some_and(|l| r.key > l) && matches!(r.what, What::You(_)) { r.since = time; }
        }
        self.of = Some(open.events.clone());
    }

    /// The row that holds this key: the last one that doesn't begin after it.
    fn row(&self, key: u64) -> usize { self.built.rows.partition_point(|r| r.key <= key).saturating_sub(1) }
    fn top(&self, row: usize) -> f32 { EDGES + self.space + self.built.rows[..row.min(self.built.rows.len())].iter().map(|r| r.high.unwrap_or(GUESS) + MESSAGE_GAP).sum::<f32>() }
    fn total(&self) -> f32 { self.top(self.built.rows.len()) + self.tail + EDGES }

    /// `true`: it was clicked to open or fold.
    fn draw(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine, open: &OpenChat, n: usize) -> bool {
        let r = &mut self.built.rows[n];
        let mut clicked = false;
        match &r.what {
            What::You(at) => slide_in(ui, r.since, |ui| your(ui, &open.events[*at].body)),
            What::Said(at) => if let EventBody::Text { text, .. } = &open.events[*at].body { blocks(ui, r.text.get_or_insert_with(|| Rc::new(parse(text))), false) },
            What::Note(words) => { ui.add(Label::new(side(words)).wrap()); }
            What::Notice(words) => { notice(ui, words, &[]); }
            What::Files(ends) => { let (n, lines) = changed(ends, &open.events); if files(ui, &format!("{} changed", many(n, "file")), &lines).clicked() { here.go(Go::Tab(line.id, Tab::Code)); } }
            What::Did(steps) => {
                clicked = did(ui, &sum(steps, &open.events, line.state.is_open())).clicked();
                if steps.iter().any(|s| self.unfolded.contains(&s.seq)) { ui.indent("steps", |ui| for s in steps { step(ui, here, line, open, s); }); }
            }
        }
        let words = match &r.what { What::You(at) | What::Said(at) => match &open.events[*at].body { EventBody::MessageAdded { text, .. } | EventBody::Text { text, .. } => text, _ => "" }, _ => "" };
        if !words.is_empty() { menu(ui, egui::Id::new(("menu", line.id, r.key)), words); }
        clicked
    }

    /// Everything that isn't history yet.
    fn under(&mut self, ui: &mut Ui, here: &mut Here, line: &ChatLine, open: &OpenChat, fresh: bool, time: f64) {
        let mut there = HashSet::new();
        let mut since = |id: egui::Id| { there.insert(id); *self.began.entry(id).or_insert(if fresh { f64::NEG_INFINITY } else { time }) };
        if open.events.is_empty() && self.sending == 0 { ui.label(side("Nothing was said yet.")); }
        for w in &open.writing { match &w.live {
            Live::Text { piece, .. } => blocks(ui, &parse(piece), true),
            Live::Thinking { .. } => { ui.label(side("Thinking")); }
            // One that runs stands among the steps; the others are only being given what to do.
            Live::Tool { tool, .. } => if !self.built.runs.contains(tool) { ui.label(side("Preparing the next step")); },
        } }
        if let Some(why) = &open.trouble { notice(ui, &format!("Not all of this chat can be shown: {why}"), &[]); }

        for ask in &line.asks {
            slide_in(ui, since(egui::Id::new(("ask", &ask.id.0))), |ui| ui.push_id(&ask.id.0, |ui| answer(ui, here, line, ask, self.drafts.entry(ask.id.clone()).or_default())));
        }
        self.drafts.retain(|id, _| line.asks.iter().any(|a| a.id == *id));
        for n in &self.built.open {
            let EventBody::MessageAdded { message, text, attachments } = &open.events[*n].body else { continue };
            if open.messages.get(message) != Some(&MessageState::Unclear) { continue; }
            question(ui, "Nobody can tell whether the agent got this message. Send it again?", None, |ui| {
                ui.add(Label::new(side(whole(text, attachments))).wrap());
                across(ui, |ui| for (kind, words, send_again) in [(Kind::Main, "Send again", true), (Kind::Normal, "Leave it", false)] {
                    if button(ui, kind, words).clicked() { here.tell(Command::Settle { chat: line.id, message: *message, send_again }); }
                });
            });
        }
        if let (ChatState::YourTurn, true, Some(Need::Reply(t) | Need::Decision(t))) = (line.state, line.asks.is_empty(), &line.need) && !t.trim().is_empty() { question(ui, t, None, |_| ()); }

        let waits = self.built.open.iter().any(|n| matches!(&open.events[*n].body, EventBody::MessageAdded { message, .. } if open.messages.get(message) == Some(&MessageState::Waiting)));
        if line.state == ChatState::Stopped {
            let why = self.built.stop.as_ref().map_or("Stopped.", |s| &s.why);
            let why = if waits { format!("{why} A message still waits: it goes out when you continue.") } else { why.into() };
            let coming = here.known.asked.values().any(|a| a.how == How::OnItsWay && matches!(a.command, Command::Resume { chat } if chat == line.id)) || here.known.sending(line.id).any(|(_, a)| matches!(a.how, How::OnItsWay | How::Saved(_)));
            if notice(ui, &why, if coming { &[] } else { &[(Kind::Main, "Continue")] }).is_some() {
                // An agent that is only started again does nothing by itself.
                let held = waits || open.messages.values().any(|s| *s == MessageState::Sent);
                here.tell(if held { Command::Resume { chat: line.id } } else { Command::Send { chat: line.id, text: GO_ON.into(), attachments: vec![], when: When::Soon } });
            }
        } else if let Some(Stop { why, middle: true, .. }) = &self.built.stop { ui.add(Label::new(side(why)).wrap()); }

        let works = line.state == ChatState::Working;
        for n in &self.built.open {
            let EventBody::MessageAdded { message, text, attachments } = &open.events[*n].body else { continue };
            if open.messages.get(message) != Some(&MessageState::Waiting) { continue; }
            let back = ui.push_id(message.0, |ui| { ui.spacing_mut().item_spacing.y = CLOSE; if works && !line.paused { later(ui, &whole(text, attachments)).clicked() } else {
                your(ui, &open.events[*n].body);
                below(ui, if line.paused { "Goes out when the chats go on" } else { "Not sent yet" }, &["Take back"]).is_some()
            } }).inner;
            if back { here.tell(Command::TakeBack { chat: line.id, message: *message }); }
        }
        on_its_way(ui, here, line, &mut since);
        self.began.retain(|id, _| there.contains(id));

        if works {
            let long = self.built.turn.map(|t| took(here.now.saturating_sub(t)));
            state(ui, Mark::Working, &if line.paused { "Paused".into() } else { long.map_or("Working".into(), |l| format!("Working, {l}")) }, line.paused);
            // The time also goes on when nothing else moves.
            if !line.paused { ui.ctx().request_repaint_after(std::time::Duration::from_secs(1)); }
        } else if let (ChatState::Waiting, Some(Need::Waiting(t))) = (line.state, &line.need) { state(ui, Mark::Waiting, &format!("Waiting for {t}"), line.paused); }
    }
}

/// Messages the engine hasn't saved yet, and what it refused.
fn on_its_way(ui: &mut Ui, here: &Here, line: &ChatLine, since: &mut impl FnMut(egui::Id) -> f64) {
    for (id, a) in here.known.sending(line.id) {
        let Command::Send { text, attachments, .. } = &a.command else { continue };
        slide_in(ui, since(egui::Id::new(("sending", id.0))), |ui| ui.push_id(id.0, |ui| {
            ui.spacing_mut().item_spacing.y = CLOSE;
            bubble(ui, text, attachments);
            let (words, links): (_, &[&str]) = match &a.how {
                How::Refused(p) => (format!("Not sent: {p}"), &["Send again", "Drop"]),
                How::NoAnswer => ("The engine gave no answer. It may have it all the same.".into(), &["Hide"]),
                How::OnItsWay if !matches!(here.known.link, Link::On { .. }) => ("Goes out when the engine is there".into(), &[]),
                _ => return,
            };
            if let Some(n) = below(ui, &words, links) {
                if links[n] == "Send again" { here.tell(a.command.clone()); }
                here.forget(id);
            }
        }));
    }
    for (id, a) in here.known.asked.iter() {
        let Some(why) = failed(&a.how).filter(|_| of_chat(&a.command, line.id)) else { continue };
        // Another screen was first: what it says is seen by itself.
        if let Command::Answer { ask, .. } = &a.command { if !line.asks.iter().any(|x| x.id == *ask) { here.forget(*id); } continue; }
        if ui.push_id(id.0, |ui| notice(ui, &format!("That didn't work: {why}"), &[(Kind::Normal, "Hide")])).inner.is_some() { here.forget(*id); }
    }
}

/// Why it wasn't done, as far as is known.
fn failed(how: &How) -> Option<String> { match how { How::Refused(p) => Some(p.to_string()), How::NoAnswer => Some("the engine gave no answer".into()), _ => None } }
/// The commands that are given here.
fn of_chat(c: &Command, of: ChatId) -> bool { matches!(c, Command::Resume { chat } | Command::Settle { chat, .. } | Command::TakeBack { chat, .. } | Command::Answer { chat, .. } if *chat == of) }

fn your(ui: &mut Ui, e: &EventBody) { if let EventBody::MessageAdded { text, attachments, .. } = e { bubble(ui, text, attachments); } }
fn bubble(ui: &mut Ui, text: &str, files: &[Attachment]) {
    if !text.is_empty() || files.is_empty() { you(ui, text); }
    if !files.is_empty() { below(ui, &with(files), &[]); }
}
fn with(files: &[Attachment]) -> String { format!("With {}", files.iter().map(|a| match a { Attachment::Image { .. } => "a picture", Attachment::Path { path } => path }).collect::<Vec<_>>().join(", ")) }
/// A message in one piece of text, so one that is only a picture isn't empty.
fn whole(text: &str, files: &[Attachment]) -> String { if files.is_empty() { text.into() } else { format!("{text}\n{}", with(files)).trim_start().into() } }

/// A right click on a message copies all of it, as it was written: a selection is lost when one of its ends goes out of sight.
fn menu(ui: &Ui, id: egui::Id, words: &str) {
    let r = ui.interact(ui.min_rect(), id, egui::Sense::hover());
    let asked = ui.rect_contains_pointer(r.rect) && ui.input(|i| i.pointer.secondary_clicked());
    Popup::menu(&r).open_memory(asked.then_some(SetOpenCommand::Bool(true))).at_pointer_fixed().show(|ui| if link(ui, "Copy message", false).clicked() { ui.ctx().copy_text(words.into()); });
}
/// Words under a bubble, on the right, and links behind them.
fn below(ui: &mut Ui, words: &str, links: &[&str]) -> Option<usize> {
    ui.with_layout(Layout::top_down(Align::Max), |ui| ui.add(Label::new(side(words)).wrap()));
    if links.is_empty() { return None; }
    ui.horizontal(|ui| ui.with_layout(Layout::right_to_left(Align::Center), |ui| links.iter().enumerate().rev().filter(|(_, l)| link(ui, l, false).clicked()).last().map(|(n, _)| n)).inner).inner
}

/// One step that was opened: what it was, and the end of what it said.
fn step(ui: &mut Ui, here: &mut Here, line: &ChatLine, open: &OpenChat, s: &Step) {
    ui.add_space(4.0);
    match &open.events[s.at].body {
        EventBody::Thinking { text, .. } => { ui.add(Label::new(side(text.trim())).wrap()); }
        EventBody::ToolStarted { tool, what, title, input, .. } => {
            let end = s.end.map(|n| &open.events[n].body);
            let how = match end { Some(EventBody::ToolEnded { ok: false, .. }) => " (failed)", None if s.cut => " (cut off)", _ => "" };
            ui.add(Label::new(text(format!("{title}{how}"))).wrap());
            if *what != ToolKind::Command && !matches!(end, Some(EventBody::ToolEnded { ok: false, .. })) { return; }
            if let Some(c) = input["command"].as_str().filter(|c| c != title && *what == ToolKind::Command) { ui.add(Label::new(mono_small(c)).wrap()); }
            let said = match end {
                Some(EventBody::ToolEnded { output, .. }) => output.as_str(),
                _ => open.writing.iter().find_map(|w| match &w.live { Live::Tool { tool: t, piece } if t == tool => Some(piece.as_str()), _ => None }).unwrap_or(""),
            };
            let mut last: Vec<_> = said.trim_end().lines().rev().take(LINES_SHOWN + 1).collect();
            let more = last.len() > LINES_SHOWN;
            last.truncate(LINES_SHOWN);
            last.reverse();
            if more && *what == ToolKind::Command && ui.push_id(s.seq, |ui| link(ui, "All of it is in Console", false)).inner.clicked() { here.go(Go::Tab(line.id, Tab::Console)); }
            if !last.is_empty() { ui.add(Label::new(mono_small(last.join("\n")).color(SIDE)).wrap()); }
        }
        _ => {}
    }
}

/// A question or an approval, with the choices the agent offers and no others.
fn answer(ui: &mut Ui, here: &Here, line: &ChatLine, ask: &Ask, d: &mut Draft) {
    let given = here.known.answering(line.id, &ask.id);
    let asks = clean(&ask.title);
    let details = clean(&ask.details);
    question(ui, &asks, Some(details.as_str()).filter(|d| !d.trim().is_empty() && *d != asks), |ui| {
        let again = match given.map(|(id, a)| (id, &a.how)) {
            Some((_, How::OnItsWay | How::Saved(_) | How::Done(_))) => { ui.label(side("Your answer is on its way")); return; }
            Some((id, How::Refused(p))) => { ui.add(Label::new(text(format!("The answer wasn't taken: {p}"))).wrap()); Some(id) }
            Some((id, How::NoAnswer)) => { ui.add(Label::new(text("The engine gave no answer. You can answer again.")).wrap()); Some(id) }
            None => None,
        };
        let picked = match &ask.what { AskWhat::Approval { options, deny_with_reason } => approve(ui, ask, options, *deny_with_reason, d), AskWhat::Questions { questions } => fill_in(ui, ask, questions, d) };
        if let Some(answer) = picked {
            if let Some(id) = again { here.forget(id); }
            here.tell(Command::Answer { chat: line.id, ask: ask.id.clone(), answer });
        }
    });
}

fn approve(ui: &mut Ui, ask: &Ask, options: &[Choice], with_reason: bool, d: &mut Draft) -> Option<Answer> {
    if let Some((id, why)) = &mut d.no {
        let r = Input { id: egui::Id::new(("why", &ask.id.0)), hint: "Why not, or what to do instead (you can leave this empty)", lines: 0, enter_ends: true }.show(ui, why);
        if !std::mem::replace(&mut d.begun, true) { r.text.request_focus(); }
        let (send, back) = across(ui, |ui| (button(ui, Kind::Main, "Send no").clicked(), button(ui, Kind::Normal, "Back").clicked()));
        if send || r.enter { return Some(Answer::Choice { id: id.clone(), reason: Some(why.trim().to_owned()).filter(|w| !w.is_empty()) }); }
        if back { d.no = None; }
        return None;
    }
    // Without any choice it could never be ended.
    if options.is_empty() { return button(ui, Kind::Normal, "Skip").clicked().then_some(Answer::Skipped); }
    let names = names(ui, options.iter().map(|c| clean(&c.label)));
    for (_, whole) in &names { if let Some(w) = whole { ui.add(Label::new(text(w)).wrap()); } }
    let main = options.iter().position(|c| c.what == ChoiceKind::AllowOnce);
    let clicked = across(ui, |ui| options.iter().enumerate().filter(|(n, _)| button(ui, if main == Some(*n) { Kind::Main } else { Kind::Normal }, &names[*n].0).clicked()).last().map(|(_, c)| c))?;
    if with_reason && matches!(clicked.what, ChoiceKind::DenyOnce | ChoiceKind::DenyAlways) { (d.no, d.begun) = (Some((clicked.id.clone(), String::new())), false); return None; }
    Some(Answer::Choice { id: clicked.id.clone(), reason: None })
}
/// What stands on the button for each of these. One that is too long is cut off and gets a number, and comes back whole: what "always" allows must be read.
fn names(ui: &Ui, all: impl Iterator<Item = String>) -> Vec<(String, Option<String>)> {
    let most = ui.available_width().min(320.0) - 32.0;
    let fits = |s: &str| egui::WidgetText::from(text(s)).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x <= most;
    all.enumerate().map(|(n, label)| {
        if !label.contains('\n') && fits(&label) { return (label, None); }
        let mut cut: String = label.lines().next().unwrap_or_default().chars().take(60).collect();
        while !fits(&format!("{}. {cut}…", n + 1)) && cut.pop().is_some() {}
        (format!("{}. {}…", n + 1, cut.trim_end()), Some(format!("{}. {label}", n + 1)))
    }).collect()
}

fn fill_in(ui: &mut Ui, ask: &Ask, questions: &[Question], d: &mut Draft) -> Option<Answer> {
    d.own.resize(questions.len(), String::new());
    // One question with one answer: a click is enough.
    let at_once = questions.len() == 1 && !questions[0].several;
    let mut send = false;
    for (n, q) in questions.iter().enumerate() {
        if q.text != ask.title { ui.add(Label::new(text(clean(&q.text))).wrap()); }
        let names = names(ui, q.options.iter().map(|o| clean(&o.label)));
        for (o, (name, whole)) in q.options.iter().zip(&names).filter(|(o, n)| !o.about.is_empty() || n.1.is_some()) {
            let label = whole.as_ref().unwrap_or(name);
            ui.add(Label::new(side(if o.about.is_empty() { label.clone() } else { format!("{label}: {}", clean(&o.about)) })).wrap());
        }
        if !names.is_empty() { across(ui, |ui| for (m, (name, _)) in names.iter().enumerate() {
            let on = d.picked.contains(&(n, m));
            // Also without its colour it is seen which are chosen.
            if button(ui, if on { Kind::Main } else { Kind::Normal }, &if on { format!("✔ {name}") } else { name.clone() }).clicked() {
                if !q.several { d.picked.retain(|p| p.0 != n); }
                // Where a click is the answer, it is also after one that didn't arrive.
                if on && !at_once { d.picked.remove(&(n, m)); } else { d.picked.insert((n, m)); }
                send |= at_once;
            }
        }); }
        if q.own_text {
            let r = Input { id: egui::Id::new(("own", &ask.id.0, n)), hint: if q.options.is_empty() { "Your answer" } else { "Or something else" }, lines: 0, enter_ends: true }.show(ui, &mut d.own[n]);
            // Something else is not the one that was picked before.
            if r.text.changed() && !q.several { d.picked.retain(|p| p.0 != n); }
            send |= r.enter && questions.len() == 1;
        }
    }
    let given = |n: usize| d.picked.iter().any(|p| p.0 == n) || questions[n].own_text && !d.own[n].trim().is_empty();
    let left = (0..questions.len()).filter(|n| !given(*n)).count();
    // One that asks for nothing only wants a yes.
    let ready = left < questions.len() || questions.is_empty();
    let skip = across(ui, |ui| {
        if !at_once || questions[0].own_text { ui.add_enabled_ui(ready, |ui| send |= button(ui, Kind::Main, "Send").clicked()); }
        // A form can have parts that may stay empty; which ones isn't told.
        if (1..questions.len()).contains(&left) { ui.label(side(format!("{left} of {} without an answer", questions.len()))); }
        link(ui, "Skip", false).clicked()
    });
    if skip { return Some(Answer::Skipped); }
    (send && ready).then(|| Answer::Questions { answers: questions.iter().enumerate().filter(|(n, _)| given(*n)).map(|(n, q)| QuestionAnswer {
        question: q.id.clone(),
        options: d.picked.iter().filter(|p| p.0 == n).map(|p| q.options[p.1].id.clone()).collect(),
        text: Some(d.own[n].trim().to_owned()).filter(|t| q.own_text && !t.is_empty()),
    }).collect() })
}

// Markdown

type Words = Vec<(String, Look)>;
type Links = Vec<(Range<usize>, String)>;
#[derive(Debug, PartialEq)]
struct Block { /** How deep in lists and quotes. */ deep: usize, /** Before its first line. */ sign: String, what: Shown, /** Which of its letters go where. */ links: Links }
#[derive(Debug, PartialEq)]
enum Shown { Words(Words), Code(String) }
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Look { strong: bool, slanted: bool, code: bool, heading: bool, link: bool }

/// Simple Markdown. What isn't known stays as it was written.
fn parse(source: &str) -> Vec<Block> {
    use md::{Event as E, Tag, TagEnd};
    let (mut out, mut words, mut look, mut lists, mut quotes, mut sign) = (Vec::<Block>::new(), vec![], Look::default(), Vec::<Option<u64>>::new(), 0, String::new());
    let (mut code, mut to, mut table, mut links) = (None::<String>, vec![], 0, vec![]);
    macro_rules! flush { () => { if !words.is_empty() { let (words, links) = linked(std::mem::take(&mut words), std::mem::take(&mut links)); out.push(Block { deep: lists.len() + quotes, sign: std::mem::take(&mut sign), what: Shown::Words(words), links }); } } }
    for (e, range) in md::Parser::new_ext(source, md::Options::ENABLE_TABLES).into_offset_iter() {
        if table > 0 { if matches!(e, E::End(TagEnd::Table)) { table = 0; } continue; }
        match e {
            // In letters of one width its columns stand below each other.
            E::Start(Tag::Table(_)) => { flush!(); table = 1; out.push(Block { deep: lists.len() + quotes, sign: String::new(), what: Shown::Code(source[range].trim_end().into()), links: vec![] }); }
            E::Start(Tag::CodeBlock(_)) => { flush!(); code = Some(String::new()); }
            E::End(TagEnd::CodeBlock) => if let Some(c) = code.take() { out.push(Block { deep: lists.len() + quotes, sign: std::mem::take(&mut sign), what: Shown::Code(c.trim_end_matches('\n').into()), links: vec![] }); },
            E::Start(Tag::Heading { .. }) => { flush!(); look.heading = true; }
            E::End(TagEnd::Heading(_)) => { flush!(); look.heading = false; }
            E::Start(Tag::List(first)) => { flush!(); lists.push(first); }
            E::End(TagEnd::List(_)) => { flush!(); lists.pop(); }
            E::Start(Tag::Item) => { flush!(); sign = match lists.last_mut() { Some(Some(n)) => { *n += 1; format!("{}.", *n - 1) } _ => "•".into() }; }
            E::Start(Tag::BlockQuote(_)) => { flush!(); quotes += 1; }
            E::End(TagEnd::BlockQuote(_)) => { flush!(); quotes -= 1; }
            E::Start(Tag::Paragraph | Tag::HtmlBlock) | E::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::HtmlBlock) => flush!(),
            E::Start(Tag::Strong) => look.strong = true,
            E::End(TagEnd::Strong) => look.strong = false,
            E::Start(Tag::Emphasis) => look.slanted = true,
            E::End(TagEnd::Emphasis) => look.slanted = false,
            E::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => to.push((dest_url, words.len())),
            // Where it goes is always said.
            E::End(TagEnd::Link | TagEnd::Image) => if let Some((url, from)) = to.pop() {
                let letters = |w: &[(String, Look)]| w.iter().map(|w| w.0.chars().count()).sum::<usize>();
                let said: String = words[from.min(words.len())..].iter().map(|w: &(String, Look)| w.0.as_str()).collect();
                if said != *url { words.push((format!(" ({})", clean(&url)), look)); }
                if url.starts_with("http://") || url.starts_with("https://") { links.push((letters(&words[..from.min(words.len())])..letters(&words), url.into_string())); }
            },
            E::Text(t) => match &mut code { Some(c) => c.push_str(&t), None => words.push((t.into_string(), look)) },
            E::Code(t) => words.push((t.into_string(), Look { code: true, ..look })),
            E::Html(t) | E::InlineHtml(t) => words.push((t.into_string(), look)),
            E::SoftBreak | E::HardBreak => words.push(("\n".into(), look)),
            E::Rule => { flush!(); out.push(Block { deep: 0, sign: String::new(), what: Shown::Words(vec![("—".into(), Look::default())]), links: vec![] }); }
            _ => {}
        }
    }
    flush!();
    out
}

/// Finds the addresses that stand between the words, and marks everything that can be clicked.
fn linked(words: Words, mut links: Links) -> (Words, Links) {
    let all: String = words.iter().map(|w| w.0.as_str()).collect();
    let mut from = 0;
    while let Some(at) = all[from..].find("http").map(|n| n + from) {
        let rest = &all[at..];
        let end = rest.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')).unwrap_or(rest.len());
        let mut url = &rest[..end];
        while let Some(last) = url.chars().last() {
            let more = |open: char| url.matches(last).count() > url.matches(open).count();
            // A bracket that was opened in the address belongs to it.
            if !(matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '’' | '”' | '»' | '…' | '。' | '，' | '、' | '）' | '」') || last == ')' && more('(') || last == ']' && more('[')) { break; }
            url = &url[..url.len() - last.len_utf8()];
        }
        from = at + url.len().max(4);
        let n = all[..at].chars().count();
        if url.split_once("://").is_some_and(|(kind, to)| matches!(kind, "http" | "https") && !to.is_empty()) && !links.iter().any(|l| l.0.contains(&n)) { links.push((n..n + url.chars().count(), url.into())); }
    }
    if links.is_empty() { return (words, links); }
    let (mut out, mut n) = (Words::new(), 0);
    for (w, l) in words { for c in w.chars() {
        let l = Look { link: links.iter().any(|x| x.0.contains(&n)), ..l };
        n += 1;
        match out.last_mut() { Some((s, last)) if *last == l => s.push(c), _ => out.push((c.into(), l)) }
    } }
    (out, links)
}

/// `writing`: a caret stands behind it, as more is coming.
fn blocks(ui: &mut Ui, all: &[Block], writing: bool) {
    const DEEP: f32 = 20.0;
    // By itself: what stands below keeps its distance.
    ui.scope(|ui| {
    ui.spacing_mut().item_spacing.y = 0.0;
    for (n, b) in all.iter().enumerate() {
        if n > 0 { ui.add_space(if b.sign.is_empty() || all[n - 1].deep < b.deep { 10.0 } else { 4.0 }); }
        let left = b.deep as f32 * DEEP;
        let (at, wide) = (ui.cursor().min, (ui.available_width() - left).max(20.0));
        let mut inner = ui.new_child(UiBuilder::new().id_salt(n).max_rect(Rect::from_min_size(at + vec2(left, 0.0), vec2(wide, 10_000.0))));
        match &b.what {
            Shown::Words(words) => {
                let mut job = LayoutJob::default();
                job.wrap.max_width = wide;
                for (w, l) in words {
                    let t: RichText = if l.code { mono(w) } else if l.strong || l.heading { strong(w) } else { text(w) };
                    let t = if l.link { t.underline() } else { t };
                    if l.slanted { t.italics() } else { t }.append_to(&mut job, inner.style(), egui::FontSelection::Default, Align::Min);
                }
                let galley = inner.fonts_mut(|f| f.layout_job(job));
                let r = inner.add(Label::new(galley.clone()));
                if let Some(at) = r.hover_pos().filter(|_| !b.links.is_empty()) {
                    let letter = galley.cursor_from_pos(at - r.rect.min).index;
                    if let Some((_, url)) = b.links.iter().find(|l| l.0.contains(&letter)) {
                        inner.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        if r.clicked() { inner.ctx().open_url(egui::OpenUrl::new_tab(url)); }
                    }
                }
                if writing && n + 1 == all.len() && let Some(last) = galley.rows.last() { caret(&inner, r.rect.min + vec2(last.rect().right() + 4.0, last.rect().top() + 3.0)); }
            }
            Shown::Code(code) => {
                egui::Frame::new().fill(YOU).corner_radius(6).inner_margin(egui::Margin::symmetric(12, 8)).show(&mut inner, |ui| {
                    ui.set_width((wide - 24.0).max(0.0));
                    ScrollArea::horizontal().auto_shrink([false, true]).show(ui, |ui| ui.add(Label::new(mono_small(code)).extend()));
                    if !writing && link(ui, "Copy", false).clicked() { ui.ctx().copy_text(code.clone()); }
                });
            }
        }
        if !b.sign.is_empty() { inner.painter().text(at + vec2(left - 6.0, 0.0), egui::Align2::RIGHT_TOP, &b.sign, egui::FontId::proportional(NORMAL), TEXT); }
        ui.advance_cursor_after_rect(Rect::from_min_max(at, inner.min_rect().max));
    }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Key, Modifiers, accesskit::Role};
    use egui_kittest::{Harness, kittest::{NodeT, Queryable}};
    use loaf_view::Known;
    use std::cell::RefCell;

    struct World { state: State, known: Known, line: ChatLine, engine: Engine, set_up: bool, go: Vec<Go>, place: Option<(ChatId, u64)>, moves: bool }
    type H = Harness<'static, World>;

    fn id() -> ChatId { crate::scene::chat(0) }
    fn message(n: u128) -> MessageId { MessageId(uuid::Uuid::from_u128(n)) }
    fn events(from: u64, all: Vec<EventBody>) -> Vec<Event> { all.into_iter().zip(from..).map(|(body, seq)| Event { pos: seq, chat: id(), seq, at: seq * 1000, origin: None, body }).collect() }
    fn said(n: usize) -> EventBody { EventBody::Text { block: format!("b{n}").into(), text: format!("Answer {n} is here.{}", "\nAnd one more line.".repeat(n % 5)) } }
    fn sent(n: u128, text: &str, state: MessageState) -> Vec<EventBody> { vec![EventBody::MessageAdded { message: message(n), text: text.into(), attachments: vec![] }, EventBody::MessageMoved { message: message(n), state }] }
    fn know(events: Vec<Event>, state: ChatState, asks: Vec<Ask>) -> (Known, ChatLine) {
        let mut line = (*crate::scene::known(false).chats[&id()]).clone();
        (line.state, line.asks) = (state, asks);
        let mut known = Known::made_up(Picture { chats: vec![line.clone()], ..Picture::default() }, [(id(), events, vec![])]);
        known.projects = Arc::default();
        (known, line)
    }
    fn shown((known, line): (Known, ChatLine)) -> H {
        let world = World { state: State::default(), known, line, engine: Engine::Played(RefCell::default()), set_up: false, go: vec![], place: None, moves: false };
        let mut h = Harness::builder().with_size(vec2(900.0, 600.0)).with_step_dt(0.1).build_state(|ctx, w: &mut World| {
            if !std::mem::replace(&mut w.set_up, true) { loaf_look::apply(ctx); return loaf_look::set_less_movement(ctx, !w.moves); }
            let mut here = Here { known: &w.known, engine: &w.engine, now: 100_000, first: false, page: Page::Chats, just_opened: false, open: Some(id()), place: w.place, arrived: false, go: vec![] };
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| w.state.show(ui, &mut here, &w.line));
            if here.arrived { w.place = None; }
            w.go.append(&mut here.go);
        }, world);
        h.run_steps(4);
        h
    }
    fn told(h: &H) -> Vec<Command> { match &h.state().engine { Engine::Played(t) => t.borrow().clone(), Engine::Real(_) => vec![] } }
    fn click(h: &mut H, words: &str) { h.get_by_role_and_label(Role::Button, words).click(); h.run_steps(3); }
    /// The other events of the same chat, as the view gives them.
    fn now(h: &mut H, all: Vec<Event>, more: bool) {
        let mut open = Known::made_up(Picture::default(), [(id(), all, vec![])]).open.remove(&id()).unwrap();
        Arc::make_mut(&mut open).more = more;
        h.state_mut().known.open.insert(id(), open);
        h.run_steps(3);
    }
    fn y(h: &H, words: &str) -> f32 { h.get_by_label_contains(words).rect().top() }
    fn wheel(h: &mut H, by: f32) { h.hover_at(pos2(400.0, 300.0)); h.event(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: vec2(0.0, by), modifiers: Modifiers::NONE }); h.run_steps(12); }

    fn approval(options: &[(ChoiceKind, &str)], deny_with_reason: bool) -> Ask {
        Ask { id: "a".into(), tool: None, title: "Run a command".into(), details: "echo \u{202e}hello".into(), what: AskWhat::Approval { options: options.iter().map(|(what, label)| Choice { id: format!("id {label}"), what: *what, label: (*label).into() }).collect(), deny_with_reason } }
    }
    fn asks(ask: Ask) -> H { shown(know(events(1, vec![EventBody::TurnStarted, EventBody::Asked { ask: ask.clone() }]), ChatState::YourTurn, vec![ask])) }
    /// The button of a choice that didn't fit.
    fn long(h: &H) -> String { h.get_all_by_role(Role::Button).filter_map(|b| b.accesskit_node().label()).find(|l| l.contains("Always allow")).unwrap() }
    fn no() -> How { How::Refused(Problem::Failed { text: "it can't".into() }) }
    fn send(text: &str) -> Command { Command::Send { chat: id(), text: text.into(), attachments: vec![Attachment::Image { name: "a.png".into(), mime: "image/png".into() }], when: When::Soon } }
    fn has(h: &H, words: &str) -> bool { h.query_by_label_contains(words).is_some() }
    fn the_answer(h: &H) -> Answer { match told(h).pop() { Some(Command::Answer { answer, .. }) => answer, other => panic!("{other:?}") } }

    #[test]
    fn who_reads_above_is_not_moved_and_the_end_is_followed() {
        let all = |from: usize, to: usize| events(from as u64, (from..to).map(said).collect());
        let mut h = shown(know(all(200, 300), ChatState::Done, vec![]));
        assert!(y(&h, "Answer 299 ") < 600.0, "it begins at the end");
        now(&mut h, all(200, 310), true);
        assert!(y(&h, "Answer 309 ") < 600.0, "and stays there");
        wheel(&mut h, 900.0);
        assert!(h.query_by_label_contains("Answer 309 ").is_none());
        let read = h.get_all_by_label_contains("Answer").map(|n| (n.rect().top(), n.accesskit_node().label().or_else(|| n.accesskit_node().value()).unwrap())).find(|r| r.0 > 100.0).unwrap();
        let words = read.1.lines().next().unwrap().to_owned();
        now(&mut h, all(200, 330), true);
        assert!((y(&h, &words) - read.0).abs() < 1.0, "newer ones");
        now(&mut h, all(1, 330), false);
        assert!((y(&h, &words) - read.0).abs() < 1.0, "older ones");
        for _ in 0..3 { wheel(&mut h, 700.0); }
        wheel(&mut h, -100_000.0);
        assert!(y(&h, "Answer 329 ") < 600.0, "back at the end");
        h.state_mut().place = Some((id(), 40));
        h.run_steps(4);
        assert!((0.0..60.0).contains(&y(&h, "Answer 40 ")) && h.state().place.is_none(), "what a search found");
    }

    #[test]
    fn what_is_opened_is_seen_and_moves_no_more_than_it_has_to() {
        let mut steps = sent(1, "Do it", MessageState::Sent);
        for n in 0..3 {
            let tool: ToolId = format!("t{n}").into();
            steps.push(EventBody::ToolStarted { tool: tool.clone(), name: "Bash".into(), what: ToolKind::Command, title: format!("Command {n}"), input: Default::default() });
            steps.push(EventBody::ToolEnded { tool, ok: true, output: "fine".into(), files: vec![] });
        }
        // Without and with something above it that fills the screen.
        for long in [false, true] {
            let before: Vec<_> = if long { (100..150).map(said).collect() } else { vec![] };
            let all = |after: usize| [before.clone(), steps.clone(), vec![EventBody::Text { block: "end".into(), text: format!("The end{}", "\nof it".repeat(after)) }]].concat();
            let mut h = shown(know(events(1, all(12)), ChatState::Done, vec![]));
            let (line, end) = (y(&h, "Ran 3 commands"), y(&h, "The end"));
            assert!(line > 200.0, "it all stands just above the box: {line}");
            click(&mut h, "Ran 3 commands");
            let then = (y(&h, "Ran 3 commands"), y(&h, "The end"));
            assert!(has(&h, "Command 2") && if long { (then.0 - line).abs() < 1.0 } else { then.0 > 0.0 && (then.1 - end).abs() < 1.0 }, "{line} and {end}, then {then:?}");
            click(&mut h, "Ran 3 commands");
            assert!((y(&h, "Ran 3 commands") - line).abs() < 1.0 && (y(&h, "The end") - end).abs() < 1.0, "folded again");
            click(&mut h, "Ran 3 commands");
            wheel(&mut h, -500.0);
            assert!((y(&h, "The end") - end).abs() < 1.0, "{end}, then {}", y(&h, "The end"));
            now(&mut h, events(1, [all(12), vec![EventBody::Text { block: "more".into(), text: "More of it".into() }]].concat()), false);
            assert!((530.0..580.0).contains(&y(&h, "More of it")), "{}", y(&h, "More of it"));

            let mut h = shown(know(events(1, all(0)), ChatState::Done, vec![]));
            // Found by a search: a short chat stands where it stood, in that very frame.
            if !long { let stood = y(&h, "The end"); h.state_mut().place = Some((id(), 1)); h.step(); assert!((y(&h, "The end") - stood).abs() < 1.0); h.run_steps(2); }
            click(&mut h, "Ran 3 commands");
            let last = h.get_all_by_label_contains("Command").map(|n| n.rect().bottom()).fold(0.0, f32::max);
            assert!(last < 600.0 && y(&h, "Ran 3 commands") > 0.0, "all of it is seen: {last}");
        }
    }

    #[test]
    fn older_ones_do_not_move_what_was_opened_in_a_short_chat() {
        let mut all = vec![];
        for n in 0..3 {
            let tool: ToolId = format!("t{n}").into();
            all.push(EventBody::ToolStarted { tool: tool.clone(), name: "Bash".into(), what: ToolKind::Command, title: format!("Command {n}"), input: Default::default() });
            all.push(EventBody::ToolEnded { tool, ok: true, output: "fine".into(), files: vec![] });
        }
        // The steps fit when they are open, but not all that is below them.
        all.push(EventBody::Text { block: "end".into(), text: format!("The end{}", "\nof it".repeat(17)) });
        let all = events(100, [sent(1, "Do it", MessageState::Sent), all].concat());
        let mut h = shown(know(all.clone(), ChatState::Done, vec![]));
        now(&mut h, all.clone(), true);
        click(&mut h, "Ran 3 commands");
        let read = y(&h, "Ran 3 commands");
        assert!((0.0..200.0).contains(&read), "{read}");
        now(&mut h, [events(1, (1..60).map(said).collect()), all].concat(), false);
        assert!((y(&h, "Ran 3 commands") - read).abs() < 1.0, "{read}, then {}", y(&h, "Ran 3 commands"));
    }

    /// Run by hand with `--nocapture` for the times.
    #[test]
    fn ten_thousand_events_lay_out_only_what_is_seen() {
        let mut all = vec![];
        for n in 0..2000_usize {
            all.extend(sent(n as u128 + 1, "Do it", MessageState::Sent));
            all.push(said(n));
            let tool: ToolId = format!("t{n}").into();
            all.push(EventBody::ToolStarted { tool: tool.clone(), name: "Bash".into(), what: ToolKind::Command, title: "Run".into(), input: Default::default() });
            all.push(EventBody::ToolEnded { tool, ok: true, output: String::new(), files: vec![] });
        }
        let (known, line) = know(events(1, all), ChatState::Done, vec![]);
        let open = known.open[&id()].clone();
        let t = std::time::Instant::now();
        assert_eq!(build(&open).rows.len(), 6000);
        let built = t.elapsed();
        let mut h = shown((known, line));
        let t = std::time::Instant::now();
        h.run_steps(20);
        println!("10,000 events: rows made in {built:?}, a frame in {:?}", t.elapsed() / 20);
        let laid = h.state().state.chats[&id()].built.rows.iter().filter(|r| r.high.is_some()).count();
        assert!((5..60).contains(&laid), "{laid}");
        for _ in 0..20 { wheel(&mut h, 400.0); }
        assert!(h.get_all_by_label_contains("Answer").count() < 20);
    }

    #[test]
    fn an_approval_has_exactly_the_choices_of_the_agent() {
        let all = [(ChoiceKind::AllowOnce, "Yes"), (ChoiceKind::AllowAlways, "Always allow Bash(echo *) and all edits in this folder"), (ChoiceKind::DenyOnce, "No")];
        let mut h = asks(approval(&all, true));
        h.get_by_label_contains("echo \\u{202e}hello");
        h.get_by_label("2. Always allow Bash(echo *) and all edits in this folder");
        let always = long(&h);
        click(&mut h, &always);
        assert_eq!(the_answer(&h), Answer::Choice { id: format!("id {}", all[1].1), reason: None });
        click(&mut h, "No");
        assert_eq!(told(&h).len(), 1, "first why");
        click(&mut h, "Back");
        click(&mut h, "No");
        h.event(egui::Event::Text("not now".into())); h.run_steps(2);
        h.key_press(Key::Enter); h.run_steps(2);
        assert_eq!(the_answer(&h), Answer::Choice { id: "id No".into(), reason: Some("not now".into()) });
        let mut h = asks(approval(&[(ChoiceKind::DenyAlways, "Never")], false));
        assert!(h.query_by_label("Allow").is_none() && h.query_by_label("No").is_none());
        click(&mut h, "Never");
        assert_eq!(the_answer(&h), Answer::Choice { id: "id Never".into(), reason: None });
    }

    #[test]
    fn questions_are_answered_with_a_click_or_filled_in() {
        let q = |id: &str, several, own_text| Question { id: id.into(), text: format!("{id}?"), options: ["x", "y"].map(|o| QuestionOption { id: format!("{id}{o}"), label: format!("{id} {o}"), about: String::new() }).into(), several, own_text };
        let ask = |questions| Ask { id: "a".into(), tool: None, title: "Asks a question".into(), details: String::new(), what: AskWhat::Questions { questions } };
        let mut h = asks(ask(vec![q("one", false, true)]));
        click(&mut h, "one y");
        assert_eq!(the_answer(&h), Answer::Questions { answers: vec![QuestionAnswer { question: "one".into(), options: vec!["oney".into()], text: None }] });
        let mut h = asks(ask(vec![q("one", false, false), q("two", true, true)]));
        for w in ["one x", "one y", "two x"] { click(&mut h, w); }
        click(&mut h, "two y");
        click(&mut h, "Send");
        let answers = [("one", vec!["oney"]), ("two", vec!["twox", "twoy"])].map(|(q, o)| QuestionAnswer { question: q.into(), options: o.into_iter().map(Into::into).collect(), text: None });
        assert_eq!(the_answer(&h), Answer::Questions { answers: answers.into() });
        click(&mut h, "Skip");
        assert_eq!(the_answer(&h), Answer::Skipped);
    }

    #[test]
    fn messages_that_wait_or_are_unclear_and_a_chat_that_stopped() {
        let turn = || [sent(1, "Do it", MessageState::Sent), vec![EventBody::TurnStarted]].concat();
        let mut h = shown(know(events(1, [turn(), sent(2, "And this", MessageState::Waiting)].concat()), ChatState::Working, vec![]));
        assert!(y(&h, "Do it") < y(&h, "And this"));
        click(&mut h, "Take back");
        assert_eq!(told(&h), [Command::TakeBack { chat: id(), message: message(2) }]);

        let mut h = shown(know(events(1, sent(1, "Do it", MessageState::Unclear)), ChatState::YourTurn, vec![]));
        click(&mut h, "Send again");
        click(&mut h, "Leave it");
        assert_eq!(told(&h), [true, false].map(|send_again| Command::Settle { chat: id(), message: message(1), send_again }));

        let lost = EventBody::RunEnded { run: RunId(uuid::Uuid::nil()), end: RunEnd::Lost };
        let mut h = shown(know(events(1, [turn(), vec![EventBody::MessageMoved { message: message(1), state: MessageState::TakenUp }, lost.clone()]].concat()), ChatState::Stopped, vec![]));
        h.get_by_label_contains("PC restarted");
        click(&mut h, "Continue");
        assert!(matches!(&told(&h)[..], [Command::Send { text, .. }] if text == GO_ON));
        // What waits goes out by itself then.
        let mut h = shown(know(events(1, [sent(1, "Do it", MessageState::Waiting), vec![lost]].concat()), ChatState::Stopped, vec![]));
        click(&mut h, "Continue");
        assert_eq!(told(&h), [Command::Resume { chat: id() }]);
    }

    #[test]
    fn steps_are_one_line_that_opens() {
        let start = |t: &str, what, title: &str| EventBody::ToolStarted { tool: t.into(), name: "x".into(), what, title: title.into(), input: serde_json::json!({ "command": "make" }) };
        let end = |t: &str, ok, output: &str, files: &[&str]| EventBody::ToolEnded { tool: t.into(), ok, output: output.into(), files: files.iter().map(|p| FileChange { path: (*p).into(), diff: Some("--- a\n+++ b\n@@ -1 +1,2 @@\n-a\n+b\n+c".into()) }).collect() };
        let all = vec![EventBody::TurnStarted, start("1", ToolKind::Read, "Read a"), end("1", true, "", &[]), start("2", ToolKind::Read, "Read a"), end("2", true, "", &[]), start("3", ToolKind::Edit, "Change a"), end("3", true, "", &["a"]), start("4", ToolKind::Command, "Build it"), end("4", false, "broken", &[]), EventBody::TurnEnded { end: TurnEnd::Finished, need: None }];
        let mut h = shown(know(events(1, all), ChatState::Done, vec![]));
        assert!(h.query_by_label_contains("broken").is_none());
        click(&mut h, "Read 1 file, edited 1 file, ran 1 command, 1 failed");
        for w in ["Build it (failed)", "broken", "make", "+2 −1"] { h.get_by_label_contains(w); }
        click(&mut h, "Show");
        assert_eq!(h.state().go, [Go::Tab(id(), Tab::Code)]);
        click(&mut h, "Read 1 file, edited 1 file, ran 1 command, 1 failed");
        assert!(h.query_by_label_contains("broken").is_none());
    }

    #[test]
    fn simple_markdown() {
        let shown = parse("# Top\nA **big** `x` [here](http://a.b)\n\n1. one\n   - in\n2. two\n\n```rs\nlet a;\n\nb\n```\n|a|b|\n|-|-|\n|1|2|\n\n<b>");
        let flat: Vec<_> = shown.iter().map(|b| (b.deep, b.sign.as_str(), match &b.what { Shown::Words(w) => w.iter().map(|w| w.0.as_str()).collect::<String>(), Shown::Code(c) => format!("[{c}]") })).collect();
        let want = [(0, "", "Top"), (0, "", "A big x here (http://a.b)"), (1, "1.", "one"), (2, "•", "in"), (1, "2.", "two"), (0, "", "[let a;\n\nb]"), (0, "", "[|a|b|\n|-|-|\n|1|2|]"), (0, "", "<b>")];
        assert_eq!(flat, want.map(|(d, s, t)| (d, s, t.to_owned())));
        assert!(matches!(&shown[1].what, Shown::Words(w) if w[1].1.strong && w[3].1.code && !w[2].1.strong));
        let links = |s: &str| parse(s).remove(0).links;
        assert_eq!(links("A [here](http://a.b)"), [(2..19, "http://a.b".to_owned())]);
        assert_eq!(links("(“https://a.b/c_(d)”).")[0].1, "https://a.b/c_(d)");
        assert_eq!(links("é (see https://a.b/c_d?e=1). Not http:// or [this](file:///x)"), [(7..26, "https://a.b/c_d?e=1".to_owned())]);
    }

    #[test]
    fn what_the_engine_has_not_saved_is_seen_and_can_go_again() {
        let stopped = || know(events(1, vec![EventBody::RunEnded { run: RunId(uuid::Uuid::nil()), end: RunEnd::Lost }]), ChatState::Stopped, vec![]);
        let with = |how, link| { let (mut known, line) = stopped(); known.ask_made_up(send("Look at this"), how); if let Some(l) = link { known.link = l; } shown((known, line)) };
        let h = with(How::OnItsWay, None);
        assert!(has(&h, "Look at this") && has(&h, "With a picture") && !has(&h, "Continue") && !has(&h, "Not sent"));
        assert!(has(&with(How::OnItsWay, Some(Link::Coming)), "Goes out when the engine is there"));
        assert!(has(&with(How::NoAnswer, None), "It may have it all the same"));
        let mut h = with(no(), None);
        assert!(has(&h, "Not sent: ") && has(&h, "Continue"), "a refused one starts nothing");
        click(&mut h, "Send again");
        assert_eq!(told(&h), [send("Look at this")]);

        let refused = |command| { let (mut known, line) = stopped(); known.ask_made_up(command, no()); shown((known, line)) };
        for c in [Command::Resume { chat: id() }, Command::TakeBack { chat: id(), message: message(1) }] { let h = refused(c); assert!(has(&h, "That didn't work: ") && has(&h, "Continue")); }
        let (mut known, line) = stopped();
        known.ask_made_up(Command::Resume { chat: id() }, How::OnItsWay);
        assert!(!has(&shown((known, line)), "Continue"));
    }

    #[test]
    fn an_answer_that_was_refused_is_given_again_with_one_click() {
        let q = Question { id: "q".into(), text: "Which?".into(), options: vec![QuestionOption { id: "x".into(), label: "This".into(), about: String::new() }], several: false, own_text: false };
        let mut h = asks(Ask { id: "a".into(), tool: None, title: "Which?".into(), details: String::new(), what: AskWhat::Questions { questions: vec![q] } });
        click(&mut h, "This");
        let first = told(&h).pop().unwrap();
        h.state_mut().known.ask_made_up(first.clone(), no());
        h.run_steps(2);
        assert!(has(&h, "The answer wasn't taken: "));
        click(&mut h, "✔ This");
        assert_eq!(told(&h), [first.clone(), first.clone()]);
        h.state_mut().known.ask_made_up(first, How::OnItsWay);
        h.run_steps(2);
        assert!(has(&h, "Your answer is on its way") && !has(&h, "This"));
    }

    #[test]
    fn choices_that_do_not_fit_are_told_apart_and_a_form_may_have_gaps() {
        let long = |end: &str| format!("Always allow all that begins with the same long command {end}");
        let (one, all) = (long("in this folder"), long("everywhere"));
        let mut h = asks(approval(&[(ChoiceKind::AllowAlways, &one), (ChoiceKind::AllowAlways, &all)], false));
        h.get_by_label(&format!("2. {all}"));
        let buttons: Vec<_> = h.get_all_by_role(Role::Button).filter_map(|b| b.accesskit_node().label()).collect();
        assert!(buttons.len() == 2 && buttons[0].starts_with("1. ") && buttons[1].starts_with("2. "), "{buttons:?}");
        click(&mut h, &buttons[1]);
        assert_eq!(the_answer(&h), Answer::Choice { id: format!("id {all}"), reason: None });

        let field = |id: &str| Question { id: id.into(), text: format!("{id}?"), options: vec![], several: false, own_text: true };
        let mut h = asks(Ask { id: "a".into(), tool: None, title: "Fill this in".into(), details: String::new(), what: AskWhat::Questions { questions: vec![field("Name"), field("Remark")] } });
        h.get_all_by_role(Role::TextInput).next().unwrap().focus(); h.run_steps(2);
        h.event(egui::Event::Text("Bean".into())); h.run_steps(2);
        h.get_by_label("1 of 2 without an answer");
        click(&mut h, "Send");
        assert_eq!(the_answer(&h), Answer::Questions { answers: vec![QuestionAnswer { question: "Name".into(), options: vec![], text: Some("Bean".into()) }] });
    }

    #[test]
    fn own_words_take_the_place_of_what_was_picked_and_an_empty_form_gets_a_yes() {
        let ask = |questions| Ask { id: "a".into(), tool: None, title: "Go on?".into(), details: String::new(), what: AskWhat::Questions { questions } };
        let mut h = asks(ask(vec![Question { id: "q".into(), text: "Which?".into(), options: vec![QuestionOption { id: "x".into(), label: "This".into(), about: String::new() }], several: false, own_text: true }]));
        click(&mut h, "This");
        let first = told(&h).pop().unwrap();
        h.state_mut().known.ask_made_up(first, no());
        h.run_steps(2);
        h.get_by_role(Role::TextInput).focus(); h.run_steps(2);
        h.event(egui::Event::Text("Neither".into())); h.run_steps(2);
        click(&mut h, "Send");
        assert_eq!(the_answer(&h), Answer::Questions { answers: vec![QuestionAnswer { question: "q".into(), options: vec![], text: Some("Neither".into()) }] });
        let mut h = asks(ask(vec![]));
        click(&mut h, "Send");
        assert_eq!(the_answer(&h), Answer::Questions { answers: vec![] });
    }

    #[test]
    fn a_paused_chat_and_what_the_agent_needs() {
        let (known, mut line) = know(events(1, [vec![EventBody::TurnStarted], sent(1, "And this", MessageState::Waiting)].concat()), ChatState::Working, vec![]);
        line.paused = true;
        let h = shown((known, line));
        assert!(has(&h, "Goes out when the chats go on") && has(&h, "Paused"));
        let need = |state, need| { let (known, mut line) = know(events(1, vec![said(0)]), state, vec![]); line.need = Some(need); shown((known, line)) };
        assert!(has(&need(ChatState::YourTurn, Need::Reply("Which folder".into())), "Which folder"));
        assert!(has(&need(ChatState::Waiting, Need::Waiting("the tests".into())), "Waiting for the tests"));
    }

    #[test]
    fn text_is_copied_and_an_address_opens() {
        let mut h = shown(know(events(1, vec![EventBody::Text { block: "b".into(), text: "**Read** all of it.".into() }, EventBody::Text { block: "c".into(), text: "http://made.up/page.".into() }]), ChatState::Done, vec![]));
        let commands = |h: &H| h.output().platform_output.commands.clone();
        let words = h.get_by_label("Read all of it.").rect();
        h.drag_at(words.left_center() + vec2(1.0, 0.0)); h.step();
        h.hover_at(words.right_center() - vec2(1.0, 0.0)); h.step();
        h.drop_at(words.right_center() - vec2(1.0, 0.0)); h.step();
        h.event(egui::Event::Copy); h.step();
        assert!(matches!(&commands(&h)[..], [egui::OutputCommand::CopyText(t)] if t == "Read all of it."), "{:?}", commands(&h));

        h.get_by_label("Read all of it.").click_secondary(); h.run_steps(3);
        h.get_by_label("Copy message").click(); h.step();
        assert!(matches!(&commands(&h)[..], [egui::OutputCommand::CopyText(t)] if t == "**Read** all of it."), "{:?}", commands(&h));
        h.run_steps(3);
        assert!(!has(&h, "Copy message"));

        h.get_by_label_contains("made.up").click(); h.step();
        assert!(matches!(&commands(&h)[..], [egui::OutputCommand::OpenUrl(o)] if o.url == "http://made.up/page"), "{:?}", commands(&h));
    }

    #[test]
    fn what_moves_comes_to_rest() {
        let (mut known, line) = know(events(1, vec![said(0)]), ChatState::Done, vec![]);
        let quiet = |h: &H| h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay > std::time::Duration::from_secs(60);
        let mut h = shown((known.clone(), line));
        (h.state_mut().moves, h.state_mut().set_up) = (true, false);
        h.run_steps(8);
        assert!(quiet(&h));
        known.ask_made_up(send("New"), How::OnItsWay);
        h.state_mut().known = known;
        h.step(); h.step();
        assert!(!quiet(&h), "it slides in");
        h.run_steps(8);
        assert!(quiet(&h));
    }

    #[test]
    fn what_is_written_keeps_its_distance_and_a_tool_is_told_before_it_runs() {
        let tool = |t: &str| EventBody::ToolStarted { tool: t.into(), name: "Bash".into(), what: ToolKind::Command, title: "Build".into(), input: Default::default() };
        let (_, line) = know(vec![], ChatState::Working, vec![]);
        let writing = vec![Live::Text { block: "b".into(), piece: "So far".into() }, Live::Tool { tool: "1".into(), piece: "compiling".into() }, Live::Tool { tool: "2".into(), piece: "{\"comm".into() }];
        let known = Known::made_up(Picture { chats: vec![line.clone()], ..Picture::default() }, [(id(), events(1, vec![EventBody::TurnStarted, tool("1")]), writing)]);
        let h = shown((known, line));
        h.get_by_label("Preparing the next step");
        let gap = y(&h, "Preparing") - h.get_by_label("So far").rect().bottom();
        assert!((gap - MESSAGE_GAP).abs() < 1.0, "{gap}");
    }

    #[test]
    fn the_history_says_what_became_of_it() {
        use EventBody as E;
        let row = |b: &Built, open: &OpenChat, seq: u64| b.rows.iter().position(|r| r.key == b.placed[&seq]).map(|n| match &b.rows[n].what { What::Note(w) => w.clone(), What::You(at) => format!("{:?}", open.events[*at].body), w => format!("{w:?}") }).unwrap();
        let ask = Ask { id: "a".into(), tool: None, title: "Change a.rs".into(), details: "{\n  \"file\": \"a.rs\"\n}".into(), what: AskWhat::Approval { options: vec![Choice { id: "y".into(), what: ChoiceKind::AllowOnce, label: "Allow".into() }], deny_with_reason: false } };
        let mut run = ask.clone();
        (run.id, run.title, run.details) = ("b".into(), "Run a command".into(), "{\n  \"command\": \"make all\",\n  \"timeout\": 5\n}".into());
        let picture = E::MessageAdded { message: message(2), text: String::new(), attachments: vec![Attachment::Image { name: "a".into(), mime: String::new() }] };
        let moved = |n, state| E::MessageMoved { message: message(n), state };
        let end = |n: u128, end| E::RunEnded { run: RunId(uuid::Uuid::from_u128(n)), end };
        let added = |n, text: &str| E::MessageAdded { message: message(n), text: text.into(), attachments: vec![] };
        let all = vec![added(1, "First"), picture, E::TurnStarted, said(1), E::Asked { ask: ask.clone() }, E::Asked { ask: run }, said(2), E::AskAnswered { ask: "a".into(), answer: Answer::Choice { id: "y".into(), reason: None } }, E::AskGone { ask: "b".into() },
            moved(1, MessageState::Sent), moved(2, MessageState::Unclear), moved(2, MessageState::TakenBack), added(3, "Waits"),
            E::TurnEnded { end: TurnEnd::Failed { reason: "Not signed in".into(), why: FailWhy::SignIn }, need: None }, end(1, RunEnd::Died { code: Some(1) })];
        let (known, _) = know(events(1, all.clone()), ChatState::Stopped, vec![]);
        let open = &known.open[&id()];
        let b = build(open);
        assert!(row(&b, open, 1).contains("First"));
        assert_eq!([2, 5, 6].map(|n| row(&b, open, n)), ["Nobody can tell whether the agent got this: With a picture", "Allow: Change a.rs", "No longer asked: make all"]);
        assert_eq!(b.placed[&13], UNDER);
        assert!(b.stop.as_ref().is_some_and(|s| s.why.contains("Sign in") && s.middle));
        let stopped = vec![E::TurnStarted, E::TurnEnded { end: TurnEnd::Stopped, need: None }, end(1, RunEnd::Died { code: Some(3) })];
        assert!(build(&know(events(1, stopped), ChatState::Stopped, vec![]).0.open[&id()]).stop.is_some_and(|s| s.why.contains("code 3")));
        // Started again and gone again: that is news.
        let again = [all, vec![E::RunStarted { run: RunId(uuid::Uuid::nil()), resumed: true }, end(0, RunEnd::Died { code: Some(2) })]].concat();
        assert!(build(&know(events(1, again), ChatState::Stopped, vec![]).0.open[&id()]).stop.is_some_and(|s| s.why.contains("code 2")));
        // What a search found stands where it was sent.
        let far = [vec![added(9, "Needle")], (0..60).map(said).collect(), vec![moved(9, MessageState::Sent)], (60..120).map(said).collect()].concat();
        let mut h = shown(know(events(1, far), ChatState::Done, vec![]));
        h.state_mut().place = Some((id(), 1));
        h.run_steps(4);
        assert!((0.0..60.0).contains(&y(&h, "Needle")));
        // The same file, first in vain.
        let edit = |t: &str| E::ToolStarted { tool: t.into(), name: "Edit".into(), what: ToolKind::Edit, title: "Change a.rs".into(), input: Default::default() };
        let done = |t: &str, ok| E::ToolEnded { tool: t.into(), ok, output: "no such text".into(), files: if ok { vec![FileChange { path: "a.rs".into(), diff: None }] } else { vec![] } };
        let mut h = shown(know(events(1, vec![edit("1"), done("1", false), edit("2"), done("2", true)]), ChatState::Done, vec![]));
        click(&mut h, "Edited 1 file, 1 failed");
        h.get_by_label("no such text");
    }
}
