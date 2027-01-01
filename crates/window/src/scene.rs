//! Made-up chats, those of `docs/look/mockup.html`, for pictures and tests without an engine. A scene for each of its twelve situations, in the same order.

use crate::{App, Engine, Go, Page, Tab, search};
use loaf_core::{Millis, command::*, event::*, ids::*, plugin::{Abilities, Model}, status::ChatState};
use loaf_view::Known;
use serde_json::{Value, json};
use std::cell::RefCell;

/// The clock in every scene.
pub const NOW: Millis = 1_767_106_800_000;
const MINUTE: Millis = 60_000;

/// The names of the scenes.
pub const ALL: [&str; 12] = ["wants-to-run", "asks", "working", "finished", "stopped", "code", "console", "split", "new-chat", "search", "settings", "first-start"];

/// The window as it is in this scene, and what is known there. `None`: there is no such scene.
pub fn open(name: &str) -> Option<(App, Known)> {
    let n = ALL.iter().position(|s| *s == name)?;
    let known = known(name == "first-start");
    let mut app = App::new(Engine::Played(RefCell::default()));
    let mut go = |to| app.go(to, &known);
    match n {
        0 | 7 => go(Go::Chat(chat(0))),
        1 => go(Go::Chat(chat(1))),
        2 => go(Go::Chat(chat(2))),
        3 => go(Go::Chat(chat(7))),
        4 => go(Go::Chat(chat(8))),
        5 | 6 => { go(Go::Chat(chat(0))); go(Go::Tab(chat(0), if n == 5 { Tab::Code } else { Tab::Console })); }
        8 => go(Go::Page(Page::NewChat)),
        9 => { go(Go::Page(Page::Search)); app.searched(search::State::of("phone", said(&known, "phone"))); }
        10 => go(Go::Page(Page::Settings)),
        _ => {}
    }
    if n == 7 { app.split(&known); }
    Some((app, known))
}

/// Where this was said, the newest first, as the engine finds it.
fn said(known: &Known, word: &str) -> Vec<Hit> {
    let mut all: Vec<_> = known.open.iter().flat_map(|(chat, o)| o.events.iter().map(move |e| (*chat, e))).filter_map(|(chat, e)| match &e.body {
        EventBody::Text { text, .. } | EventBody::MessageAdded { text, .. } if text.contains(word) => Some(Hit { chat, seq: e.seq, at: e.at, text: text.clone() }),
        _ => None,
    }).collect();
    all.sort_by_key(|h| std::cmp::Reverse(h.at));
    all
}

const fn id(kind: u128, n: usize) -> uuid::Uuid { uuid::Uuid::from_u128((kind << 64) + n as u128 + 1) }
/// The chat with this number, counted as in the mockup from 0.
pub fn chat(n: usize) -> ChatId { ChatId(id(1, n)) }

/// What is known in the scenes. `first`: nobody used it yet.
pub fn known(first: bool) -> Known {
    let agents = agents(first);
    if first { return Known::made_up(Picture { agents, ..Picture::default() }, []); }
    let projects: Vec<_> = ["Bakery site", "Garden app", "Photo sorter", "Home server"].into_iter().enumerate()
        .map(|(n, name)| Project { id: ProjectId(id(2, n)), name: name.into(), folder: format!("projects/{}", name.to_lowercase().replace(' ', "-")).into(), trusted: true, place: n as u32, removed: false }).collect();
    let all = chats();
    let lines = all.iter().enumerate().map(|(n, c)| line(n, c)).collect();
    let mut known = Known::made_up(Picture { pos: 0, projects, areas: vec![], chats: lines, agents, removed: vec![] }, all.into_iter().enumerate().map(|(n, c)| { let writing = if n == 2 { vec![Live::Text { block: "writing".into(), piece: WRITING.into() }] } else { vec![] }; (chat(n), events(n, c), writing) }));
    known.git = std::sync::Arc::new([(ProjectId(id(2, 0)), loaf_view::GitLine { changed: 3, ..Default::default() }), (ProjectId(id(2, 2)), loaf_view::GitLine { to_push: 2, ..Default::default() })].into());
    known
}

fn agents(first: bool) -> Vec<AgentLine> {
    let model = |id: &str, name: &str| Model { id: id.into(), real: Some(format!("{id}-full")), name: name.into(), about: String::new(), efforts: ["low", "medium", "high"].map(String::from).into(), costs_extra: false };
    let limit = |window: &str, used_percent, hours: u64| Limit { window: window.into(), used_percent, resets_at: Some(NOW + hours * 60 * MINUTE) };
    [
        ("claude", "Claude", Talk::Claude, vec![model("opus", "Opus"), model("sonnet", "Sonnet"), model("haiku", "Haiku")], vec![limit("five_hour", 38.0, 2), limit("week", 21.0, 60)]),
        ("grok", "Grok", Talk::Acp, vec![model("grok-4.7", "Grok 4.7")], vec![limit("week", 12.0, 130)]),
    ].into_iter().map(|(id, name, talk, models, limits)| AgentLine {
        id: id.into(), name: name.into(), talk, program: id.into(), args: vec![], env_names: vec![], found: Some(true), signed_in: None, tested: true,
        abilities: Abilities { models, permissions: vec![Permissions::Auto, Permissions::EditsOk, Permissions::AskFirst, Permissions::PlanOnly], resume: true, joins_turn: true, send_now: talk == Talk::Claude, images: true, ..Abilities::default() },
        limits: if first { vec![] } else { limits },
    }).collect()
}

/// What the chat that works is just writing.
const WRITING: &str = "While the tests run, I look at photos without any date. So far there are";

struct Chat { title: &'static str, project: usize, agent: &'static str, state: ChatState, unseen: bool, minutes: u64, tokens: u64, need: Option<Need>, asks: Vec<Ask>, said: Vec<Part> }
enum Part { You(&'static str), Later(&'static str), Said(&'static str), /** Kind, title, input, what came out, and the files it changed. Without the last: it still runs. */ Did(ToolKind, &'static str, Value, Option<(&'static str, Vec<FileChange>)>), Asks(Ask), Stopped }

const ORDER_FORM: &str = "@@ -1,4 +1,7 @@\n function submit(form) {\n-  if (!phoneOk(form.phone)) return reload();\n+  if (!phoneOk(form.phone)) {\n+    showError(\"phone\", \"This number is too short\");\n+    return keep(form);\n+  }\n   return save(form);\n }\n";
const ORDERS: &str = "@@ -0,0 +1,3 @@\n+ALTER TABLE orders\n+  ADD COLUMN phone TEXT\n+  NOT NULL DEFAULT '';\n";

fn chats() -> Vec<Chat> {
    use {ChatState as S, Part::*, ToolKind as K};
    let read = |file: &'static str| Did(K::Read, file, json!({ "file_path": file }), Some(("", vec![])));
    let ran = |command: &'static str, out| Did(K::Command, command, json!({ "command": command }), Some((out, vec![])));
    let edit = |file: &'static str, diff: &str| Did(K::Edit, file, json!({ "file_path": file }), Some(("", vec![FileChange { path: file.into(), diff: Some(diff.into()) }])));
    let choice = |id: &str, what, label: &str| Choice { id: id.into(), what, label: label.into() };
    let run = Ask { id: "ask-run".into(), tool: None, title: "Run this command? It changes the database.".into(), details: "npm run migrate".into(), what: AskWhat::Approval { options: vec![choice("yes", ChoiceKind::AllowOnce, "Allow"), choice("always", ChoiceKind::AllowAlways, "Always allow"), choice("no", ChoiceKind::DenyOnce, "No")], deny_with_reason: true } };
    let beds = "Colour the beds by plant or by season?";
    let option = |id: &str, label: &str| QuestionOption { id: id.into(), label: label.into(), about: String::new() };
    let colour = Ask { id: "ask-colour".into(), tool: None, title: beds.into(), details: String::new(), what: AskWhat::Questions { questions: vec![Question { id: "beds".into(), text: beds.into(), options: vec![option("plant", "By plant"), option("season", "By season")], several: false, own_text: false }] } };
    let c = |title, project, agent, state, minutes, tokens, said| Chat { title, project, agent, state, unseen: false, minutes, tokens, need: None, asks: vec![], said };
    vec![
        Chat { asks: vec![run.clone()], ..c("Fix the order form", 0, "claude", S::YourTurn, 2, 84, vec![
            You("The order form loses everything people typed when the phone number is wrong. Can you fix it?"),
            Said("Found it. The page reloads after an error, so the form starts empty again. I will keep what was typed and show the error beside the field."),
            read("order-form.ts"), read("phone.ts"), read("orders.sql"), edit("order-form.ts", ORDER_FORM), edit("orders.sql", ORDERS), ran("npm test -- order-form", "24 passed in 3.1 s"), ran("npm run lint", "No problems found"),
            Said("The form now keeps everything. Old orders still need the new phone field, so the database has to be updated once."), Asks(run),
        ]) },
        Chat { asks: vec![colour.clone()], ..c("Colours on the garden map", 1, "grok", S::YourTurn, 8, 31, vec![
            You("Give every bed on the map a colour."), read("map.ts"), read("beds.json"), read("plants.json"), read("seasons.json"), read("colours.css"),
            Said("The map can show one thing at a time. By plant tells you what grows where. By season tells you what to do now."), Asks(colour),
        ]) },
        c("Sort photos by date", 2, "claude", S::Working, 4, 120, vec![
            You("Sort the photos by the day they were taken, not the day they were copied."), Said("The day is stored inside each photo. I read it from there, and use the file date only when it is missing."),
            edit("sort.py", "@@ -1 +1 @@\n-day = copied(photo)\n+day = taken(photo) or copied(photo)\n"), Did(K::Command, "pytest", json!({ "command": "pytest" }), None), Later("Also show me the photos that have no day at all."),
        ]),
        Chat { need: Some(Need::Waiting("the tests on GitHub".into())), ..c("Make search faster", 0, "claude", S::Waiting, 11, 56, vec![
            You("Search takes three seconds. Make it faster."), Said("It reads every product again for each letter typed. I am adding an index."), read("search.ts"), edit("products.sql", "@@ -0,0 +1 @@\n+CREATE INDEX by_name ON products (name);\n"),
            Said("Waiting for the tests on GitHub. It goes on by itself when they are done."),
        ]) },
        c("Rename the old pages", 0, "claude", S::Done, 60, 18, vec![You("Give the old pages names people can read."), ran("node rename.js", "14 pages renamed"), Said("All 14 pages renamed, old links still work.")]),
        c("Watering reminders", 1, "claude", S::Done, 180, 67, vec![You("Remind me in the morning, not at night."), Said("Reminders come at 8 in the morning now.")]),
        c("Find double photos", 2, "grok", S::Done, 1440, 95, vec![You("Find photos I have twice."), Said("Found 212 doubles. Nothing was deleted.")]),
        Chat { unseen: true, ..c("Back up every night", 3, "grok", S::Done, 25, 42, vec![
            You("Back up the server every night and check that it can be restored."), read("server.md"), edit("backup.sh", "@@ -0,0 +1,2 @@\n+#!/bin/sh\n+tar -czf \"$1\" /srv\n"), ran("./backup.sh test.tgz", ""), ran("tar -tzf test.tgz", "srv/\nsrv/site/"),
            Said("Done. The backup runs at 3 at night and keeps 14 days. The first one ran, and I restored it in a test folder to check it."),
        ]) },
        c("Notes for the router", 3, "claude", S::Stopped, 2880, 9, vec![You("Write down how the router is set up."), Said("I have the addresses and the guest network. Next are the open ports."), Stopped]),
    ]
}

fn line(n: usize, c: &Chat) -> ChatLine {
    ChatLine {
        id: chat(n), project: ProjectId(id(2, c.project)), area: None, agent: c.agent.into(), title: c.title.into(), state: c.state, need: c.need.clone(), asks: c.asks.clone(), running: c.state != ChatState::Stopped,
        model: Some(if c.agent == "grok" { "grok-4.7" } else { "opus" }.into()), effort: Some("high".into()), permissions: Permissions::AskFirst, folders: vec![], tokens: Tokens { context: Some(c.tokens * 1000), context_size: Some(200_000), ..Tokens::default() },
        costs_extra: false, unseen: c.unseen, paused: false, made: NOW - c.minutes * MINUTE - 10 * MINUTE, changed: NOW - c.minutes * MINUTE,
    }
}

fn events(n: usize, c: Chat) -> Vec<Event> {
    use EventBody as E;
    let (run, mut all, mut parts) = (RunId(id(3, n)), vec![], 0);
    all.push(E::RunStarted { run, resumed: false });
    for p in c.said {
        parts += 1;
        let (message, name) = (MessageId(id(4, n * 100 + parts)), format!("{n}-{parts}"));
        match p {
            Part::You(t) => all.extend([E::MessageAdded { message, text: t.into(), attachments: vec![] }, E::MessageMoved { message, state: MessageState::Sent }, E::TurnStarted, E::MessageMoved { message, state: MessageState::TakenUp }]),
            Part::Later(t) => all.push(E::MessageAdded { message, text: t.into(), attachments: vec![] }),
            Part::Said(t) => all.push(E::Text { block: name.into(), text: t.into() }),
            Part::Did(what, title, input, end) => {
                let tool = ToolId(name);
                all.push(E::ToolStarted { tool: tool.clone(), name: format!("{what:?}"), what, title: title.into(), input });
                if let Some((output, files)) = end { all.push(E::ToolEnded { tool, ok: true, output: output.into(), files }); }
            }
            Part::Asks(ask) => all.push(E::Asked { ask }),
            // As after a restart of the PC.
            Part::Stopped => all.push(E::RunEnded { run, end: RunEnd::Lost }),
        }
    }
    if matches!(c.state, ChatState::Done | ChatState::Waiting) { all.push(E::TurnEnded { end: TurnEnd::Finished, need: c.need }); }
    let (last, at) = (all.len() as u64, NOW - c.minutes * MINUTE);
    all.into_iter().zip(1..).map(|(body, seq)| Event { pos: seq, chat: chat(n), seq, at: at - (last - seq) * 1000, origin: None, body }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chat_that_works_is_writing() {
        let known = known(false);
        assert!(known.open[&chat(2)].writing.iter().any(|w| matches!(&w.live, Live::Text { piece, .. } if piece == WRITING)));
    }

    /// Else a picture would show something that can't be.
    #[test]
    fn each_chat_is_in_the_state_its_events_give() {
        for (n, c) in chats().into_iter().enumerate() {
            let (title, state) = (c.title, c.state);
            assert_eq!(loaf_core::status::Status::of(events(n, c).iter().map(|e| &e.body)).state(), state, "{title}");
        }
    }
}
