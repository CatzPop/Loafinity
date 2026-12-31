//! The page. Its first screen is situation 1 of `docs/look/mockup.html` at 1280 x 800, without the strip along the top: the same parts in the same places.

use egui::{Id, Rect, Ui, UiBuilder, pos2, vec2};
use loaf_look::*;

pub const SIZE: [f32; 2] = [1280.0, 2130.0];
const SCREEN: f32 = 735.0;

pub struct State { message: String, reason: String, name: String, long: String, model: usize, permissions: usize, effort: usize }

impl Default for State {
    fn default() -> Self {
        Self { message: String::new(), reason: String::new(), name: "Fix the order form".into(), long: "Two lines of text,\nand the box is as high as they are.".into(), model: 0, permissions: 2, effort: 2 }
    }
}

const MODELS: &[&str] = &["Opus", "Sonnet", "Haiku"];
const PERMISSIONS: &[&str] = &["Auto", "Edits ok", "Ask first", "Plan only"];
const EFFORT: &[&str] = &["Low effort", "Medium effort", "High effort"];
const HOVER: Touch = Touch { hover: 1.0, press: 0.0, focus: false };
const PRESS: Touch = Touch { hover: 1.0, press: 1.0, focus: false };
const FOCUS: Touch = Touch { hover: 0.0, press: 0.0, focus: true };

pub fn draw(ctx: &egui::Context, state: &mut State) {
    egui::CentralPanel::default().frame(egui::Frame::new().fill(BACK)).show(ctx, |ui| {
        egui::ScrollArea::both().show(ui, |ui| {
            let (all, _) = ui.allocate_exact_size(SIZE.into(), egui::Sense::hover());
            let mut part = |name: &str, x: f32, y: f32, width: f32, add: &mut dyn FnMut(&mut Ui)| {
                let rect = Rect::from_min_size(all.min + vec2(x, y), vec2(width, 3000.0));
                ui.scope_builder(UiBuilder::new().id_salt(name).max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)), |ui| {
                    if !name.is_empty() && !name.starts_with('.') { ui.label(small(name).color(SIDE)); ui.add_space(8.0); }
                    add(ui);
                });
            };
            part(".list", 0.0, 0.0, LIST_WIDTH, &mut list);
            part(".chat", LIST_WIDTH, 0.0, 1280.0 - LIST_WIDTH, &mut |ui| chat(ui, state));

            let (left, middle, right) = (24.0, 460.0, 880.0);
            part("Lines of the list", 14.0, 760.0, 386.0, &mut lines);
            part("The state above an open chat", middle, 760.0, 796.0, &mut |ui| for mark in Mark::ALL {
                ui.push_id(mark, |ui| top(ui, mark, false, |ui| { ui.label(strong("Fix the order form")); ui.label(text(mark.word()).color(mark.text_colour())); }));
                ui.add_space(6.0);
            });
            part("Marks: at rest, and every 0.15 s", left, 1230.0, 390.0, &mut marks);
            part("Messages", middle, 1130.0, 380.0, &mut messages);
            part("Questions and notices", right, 1130.0, 376.0, &mut |ui| questions(ui, state));
            part("Buttons: as they are, under the mouse, pressed, with the keyboard, off", left, 1450.0, 400.0, &mut buttons);
            part("Choices", left, 1750.0, 390.0, &mut |ui| {
                across(ui, |ui| {
                    choice(ui, "as it is", MODELS, &mut state.model);
                    pretend(ui, HOVER, |ui| choice(ui, "mouse", MODELS, &mut state.model));
                    pretend(ui, FOCUS, |ui| choice(ui, "keyboard", MODELS, &mut state.model));
                });
                ui.add_space(10.0);
                choice_list(ui, PERMISSIONS, state.permissions);
            });
            part("Words that open a list, and lines of a page", left, 1940.0, 390.0, &mut |ui| {
                ui.horizontal(|ui| { menu(ui, "Add", &["Files", "Folder"]); ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| menu_arrow(ui, "More", &["Rename", "Delete"])) });
                ui.add_space(10.0);
                line(ui, "agent", |ui| { ui.label(text("Claude")); ui.label(side("Found. Its first chat tells whether you are signed in.")); }, |ui| button(ui, Kind::Small, "Sign in"));
                line(ui, "size", |ui| { ui.label(text("Text size")); }, |ui| { button(ui, Kind::Small, "Large"); button(ui, Kind::Small, "Small"); });
            });
            part("Boxes to type in", middle, 1600.0, 380.0, &mut |ui| {
                ui.spacing_mut().item_spacing.y = 12.0;
                Input { id: Id::new("one"), hint: "Search names and everything said", lines: 0, enter_ends: true }.show(ui, &mut state.reason);
                Input { id: Id::new("name"), hint: "", lines: 0, enter_ends: true }.show(ui, &mut state.name);
                Input { id: Id::new("long"), hint: "What should it do?", lines: 3, enter_ends: false }.show(ui, &mut state.long);
            });
            part("Text", middle, 1870.0, 380.0, &mut |ui| {
                for t in [title("New chat"), strong("Name of a chat"), text("What is said"), side("Bakery site, 2 min"), small("In a small button"), mono("npm run migrate"), mono_small("let code = 1;")] { ui.label(t); }
            });
            part("Code", right, 1740.0, 376.0, &mut |ui| {
                Row { name: "order-form.ts", right: "+18 −6", open: true, ..Row::default() }.show(ui);
                Row { name: "orders.sql", right: "+3", ..Row::default() }.show(ui);
                ui.add_space(14.0);
                code(ui, CODE.iter().copied());
            });
        });
    });
}

pub const CODE: &[(Change, &str)] = &[
    (Change::Same, "function submit(form) {"),
    (Change::Removed, "  if (!phoneOk(form.phone)) return reload();"),
    (Change::Added, "  if (!phoneOk(form.phone)) {"),
    (Change::Added, "    showError(\"phone\", \"Too short\");"),
    (Change::Added, "    return keep(form);"),
    (Change::Added, "  }"),
    (Change::Same, "  return save(form);"),
    (Change::Same, "}"),
];

fn list(ui: &mut Ui) {
    let all = Rect::from_min_size(ui.max_rect().min, vec2(LIST_WIDTH, SCREEN));
    edge(ui, all.right() - 0.5, all.y_range());
    egui::Frame::new().inner_margin(egui::Margin { right: LIST_MARGIN.right + 1, ..LIST_MARGIN }).show(ui, |ui| {
        let row = |ui: &mut Ui, gap: f32, below: f32, add: &mut dyn FnMut(&mut Ui)| {
            ui.horizontal(|ui| { ui.add_space(12.0); ui.spacing_mut().item_spacing.x = gap; add(ui) });
            ui.add_space(below);
        };
        row(ui, 14.0, 10.0, &mut |ui| {
            ui.label(strong("Loafinity"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.add_space(12.0); link(ui, "New chat", true); link(ui, "Search", false) });
        });
        row(ui, 16.0, 8.0, &mut |ui| for (n, f) in ["All", "Needs me", "Working"].into_iter().enumerate() { link(ui, f, n == 0); });
        your_turn(ui, true);
        Row { mark: Some(Mark::YourTurn), name: "Fix the order form", agent: "Claude", right: "2 min", open: true, ..Row::default() }.show(ui);
        row_ask(ui, mono("npm run migrate"), "Allow");
        Row { mark: Some(Mark::YourTurn), name: "Colours on the garden map", agent: "Grok", right: "8 min", ..Row::default() }.show(ui);
        row_ask(ui, side("Colour the beds by plant or by season?"), "Answer");
        for (project, git, chats) in [
            ("Bakery site", "3 changed", &[(Mark::Waiting, "Make search faster", "Claude", "Waiting"), (Mark::Seen, "Rename the old pages", "Claude", "1 h")][..]),
            ("Garden app", "", &[(Mark::Seen, "Watering reminders", "Claude", "3 h")]),
            ("Photo sorter", "2 to push", &[(Mark::Working, "Sort photos by date", "Claude", "Working"), (Mark::Seen, "Find double photos", "Grok", "Yesterday")]),
            ("Home server", "", &[(Mark::Done, "Back up every night", "Grok", "Done"), (Mark::Stopped, "Notes for the router", "Claude", "Stopped")]),
        ] {
            heading(ui, project, git);
            for &(mark, name, agent, right) in chats { Row { mark: Some(mark), name, agent, right, ..Row::default() }.show(ui); }
        }
    });
    let foot = Rect::from_min_max(pos2(all.left() + 22.0, all.bottom() - 12.0 - 57.0), all.max - vec2(23.0, 12.0));
    ui.scope_builder(UiBuilder::new().max_rect(foot), |ui| {
        limit(ui, "Claude, 5 hours", 0.38);
        ui.add_space(6.0);
        ui.horizontal(|ui| { link(ui, "Settings", false); ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| link(ui, "Pause all", false)) });
    });
}

fn chat(ui: &mut Ui, state: &mut State) {
    let all = Rect::from_min_size(ui.max_rect().min, vec2(ui.available_width(), SCREEN));
    top(ui, Mark::YourTurn, false, |ui| {
        ui.label(strong("Fix the order form"));
        ui.label(side("Bakery site, Claude"));
        ui.label(text("Your turn").color(AMBER));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            choice(ui, "more", &["More"], &mut 0);
            link(ui, "Split", false);
            ui.label(side("84k tokens"));
            for (n, tab) in ["Console", "Code", "Chat"].into_iter().enumerate() { link(ui, tab, n == 2); }
        });
    });
    // The newest at the bottom: as high as it was in the frame before.
    let id = ui.id().with("height");
    let height = ui.data(|d| d.get_temp(id)).unwrap_or(0.0);
    ui.scope_builder(UiBuilder::new().max_rect(Rect::from_min_max(pos2(all.left(), all.bottom() - 18.0 - height), all.max)), |ui| {
        column(ui, |ui| {
            you(ui, "The order form loses everything people typed when the phone number is wrong. Can you fix it?");
            said(ui, "Found it. The page reloads after an error, so the form starts empty again. I will keep what was typed and show the error beside the field.", false);
            did(ui, "Read 3 files, edited 2 files, ran 24 tests");
            said(ui, "The form now keeps everything. Old orders still need the new phone field, so the database has to be updated once.", false);
            question(ui, "Run this command? It changes the database.", Some("npm run migrate"), |ui| {
                across(ui, |ui| { button(ui, Kind::Main, "Allow"); button(ui, Kind::Normal, "Always allow"); button(ui, Kind::Normal, "No") });
            });
            ui.add_space(EDGES - MESSAGE_GAP);
            composer(ui, "message", "Write a message", "Send", state);
        });
        let now = ui.min_rect().height();
        ui.data_mut(|d| d.insert_temp(id, now));
    });
}

fn composer(ui: &mut Ui, id: &str, hint: &str, button_: &str, state: &mut State) {
    let State { message, model, permissions, effort, .. } = state;
    Input { id: Id::new(id), hint, lines: 1, enter_ends: true }.show_with(ui, message, |ui| {
        link(ui, "Add file", false);
        choice(ui, "model", MODELS, model);
        choice(ui, "permissions", PERMISSIONS, permissions);
        choice(ui, "effort", EFFORT, effort);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| button(ui, Kind::Small, button_));
    });
}

fn lines(ui: &mut Ui) {
    let row = Row { name: "Fix the order form", agent: "Claude", right: "2 min", mark: Some(Mark::YourTurn), ..Row::default() };
    for mark in Mark::ALL { Row { mark: Some(mark), right: if mark == Mark::Seen { "1 h" } else { mark.word() }, name: "As it is", ..row }.show(ui); }
    pretend(ui, HOVER, |ui| Row { name: "Under the mouse", ..row }.show(ui));
    pretend(ui, FOCUS, |ui| Row { name: "With the keyboard", ..row }.show(ui));
    Row { name: "Open", open: true, ..row }.show(ui);
    Row { name: "All paused", mark: Some(Mark::Working), right: "Paused", still: true, ..row }.show(ui);
    Row { name: "A name that is much too long to stand on one line of the list", ..row }.show(ui);
    your_turn(ui, false);
}

fn marks(ui: &mut Ui) {
    for mark in Mark::ALL {
        let (rect, _) = ui.allocate_exact_size(vec2(390.0, 28.0), egui::Sense::hover());
        for n in 0..13 {
            let time = (n > 0).then(|| f64::from(n - 1) * 0.15);
            mark.paint(ui.painter(), rect.left_center() + vec2(12.0 + 30.0 * n as f32, 0.0), MARK, time);
        }
    }
}

fn messages(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = MESSAGE_GAP;
    you(ui, "Sort the photos by the day they were taken, not the day they were copied.");
    said(ui, "The day is stored inside each photo. I read it from there, and use the file date only when", true);
    doing(ui, "Edited 1 file, ran 12 of 61 tests", 12.0 / 61.0);
    pretend(ui, HOVER, |ui| did(ui, "Read 4 files, under the mouse"));
    later(ui, "Also show me the photos that have no day at all.");
    files(ui, "2 files changed", "+61 −4");
    state(ui, Mark::Working, "Working, 4 min", false);
}

fn questions(ui: &mut Ui, state: &mut State) {
    ui.spacing_mut().item_spacing.y = MESSAGE_GAP;
    question(ui, "Colour the beds by plant or by season?", None, |ui| across(ui, |ui| for answer in ["By plant", "By season"] { button(ui, Kind::Normal, answer); }));
    question(ui, "Run this command? It changes the database.", Some("npm run migrate"), |ui| {
        Input { id: Id::new("why"), hint: "Why not (you can leave this empty)", lines: 0, enter_ends: true }.show(ui, &mut state.reason);
        across(ui, |ui| { button(ui, Kind::Main, "Send no"); button(ui, Kind::Normal, "Back") });
    });
    notice(ui, "Stopped when the PC restarted. Nothing is lost.", &[(Kind::Main, "Continue")]);
    notice(ui, "Delete this chat and all that was said in it? This can't be undone.", &[(Kind::Normal, "Delete"), (Kind::Main, "Keep")]);
}

fn buttons(ui: &mut Ui) {
    ui.spacing_mut().item_spacing.y = 10.0;
    for (kind, words) in [(Kind::Main, "Allow"), (Kind::Normal, "Allow"), (Kind::Small, "Allow")] {
        across(ui, |ui| {
            button(ui, kind, words);
            for touch in [HOVER, PRESS, FOCUS] { pretend(ui, touch, |ui| button(ui, kind, words)); }
            ui.add_enabled_ui(false, |ui| button(ui, kind, words));
        });
    }
    across(ui, |ui| {
        link(ui, "Search", false);
        for touch in [HOVER, FOCUS] { pretend(ui, touch, |ui| link(ui, "Search", false)); }
        link(ui, "Open tab", true);
        ui.add_enabled_ui(false, |ui| link(ui, "Search", false));
    });
    bar(ui, 200.0, 0.0, SIDE);
    bar(ui, 200.0, 0.38, SIDE);
    bar(ui, 200.0, 1.0, BLUE);
}
