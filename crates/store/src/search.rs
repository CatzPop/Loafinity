//! Search in what was said: the user's messages, the agent's text, and its questions. Not in thinking or in what tools print: that would
//! bury the finds. (The titles of the chats are in the list already.)

use crate::{Result, Store, events};
use loaf_core::{command::Hit, event::*, ids::*, letters::{accent, small}};

/// How much text around a find is shown, in letters.
const BEFORE: usize = 60;
const SHOWN: usize = 240;

/// What of an event can be found.
pub(crate) fn said(e: &EventBody) -> Option<String> {
    match e {
        EventBody::MessageAdded { text, .. } | EventBody::Text { text, .. } => Some(text.clone()),
        EventBody::Asked { ask: Ask { what: AskWhat::Questions { questions }, .. } } => Some(questions.iter().map(|q| q.text.as_str()).collect::<Vec<_>>().join("\n")),
        _ => None,
    }.filter(|t| !t.trim().is_empty())
}

pub(crate) fn chat_word(chat: ChatId) -> String { chat.0.simple().to_string() }

impl Store {
    /// The newest texts that have all these words, or words that begin with them. Capitals and accents don't matter.
    pub fn search(&self, text: &str, chat: Option<ChatId>, limit: u32) -> Result<Vec<Hit>> {
        let words: Vec<String> = text.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).map(|w| w.replace('\0', "")).collect();
        if words.is_empty() { return Ok(vec![]); }
        // In quotes nothing in a word has a meaning of its own. The star: it may go on. Not after a single letter, half of all words would do.
        let mut find = format!("said : ({})", words.iter().map(|w| format!("\"{}\"{}", w.replace('"', "\"\""), if may_go_on(w) { " *" } else { "" })).collect::<Vec<_>>().join(" AND "));
        if let Some(chat) = chat { find += &format!(" AND chat : \"{}\"", chat_word(chat)); }
        self.look(|c| {
            let mut ask = c.prepare_cached(&format!("SELECT {} JOIN (SELECT rowid AS at_pos FROM words WHERE words MATCH ? ORDER BY rowid DESC LIMIT ?) ON at_pos = e.pos ORDER BY e.pos DESC", events::EVENT))?;
            let mut rows = ask.query((&find, limit))?;
            let mut hits = Vec::new();
            while let Some(r) = rows.next()? {
                let (e, _) = events::event(r)?;
                hits.push(Hit { chat: e.chat, seq: e.seq, at: e.at, text: around(&said(&e.body).unwrap_or_default(), &words) });
            }
            Ok(hits)
        })
    }
}

/// Not when the index sees a single letter at the end, as in `C#` or `a.`.
fn may_go_on(word: &str) -> bool {
    let last = word.split(|c: char| !c.is_alphanumeric()).rfind(|part| !part.is_empty()).unwrap_or("");
    last.len() > 1
}

/// The text around the first find, on one line. The beginning when it isn't found here: the index knows more letters than [`small`].
fn around(text: &str, words: &[String]) -> String {
    let chars: Vec<char> = text.chars().map(|c| if c.is_whitespace() || c.is_control() { ' ' } else { c }).collect();
    let place = |same: fn(char) -> char| {
        let words: Vec<Vec<char>> = words.iter().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).chars().filter(|c| !accent(*c)).map(same).collect()).collect();
        // Where each letter is, without the accents that are a sign of their own.
        let letters: Vec<(usize, char)> = chars.iter().enumerate().filter(|(_, c)| !accent(**c)).map(|(n, c)| (n, same(*c))).collect();
        let starts = |i: usize| i == 0 || !letters[i - 1].1.is_alphanumeric();
        (0..letters.len()).find(|&i| starts(i) && words.iter().any(|w| letters.len() - i >= w.len() && w.iter().zip(&letters[i..]).all(|(a, b)| *a == b.1))).map(|i| letters[i].0)
    };
    // As it is typed first: outside of Latin letters the index keeps apart what [`small`] doesn't.
    let found = place(|c| c.to_lowercase().next().unwrap_or(c)).or_else(|| place(small)).unwrap_or(0);
    let from = found.saturating_sub(BEFORE);
    let to = (from + SHOWN).min(chars.len());
    let middle: String = chars[from..to].iter().collect();
    format!("{}{}{}", if from > 0 { "…" } else { "" }, middle.split_whitespace().collect::<Vec<_>>().join(" "), if to < chars.len() { "…" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_around_a_find() {
        let words = |w: &str| vec![w.to_string()];
        assert_eq!(around("a short\ntext", &words("text")), "a short text");
        let long = format!("{}The Needle is here {}", "hay ".repeat(100), "hay ".repeat(100));
        let shown = around(&long, &words("\"needle\""));
        assert!(shown.starts_with('…') && shown.ends_with('…') && shown.contains("The Needle is here"), "{shown}");
        assert!(around(&long, &words("nothere")).starts_with("hay"));
        // Only an accent differs, on either side.
        for (said, typed) in [("Café", "cafe"), ("cafe\u{301}", "CAFÉ"), ("cafe", "cafe\u{301}")] {
            let shown = around(&long.replace("Needle", said), &words(typed));
            assert!(shown.contains(&format!("The {said} is here")), "{typed}: {shown}");
        }
        // Two words for the index.
        assert!(around(&format!("\u{432}\u{441}\u{451} {long}").replace("Needle", "\u{432}\u{441}\u{435}"), &words("\u{432}\u{441}\u{435}")).contains("The \u{432}\u{441}\u{435} is here"));
        // The part "eed" is in it, but no word begins with it.
        assert!(around(&long, &words("eed")).starts_with("hay"));
    }
}
