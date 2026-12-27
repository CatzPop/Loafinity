//! Claude's history file: one JSON object per line, written as things happen.

use crate::words::{self, text as field};
use loaf_core::{Millis, ids::MessageId, plugin::Arrived};
use serde_json::Value;

/// A message that started a turn is a `user` line under our id. One that joined a running turn is an `attachment` that names our id as
/// its source, and then a `remove` with our id. One that waited in Claude's line when it died left only an `enqueue` without an id; one just
/// taken out of it, a `dequeue` with no `user` line of a prompt after it. Then nobody can tell.
///
/// `since` is when the run began that got the message. What stood in the line before went with an earlier run, and says nothing about this
/// message. (A message sent again under an id that is in the file already gets a `dequeue` and no second `user` line, so until the next run
/// others get "can't tell". The engine doesn't do that: what is in the file has arrived.) The file itself has no sure mark of a new run, but these lines have a time. Without `since` they all count.
pub fn arrived(text: &str, message: MessageId, since: Option<Millis>) -> Arrived {
    let id = message.to_string();
    let (mut waiting, mut taken_out, mut doubt) = (0usize, 0usize, text.trim().is_empty());
    let mut this_run = since.is_none();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        // Only these matter, and a history can be long.
        if !line.contains(&id) && !line.contains("queue-operation") && !(taken_out > 0 && line.contains("\"user\"")) { continue; }
        let Ok(v) = serde_json::from_str::<Value>(line) else { doubt = true; continue };
        match v["type"].as_str() {
            Some("user") if v["uuid"] == id.as_str() => return Arrived::Yes,
            Some("attachment") if v["attachment"]["source_uuid"] == id.as_str() => return Arrived::Yes,
            // (Results of tools are `user` lines too, but have no `promptSource`.)
            Some("user") => if !v["promptSource"].is_null() { taken_out = taken_out.saturating_sub(1); },
            Some("queue-operation") if v["commandUuid"] == id.as_str() => if v["reason"] == "absorbed_mid_turn" { return Arrived::Yes } else { doubt = true },
            Some("queue-operation") => {
                // From the first line of this run on, all are of this run, whatever the clock did later. (`millis` leaves out parts of a second.)
                this_run = this_run || field(&v, "timestamp").and_then(words::millis).is_none_or(|t| since.is_none_or(|s| t + 1000 > s));
                if !this_run { continue; }
                match field(&v, "operation") {
                    Some("enqueue") => waiting += 1,
                    Some(o @ ("dequeue" | "remove")) => (waiting, taken_out) = (waiting.saturating_sub(1), taken_out + usize::from(o == "dequeue" || v["commandUuid"].is_null())),
                    _ => doubt = true,
                }
            }
            _ => {}
        }
    }
    // The last line may be half written, and may be this message.
    doubt |= text.lines().last().is_some_and(|l| !l.trim().is_empty() && serde_json::from_str::<serde::de::IgnoredAny>(l).is_err());
    if doubt || taken_out > 0 || waiting > 0 { Arrived::CannotTell } else { Arrived::No }
}
