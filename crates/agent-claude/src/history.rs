//! Claude's history file: one JSON object per line, written as things happen.

use loaf_core::{ids::MessageId, plugin::Arrived};
use serde_json::Value;

/// A message that started a turn is a `user` line under our id. One that joined a running turn is an `attachment` that names our id as
/// its source. One that waited in Claude's line when it died left only its text, in a `queue-operation` without an id: then nobody can tell.
pub fn arrived(text: &str, message: MessageId) -> Arrived {
    let id = message.to_string();
    let (mut waiting, mut doubt) = (0usize, text.trim().is_empty());
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        // Only these two matter, and a history can be long.
        if !line.contains(&id) && !line.contains("queue-operation") { continue; }
        let Ok(v) = serde_json::from_str::<Value>(line) else { doubt = true; continue };
        match v["type"].as_str() {
            Some("user") if v["uuid"] == id.as_str() => return Arrived::Yes,
            Some("attachment") if v["attachment"]["source_uuid"] == id.as_str() => return Arrived::Yes,
            Some("queue-operation") => match v["operation"].as_str() {
                Some("enqueue") => waiting += 1,
                Some("dequeue" | "remove") => waiting = waiting.saturating_sub(1),
                _ => doubt = true,
            },
            _ => {}
        }
    }
    // The last line may be half written, and may be this message.
    doubt |= text.lines().last().is_some_and(|l| !l.trim().is_empty() && serde_json::from_str::<serde::de::IgnoredAny>(l).is_err());
    if doubt || waiting > 0 { Arrived::CannotTell } else { Arrived::No }
}
