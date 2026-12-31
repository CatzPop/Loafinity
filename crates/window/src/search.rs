//! Search in the names of chats and in everything said. The names are known here; what was said is asked of the engine, a moment after the last letter.

use crate::{here::*, new_chat::how, side::when};
use egui::{Align, FontSelection, Id, Key, Modifiers, RichText, ScrollArea, Sense, Ui, WidgetInfo, WidgetType, pos2, text::{LayoutJob, TextWrapping}, vec2};
use jiff::tz::TimeZone;
use loaf_core::{command::{ChatLine, Command, Hit, Reply}, ids::*};
use loaf_look::*;
use loaf_view::How;
use std::{cmp::Reverse, collections::{BTreeMap, HashSet}, ops::Range, sync::Arc, time::Duration};

/// Seconds without another letter before the engine is asked.
const PAUSE: f64 = 0.12;
/// So many finds are asked for, and so many chats are shown by their name alone.
const FINDS: u32 = 200;
const NAMES: usize = 50;
/// Around what is in a line.
const AROUND: egui::Vec2 = vec2(12.0, 10.0);

/// What it keeps between two frames.
#[derive(Default)]
pub struct State {
    typed: String,
    /// When the last letter came.
    since: f64,
    asked: Option<(CommandId, String)>,
    /// What the engine found, and for which words. It stays until there is something newer, so nothing flickers.
    found: Option<(String, Vec<Hit>)>,
    trouble: Option<String>,
    /// All finds of these chats are shown, not only the newest.
    whole: HashSet<ChatId>,
    /// The line that Enter opens.
    at: usize,
    /// Enter was pressed before the engine's answer was here.
    enter: bool,
}

/// A chat, or one more find in the chat above it.
struct Line<'a> { chat: &'a Arc<ChatLine>, hit: Option<&'a Hit>, first: bool, /** Finds in this chat that aren't shown. */ more: usize }

impl State {
    /// As if this was looked for and found, for a picture.
    pub(crate) fn of(typed: &str, hits: Vec<Hit>) -> Self { Self { typed: typed.into(), found: Some((typed.into(), hits)), ..Self::default() } }

    pub fn show(&mut self, ui: &mut Ui, here: &mut Here) {
        let time = ui.input(|i| i.time);
        let step = ui.input_mut(|i| i32::from(i.consume_key(Modifiers::NONE, Key::ArrowDown)) - i32::from(i.consume_key(Modifiers::NONE, Key::ArrowUp)));
        let id = Id::new("search");
        ui.add_space(EDGES);
        column(ui, |ui| {
            let r = Input { id, hint: "Search names and everything said", lines: 0, enter_ends: true }.show(ui, &mut self.typed);
            if r.text.changed() { (self.since, self.at, self.enter) = (time, 0, false); self.whole.clear(); }
            if here.just_opened {
                r.text.request_focus();
                self.enter = false;
                // What was looked for the last time is still there, and the first letter writes over it.
                let mut edit = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
                edit.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(self.typed.chars().count()))));
                edit.store(ui.ctx(), id);
            }
            // One line lets go of the keyboard at Enter; it stays here as long as nothing opens.
            if r.enter { self.enter = true; r.text.request_focus(); }
        });
        ui.add_space(12.0);
        self.ask(ui, here, time);

        let (words, now) = (words(&self.typed), self.found.as_ref().is_some_and(|f| f.0 == self.typed.trim()));
        let (known, zone) = (here.known, TimeZone::system());
        let lines = if words.is_empty() { vec![] } else { lines(&known.chats, self.found.as_ref().filter(|_| now || self.trouble.is_none()).map_or(&[], |f| &f.1), &words, &self.whole) };
        self.at = self.at.saturating_add_signed(step as isize).min(lines.len().saturating_sub(1));
        // Without an answer to come, what was found by its name is all there is.
        let mut go = None;
        if self.enter && (now || self.trouble.is_some() || words.is_empty()) { self.enter = false; go = lines.get(self.at).map(|l| (l.chat.id, l.hit)); }
        let mut whole = None;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| column(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(why) = &self.trouble && notice(ui, &format!("What was said can't be searched now. Why: {why}"), &[(Kind::Normal, "Try again")]).is_some() { self.asked = None; ui.memory_mut(|m| m.request_focus(id)); }
            if words.is_empty() { ui.label(side("Type a word.")); }
            else if lines.is_empty() && now { ui.label(side(format!("No chat has “{}” in it.", self.typed.trim()))); }
            else if lines.is_empty() && self.trouble.is_none() && time - self.since > 1.0 { ui.label(side("Searching")); }
            for (n, l) in lines.iter().enumerate() {
                let r = line(ui, here, l, &words, n == self.at, &zone);
                if step != 0 && n == self.at { r.scroll_to_me(None); }
                if r.clicked() { go = Some((l.chat.id, l.hit)); }
                if l.more > 0 { ui.push_id(("more", l.chat.id), |ui| ui.horizontal(|ui| {
                    ui.add_space(AROUND.x);
                    if link(ui, &format!("{} more in this chat", l.more), false).clicked() { whole = Some(l.chat.id); }
                })); ui.add_space(8.0); }
            }
            if self.found.as_ref().is_some_and(|f| f.1.len() >= FINDS as usize) && !words.is_empty() { ui.add_space(12.0); ui.label(side(format!("These are the newest {FINDS} finds. Another word beside it finds less."))); }
            ui.add_space(EDGES);
        }));
        // The keyboard stays in the box.
        if let Some(chat) = whole { self.whole.insert(chat); ui.memory_mut(|m| m.request_focus(id)); }
        if let Some((chat, hit)) = go { here.go(hit.map_or(Go::Chat(chat), |h| Go::Place(chat, h.seq))); }
    }

    /// Asks the engine once the user stops typing, and takes its answer.
    fn ask(&mut self, ui: &Ui, here: &Here, time: f64) {
        let query = self.typed.trim();
        // Something may have been said since the last look.
        if here.just_opened && let Some((id, _)) = self.asked.take() { here.forget(id); }
        if words(query).is_empty() {
            if let Some((id, _)) = self.asked.take() { here.forget(id); }
            (self.found, self.trouble) = (None, None);
            return;
        }
        if self.asked.as_ref().is_none_or(|a| a.1 != query) {
            let left = PAUSE - (time - self.since);
            if left > 0.0 && !self.enter { return ui.ctx().request_repaint_after(Duration::from_secs_f64(left)); }
            if let Some((id, _)) = self.asked.take() { here.forget(id); }
            self.trouble = None;
            self.asked = Some((here.ask(Command::Search { text: query.into(), chat: None, limit: FINDS }), query.into()));
        }
        let Some((id, query)) = &self.asked else { return };
        match how(here, *id) {
            None | Some(How::OnItsWay | How::Saved(_)) => return,
            Some(How::Done(Reply::Found { hits })) => self.found = Some((query.clone(), hits)),
            Some(How::Done(r)) => self.trouble = Some(format!("the engine gave a strange answer: {r:?}")),
            Some(How::Refused(p)) => self.trouble = Some(p.to_string()),
            Some(How::NoAnswer) => self.trouble = Some("the engine gave no answer".into()),
        }
        here.forget(*id);
    }
}

/// The words as they are looked for: small letters without accents, and without the signs around them.
fn words(typed: &str) -> Vec<Vec<char>> { typed.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).chars().filter(|c| !accent(*c)).map(small).collect()).filter(|w: &Vec<char>| !w.is_empty()).collect() }
/// A sign of its own that belongs to the letter before it.
fn accent(c: char) -> bool { ('\u{300}'..='\u{36f}').contains(&c) }
/// A small letter, without its accent: the engine's index doesn't count them either. Only the usual ones; any other letter is found as it is written.
fn small(c: char) -> char {
    const ALL: [&str; 26] = [
        "aàáâãäåāăąǎ", "cçćĉċč", "dď", "eèéêëēĕėęě", "gĝğġģ", "hĥ", "iìíîïĩīĭįǐ", "jĵ", "kķ", "lĺļľ", "nñńņň", "oòóôõöōŏőơǒ", "rŕŗř", "sśŝşšș", "tţťț", "uùúûüũūŭůűųưǔ", "wŵ", "yýÿŷ", "zźżž",
        "αά", "εέ", "ηή", "ιίϊΐ", "οό", "υύϋΰ", "ωώ",
    ];
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        _ if c.is_ascii() => c,
        'ё' => 'е', 'й' => 'и', 'ї' => 'і',
        'ạ'..='ặ' => 'a', 'ẹ'..='ệ' => 'e', 'ỉ'..='ị' => 'i', 'ọ'..='ợ' => 'o', 'ụ'..='ự' => 'u', 'ỳ'..='ỹ' => 'y',
        _ => ALL.iter().find(|a| a.contains(c)).and_then(|a| a.chars().next()).unwrap_or(c),
    }
}

/// Where in `text` one of the words stands. `inside`: also in the middle of another word; the engine finds only how one begins.
fn places(text: &str, words: &[Vec<char>], inside: bool) -> Vec<Range<usize>> {
    let chars: Vec<_> = text.char_indices().filter(|(_, c)| !accent(*c)).map(|(n, c)| (n, small(c))).collect();
    let (mut all, mut i) = (vec![], 0);
    while i < chars.len() {
        let begins = inside || i == 0 || !chars[i - 1].1.is_alphanumeric();
        let longest = words.iter().filter(|w| begins && chars.len() - i >= w.len() && w.iter().zip(&chars[i..]).all(|(a, b)| *a == b.1)).map(Vec::len).max();
        if let Some(n) = longest { all.push(chars[i].0..chars.get(i + n).map_or(text.len(), |c| c.0)); }
        i += longest.unwrap_or(1);
    }
    all
}

/// First the chats with all words in their name, the last used first; then the others, the newest find first.
fn lines<'a>(chats: &'a BTreeMap<ChatId, Arc<ChatLine>>, hits: &'a [Hit], words: &[Vec<char>], whole: &HashSet<ChatId>) -> Vec<Line<'a>> {
    let mut said: BTreeMap<ChatId, Vec<&Hit>> = BTreeMap::new();
    let mut order: Vec<_> = chats.values().filter(|c| words.iter().all(|w| !places(&c.title, std::slice::from_ref(w), true).is_empty())).collect();
    order.sort_by_key(|c| (Reverse(c.changed), c.id));
    order.truncate(NAMES);
    let named: HashSet<_> = order.iter().map(|c| c.id).collect();
    for h in hits {
        // One that isn't in the list was deleted meanwhile.
        let Some(c) = chats.get(&h.chat) else { continue };
        let of = said.entry(h.chat).or_default();
        if of.is_empty() && !named.contains(&h.chat) { order.push(c); }
        of.push(h);
    }
    let mut all = vec![];
    for chat in order {
        let of = said.get(&chat.id).map_or(&[][..], |h| h);
        let shown = if whole.contains(&chat.id) { of.len() } else { of.len().min(1) };
        all.push(Line { chat, hit: of.first().copied(), first: true, more: 0 });
        all.extend(of.iter().take(shown).skip(1).map(|h| Line { chat, hit: Some(*h), first: false, more: 0 }));
        if let Some(l) = all.last_mut() { l.more = of.len() - shown; }
    }
    all
}

/// `text` with the places in heavier letters, on at most so many lines.
fn marked(ui: &Ui, words: &str, at: &[Range<usize>], width: f32, rows: usize) -> Arc<egui::Galley> {
    let mut job = LayoutJob { wrap: TextWrapping { max_width: width.max(0.0), max_rows: rows, ..Default::default() }, ..Default::default() };
    let mut put = |t: RichText| t.append_to(&mut job, ui.style(), FontSelection::Default, Align::Min);
    let mut from = 0;
    for r in at { put(text(&words[from..r.start])); put(strong(&words[r.clone()])); from = r.end; }
    put(text(&words[from..]));
    ui.painter().layout_job(job)
}

fn line(ui: &mut Ui, here: &Here, l: &Line, words: &[Vec<char>], on: bool, zone: &TimeZone) -> egui::Response {
    let width = ui.available_width() - 2.0 * AROUND.x;
    let said = l.hit.map(|h| marked(ui, &h.text, &places(&h.text, words, false), width, 3));
    let head = l.first.then(|| {
        let when = marked_side(ui, &when(here.now, l.hit.map_or(l.chat.changed, |h| h.at), zone), width);
        let project = marked_side(ui, here.project(l.chat), width / 3.0);
        let name = marked(ui, &l.chat.title, &places(&l.chat.title, words, true), width - when.size().x - project.size().x - 2.0 * GAP, 1);
        (name, project, when)
    });
    let high = |g: &Arc<egui::Galley>| g.size().y;
    let size = vec2(ui.available_width(), 2.0 * AROUND.y + head.as_ref().map_or(0.0, |h| high(&h.0)) + said.as_ref().map_or(0.0, high));
    let r = ui.push_id((l.chat.id, l.hit.map(|h| h.seq)), |ui| ui.allocate_exact_size(size, Sense::click()).1).inner;
    r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, on, format!("{}, {}", l.chat.title, l.hit.map_or("", |h| &h.text))));
    if !ui.is_rect_visible(r.rect) { return r; }
    if on || r.hovered() || r.has_focus() { ui.painter().rect_filled(r.rect, 6.0, if on || r.has_focus() { OPEN } else { HOVER }); }
    let mut at = r.rect.min + AROUND;
    if let Some((name, project, when)) = head {
        let below = high(&name);
        ui.painter().galley(pos2(at.x + name.size().x + GAP, at.y), project, TEXT);
        ui.painter().galley(pos2(r.rect.right() - AROUND.x - when.size().x, at.y), when, TEXT);
        ui.painter().galley(at, name, TEXT);
        at.y += below;
    }
    if let Some(said) = said { ui.painter().galley(at, said, TEXT); }
    r
}
fn marked_side(ui: &Ui, words: &str, width: f32) -> Arc<egui::Galley> {
    egui::WidgetText::from(side(words).color(SIDE)).into_galley(ui, Some(egui::TextWrapMode::Truncate), width.max(0.0), egui::TextStyle::Body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{new_chat::tests::{World, answer, press, told, world}, scene::{NOW, chat}};
    use egui_kittest::kittest::{NodeT, Queryable};

    fn hit(n: usize, seq: u64, text: &str) -> Hit { Hit { chat: chat(n), seq, at: NOW - 3 * 3_600_000, text: text.into() } }
    fn asked(h: &egui_kittest::Harness<'_, World<State>>) -> Vec<String> { told(h).into_iter().filter_map(|c| match c { Command::Search { text, .. } => Some(text), _ => None }).collect() }
    fn found(h: &mut egui_kittest::Harness<'_, World<State>>, how: How) { let id = h.state().state.asked.as_ref().unwrap().0; answer(id, how); h.run_steps(3); }

    #[test]
    fn words_are_found_in_any_letters() {
        let at = |t: &str, w: &str, inside| places(t, &words(w), inside).into_iter().map(|r| t[r].to_string()).collect::<Vec<_>>();
        assert_eq!(at("The PHONE and my iphone, Phones", "phone", false), ["PHONE", "Phone"]);
        assert_eq!(at("The PHONE and my iphone", "\"phone\"", true), ["PHONE", "phone"]);
        assert_eq!(at("Größe İstanbul 漢字", "grö 漢", false), ["Grö", "漢"]);
        assert!(words(" ... \" ").is_empty());
        // As the engine finds what was said: accents don't matter, also those that are a sign of their own.
        assert_eq!(at("Café, cafe\u{301} and Việt Ångström", "cafe viet ang", false), ["Café", "cafe\u{301}", "Việt", "Ång"]);
        assert_eq!(at("cafe", "CAFÉ", true), ["cafe"]);
    }

    #[test]
    fn it_asks_once_after_the_last_letter_and_opens_the_place() {
        let mut h = world(State::default(), false, State::show);
        h.get_by_label("Type a word.");
        for c in ["p", "ho", "ne"] { h.event(egui::Event::Text(c.into())); h.step(); }
        h.run_steps(5);
        assert_eq!(asked(&h), ["phone"]);
        // Deleted meanwhile: chat 40.
        found(&mut h, How::Done(Reply::Found { hits: vec![hit(40, 1, "phone"), hit(3, 9, "the phone index"), hit(0, 7, "the new phone field"), hit(0, 2, "when the phone number is wrong")] }));
        assert_eq!(h.query_all_by_label_contains("phone").filter(|n| n.accesskit_node().role() == egui::accesskit::Role::Button).count(), 2, "each chat once");
        h.get_by_label("1 more in this chat").click(); h.run_steps(3);
        press(&mut h, Key::ArrowDown); press(&mut h, Key::Enter);
        assert_eq!(h.state().gone, [Go::Place(chat(0), 7)]);
        h.get_by_label_contains("number is wrong").click(); h.run_steps(3);
        assert_eq!(h.state().gone.last(), Some(&Go::Place(chat(0), 2)));
    }

    #[test]
    fn enter_opens_the_line_also_when_it_comes_before_the_answer() {
        let mut h = world(State::default(), false, State::show);
        h.event(egui::Event::Text("double".into()));
        press(&mut h, Key::Enter);
        assert!(h.state().gone.is_empty());
        found(&mut h, How::Done(Reply::Found { hits: vec![hit(6, 4, "212 doubles")] }));
        assert_eq!(h.state().gone, [Go::Place(chat(6), 4)]);
        // Nothing to open: the keyboard stays, and what is typed next counts.
        h.event(egui::Event::Text("zz".into())); h.run_steps(5);
        found(&mut h, How::Done(Reply::Found { hits: vec![] }));
        press(&mut h, Key::Enter);
        for _ in 0..2 { press(&mut h, Key::Backspace); }
        h.run_steps(5);
        // Without the engine's answer a name can still be opened, and never what an earlier search found.
        h.state_mut().state.found = Some(("old".into(), vec![hit(3, 9, "an old find")]));
        found(&mut h, How::NoAnswer);
        press(&mut h, Key::Enter);
        assert_eq!(h.state().gone.last(), Some(&Go::Chat(chat(6))));
    }

    #[test]
    fn a_name_is_found_too_and_a_refusal_is_said() {
        let mut h = world(State::default(), false, State::show);
        h.event(egui::Event::Text("double photo".into())); h.run_steps(5);
        h.get_by_label_contains("Find double photos");
        found(&mut h, How::Refused(loaf_core::command::Problem::Failed { text: "the disk is asleep".into() }));
        h.get_by_label_contains("Find double photos");
        h.get_by_label_contains("the disk is asleep");
        h.get_by_label("Try again").click(); h.run_steps(5);
        assert_eq!(asked(&h).len(), 2);
        found(&mut h, How::Done(Reply::Found { hits: vec![] }));
        assert!(h.query_by_label_contains("asleep").is_none());
        h.event(egui::Event::Text(" zebra".into())); h.run_steps(5);
        found(&mut h, How::Done(Reply::Found { hits: vec![] }));
        h.get_by_label("No chat has “double photo zebra” in it.");
        for _ in 0..6 { press(&mut h, Key::Backspace); }
        h.get_by_label_contains("Find double photos").click(); h.run_steps(2);
        assert_eq!(h.state().gone, [Go::Chat(chat(6))]);
    }
}
