//! Claude's own shapes turned into the common ones. Nothing here remembers anything.

use loaf_core::{Millis, event::*, plugin::Model};
use serde_json::{Map, Value, json};

pub fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> { v[key].as_str() }

pub fn mode_of(p: Permissions) -> &'static str {
    match p { Permissions::AskFirst => "default", Permissions::EditsOk => "acceptEdits", Permissions::Auto => "auto", Permissions::PlanOnly => "plan" }
}
/// `None`: a mode of Claude's own that none of our words fits.
pub fn permissions_of(mode: &str) -> Option<Permissions> {
    Some(match mode { "default" => Permissions::AskFirst, "acceptEdits" => Permissions::EditsOk, "auto" => Permissions::Auto, "plan" => Permissions::PlanOnly, _ => return None })
}

pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Read" | "NotebookRead" => ToolKind::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Bash" | "PowerShell" => ToolKind::Command,
        "Grep" | "Glob" => ToolKind::Search,
        "WebSearch" | "WebFetch" => ToolKind::Web,
        "Task" | "Agent" => ToolKind::Agent,
        _ => ToolKind::Other,
    }
}

/// One line about what the tool does. For an approval it says nothing in Claude's words: what the user decides on is in `details`.
pub fn title(name: &str, input: &Value, asking: bool) -> String {
    let about = |key: &str| text(input, key).and_then(|t| t.lines().next()).filter(|t| !t.is_empty());
    let with = |verb: &str, key: &str| about(key).map_or_else(|| verb.to_string(), |x| format!("{verb} {x}"));
    match name {
        "ExitPlanMode" => "Go ahead with this plan".into(),
        "AskUserQuestion" => "Asks a question".into(),
        "NotebookEdit" => with("Change", "notebook_path"),
        _ => match tool_kind(name) {
            ToolKind::Command | ToolKind::Agent if !asking && about("description").is_some() => about("description").unwrap_or_default().into(),
            ToolKind::Command => "Run a command".into(),
            ToolKind::Agent => "Start a helper".into(),
            ToolKind::Edit => with(if name == "Write" { "Write" } else { "Change" }, "file_path"),
            ToolKind::Read => with("Read", "file_path"),
            ToolKind::Search => with("Search for", "pattern"),
            ToolKind::Web => with(if name == "WebFetch" { "Open" } else { "Search the web for" }, if name == "WebFetch" { "url" } else { "query" }),
            ToolKind::Other => format!("Use {name}"),
        },
    }
}

/// All of what is asked for, never shortened. Only the simplest shapes lose their JSON.
pub fn details(name: &str, input: &Value) -> String {
    let only = |keys: &[&str]| input.as_object().is_some_and(|o| o.keys().all(|k| keys.contains(&k.as_str())));
    match (tool_kind(name), text(input, "command"), text(input, "plan")) {
        (ToolKind::Command, Some(c), _) if only(&["command", "description"]) => c.into(),
        (_, _, Some(p)) if name == "ExitPlanMode" && only(&["plan"]) => p.into(),
        _ => serde_json::to_string_pretty(input).unwrap_or_default(),
    }
}

/// What "always" would really allow, in one line.
pub fn always_label(suggestions: &[Value]) -> String {
    let list = |v: &Value| v.as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
    let parts: Vec<String> = suggestions.iter().map(|s| match text(s, "type") {
        Some("addRules") => s["rules"].as_array().into_iter().flatten().map(|r| {
            let tool = text(r, "toolName").unwrap_or("?");
            text(r, "ruleContent").map_or_else(|| format!("every {tool}"), |c| format!("{tool}({c})"))
        }).collect::<Vec<_>>().join(", "),
        Some("addDirectories") => format!("the folder {}", list(&s["directories"])),
        Some("setMode") => match text(s, "mode") { Some("acceptEdits") => "all edits".into(), m => format!("the mode {}", m.unwrap_or("?")) },
        _ => s.to_string(),
    }).collect();
    format!("Always allow {}", parts.join(" and "))
}

/// Ids are the texts themselves: Claude reads the answers as text, and the log must be enough to tell what was picked.
pub fn questions(input: &Value) -> Vec<Question> {
    input["questions"].as_array().into_iter().flatten().filter_map(|q| {
        let words = text(q, "question")?;
        let options = q["options"].as_array().into_iter().flatten().filter_map(|o| {
            let label = text(o, "label")?;
            Some(QuestionOption { id: label.into(), label: label.into(), about: text(o, "description").unwrap_or("").into() })
        }).collect();
        Some(Question { id: words.into(), text: words.into(), options, several: q["multiSelect"] == true, own_text: true })
    }).collect()
}

const BETWEEN: &str = ", ";
pub fn answers_to_claude(answers: &[QuestionAnswer]) -> Value {
    answers.iter().map(|a| {
        let own = a.text.as_deref().filter(|t| !t.trim().is_empty());
        (a.question.clone(), json!(a.options.iter().map(String::as_str).chain(own).collect::<Vec<_>>().join(BETWEEN)))
    }).collect::<Map<_, _>>().into()
}
/// The way back, from the text in the log: the options it starts with, and the rest is the user's own text.
pub fn answers_from_claude(answers: &Value, questions: &[Question]) -> Vec<QuestionAnswer> {
    questions.iter().filter_map(|q| {
        let mut rest = answers[&q.id].as_str()?;
        let mut options: Vec<String> = vec![];
        while let Some((o, after)) = q.options.iter().filter(|o| !options.contains(&o.id)).filter_map(|o| {
            let after = rest.strip_prefix(o.id.as_str())?;
            Some((o, if after.is_empty() { "" } else { after.strip_prefix(BETWEEN)? }))
        }).max_by_key(|(o, _)| o.id.len()) {
            options.push(o.id.clone());
            rest = after;
            if !q.several { break; }
        }
        Some(QuestionAnswer { question: q.id.clone(), options, text: (!rest.is_empty()).then(|| rest.into()) })
    }).collect()
}

/// The text in a tool's result, or in any message.
pub fn content_text(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(|b| match text(b, "type") { Some("text") => text(b, "text").unwrap_or("").to_string(), Some(other) => format!("[{other}]"), None => b.to_string() }).collect::<Vec<_>>().join("\n"),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The file an edit changed, from the readable result next to the message.
pub fn file_changes(result: &Value) -> Vec<FileChange> {
    let (Some(path), Some(patch)) = (text(result, "filePath"), result["structuredPatch"].as_array()) else { return vec![] };
    let mut diff = String::new();
    for h in patch {
        diff += &format!("@@ -{},{} +{},{} @@\n", h["oldStart"], h["oldLines"], h["newStart"], h["newLines"]);
        for l in h["lines"].as_array().into_iter().flatten().filter_map(Value::as_str) { diff += l; diff.push('\n'); }
    }
    if patch.is_empty() && text(result, "type") == Some("create") {
        let new = text(result, "content").unwrap_or("");
        diff = format!("@@ -0,0 +1,{} @@\n", new.lines().count());
        for l in new.lines() { diff += &format!("+{l}\n"); }
    }
    vec![FileChange { path: path.into(), diff: (!diff.is_empty()).then_some(diff) }]
}

pub fn models(list: &Value) -> Vec<Model> {
    list.as_array().into_iter().flatten().filter_map(|m| {
        let id = text(m, "value")?.to_string();
        let efforts = m["supportedEffortLevels"].as_array().into_iter().flatten().filter_map(|e| e.as_str().map(String::from)).collect();
        Some(Model { name: text(m, "displayName").unwrap_or(&id).into(), about: text(m, "description").unwrap_or("").into(), efforts, costs_extra: false, real: text(m, "resolvedModel").map(Into::into), id })
    }).collect()
}

fn window(name: &str) -> String { if name == "seven_day" { "week".into() } else { name.into() } }
fn percent(x: f64) -> f64 { (x * 100.0).round() / 100.0 }

/// `rate_limit_event`: fractions, and seconds since 1970.
pub fn limits_told(info: &Value) -> Vec<Limit> {
    let one = |name: &str, used: &Value, resets: &Value| Some(Limit { window: window(name), used_percent: percent(used.as_f64()? * 100.0), resets_at: resets.as_u64().map(|s| s * 1000) });
    if let Some(all) = info["unifiedWindows"].as_object() { return all.iter().filter_map(|(k, w)| one(k, &w["utilization"], &w["resetsAt"])).collect(); }
    text(info, "rateLimitType").and_then(|k| one(k, &info["utilization"], &info["resetsAt"])).into_iter().collect()
}
/// The answer to `get_usage`: percents, and dates as text. Only what has a use and a date is a limit; the rest is something else.
pub fn limits_asked(limits: &Value) -> Vec<Limit> {
    let one = |name: String, w: &Value| Some(Limit { window: name, used_percent: percent(w["utilization_precise"].as_f64().or(w["utilization"].as_f64())?), resets_at: Some(millis(text(w, "resets_at")?)?) });
    let whole = limits.as_object().into_iter().flatten().filter_map(|(k, w)| one(window(k), w));
    let models = limits["model_scoped"].as_array().into_iter().flatten().filter_map(|w| one(format!("week, {}", text(w, "display_name")?), w));
    whole.chain(models).collect()
}

/// `2026-12-27T05:50:00.123+00:00`, or with a `Z`.
pub fn millis(t: &str) -> Option<Millis> {
    let num = |a: usize, b: usize| t.get(a..b)?.parse::<i64>().ok();
    let (y, m, d, h, min, s) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) { return None; }
    let rest = t.get(19..)?;
    let zone = rest.find(['+', '-', 'Z']).map_or("Z", |i| &rest[i..]);
    let away = if zone.starts_with('Z') { 0 } else {
        let (zh, zm) = zone.get(1..)?.split_once(':')?;
        (zh.parse::<i64>().ok()? * 60 + zm.parse::<i64>().ok()?) * if zone.starts_with('-') { -1 } else { 1 }
    };
    // Days since 1970, with the year starting in March so that the leap day comes last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (m * 153 + 2) / 5 + d - 1 - 719_468;
    u64::try_from(((days * 24 + h) * 60 + min - away) * 60 + s).ok().map(|s| s * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for (t, want) in [("1970-01-01T00:00:00Z", Some(0)), ("2027-01-15T08:00:00+00:00", Some(1_800_000_000_000)), ("2028-02-29T23:59:59.5+02:00", Some(1_835_474_399_000)), ("2027-13-01T00:00:00Z", None), ("soon", None)] { assert_eq!(millis(t), want, "{t}"); }
    }
}
