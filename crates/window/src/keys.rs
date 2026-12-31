//! All shortcuts, in this one table. The settings page shows it.

use egui::{Context, Event, Key, KeyboardShortcut, Modifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Does { Next, Previous, NewChat, Search, Settings, Back, Chat, Code, Console, Split, NextPane, ClosePane, /** The box under a chat does it itself. */ InTheBox }

pub struct Shortcut { pub does: Does, pub words: &'static str, pub keys: KeyboardShortcut }

const fn key(does: Does, words: &'static str, with: Modifiers, key: Key) -> Shortcut { Shortcut { does, words, keys: KeyboardShortcut::new(with, key) } }

/// `COMMAND` is Ctrl, and Cmd on a Mac.
pub const ALL: &[Shortcut] = &[
    key(Does::Next, "Next chat", Modifiers::ALT, Key::ArrowDown),
    key(Does::Previous, "Previous chat", Modifiers::ALT, Key::ArrowUp),
    key(Does::NewChat, "New chat", Modifiers::COMMAND, Key::N),
    key(Does::Search, "Search", Modifiers::COMMAND, Key::K),
    key(Does::Settings, "Settings", Modifiers::COMMAND, Key::Comma),
    key(Does::Back, "Back to the chat", Modifiers::NONE, Key::Escape),
    key(Does::Chat, "Chat tab", Modifiers::COMMAND, Key::Num1),
    key(Does::Code, "Code tab", Modifiers::COMMAND, Key::Num2),
    key(Does::Console, "Console tab", Modifiers::COMMAND, Key::Num3),
    key(Does::Split, "Another chat beside this one", Modifiers::COMMAND, Key::Backslash),
    key(Does::NextPane, "To the chat beside it", Modifiers::NONE, Key::F6),
    key(Does::ClosePane, "Close this side", Modifiers::COMMAND, Key::W),
    key(Does::InTheBox, "Send the message", Modifiers::NONE, Key::Enter),
    key(Does::InTheBox, "New line", Modifiers::SHIFT, Key::Enter),
];

/// Takes what was pressed out of this frame's input, so no box gets it too. `back`: whether Escape means going back now, or something else needs it.
/// Only exactly these keys: on many keyboards AltGr, which counts as Ctrl and Alt, types a letter.
pub(crate) fn pressed(ctx: &Context, back: bool) -> Vec<Does> {
    let mut done = vec![];
    ctx.input_mut(|i| i.events.retain(|e| {
        let Event::Key { key, pressed: true, modifiers, repeat, .. } = e else { return true };
        let hit = ALL.iter().find(|s| s.does != Does::InTheBox && (back || s.does != Does::Back) && s.keys.logical_key == *key && modifiers.matches_exact(s.keys.modifiers));
        // One that is held goes on only through the list.
        if let Some(s) = hit && (!repeat || matches!(s.does, Does::Next | Does::Previous)) { done.push(s.does); }
        hit.is_none()
    }));
    done
}
