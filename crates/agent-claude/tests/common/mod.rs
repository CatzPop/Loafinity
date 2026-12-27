//! Plays lines to the plug-in the way the engine does, and says what came out in short words.
#![allow(dead_code)]

use loaf_agent_claude::Claude;
use loaf_core::{event::*, keeper::Said, plugin::*};
use serde_json::Value;

pub const RUN: &str = "00000000-0000-4000-9000-000000000001";
pub const M1: &str = "00000000-0000-4000-9000-0000000000a1";
pub const M2: &str = "00000000-0000-4000-9000-0000000000a2";

pub fn spec() -> RunSpec {
    RunSpec { run: RUN.parse().unwrap(), agent: Launch { program: "claude".into(), args: vec![], env: Env::default(), cwd: "C:/work/demo".into() }, resume: None, new_session: "new-one".into(), folders: vec![],
        model: Some("haiku".into()), effort: None, permissions: Permissions::AskFirst, note: None, home: "C:/home".into() }
}
pub fn recording(name: &str) -> Vec<Said> {
    let text = std::fs::read_to_string(format!("{}/tests/recordings/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap();
    text.lines().enumerate().map(|(i, l)| {
        let v: Value = serde_json::from_str(l).unwrap();
        if v["in"].is_null() { Said::Out { id: format!("line:{i}").into(), line: v["out"].to_string() } } else { Said::In { line: v["in"].to_string(), cut: false } }
    }).collect()
}
pub fn play(p: &mut Claude, said: &[Said]) -> Vec<Out> { said.iter().flat_map(|s| p.on_record(0, s)).collect() }
pub fn hear(p: &mut Claude, v: Value) -> Vec<Out> { p.on_record(0, &Said::In { line: v.to_string(), cut: false }) }
/// What the user wants, passed on the way the keeper does it.
pub fn tell(p: &mut Claude, what: &ToAgent) -> (Value, Vec<Out>) {
    let lines = p.compose(what).unwrap();
    assert_eq!(lines.len(), 1);
    let out = p.on_record(0, &Said::Out { id: lines[0].id.clone(), line: lines[0].line.clone() });
    (serde_json::from_str(&lines[0].line).unwrap(), out)
}
pub fn message(id: &str, text: &str) -> ToAgent { ToAgent::Message { message: id.parse().unwrap(), text: text.into(), images: vec![], paths: vec![], now: false } }

/// One word or two per event; pieces of a live block are counted, not listed.
pub fn short(out: &[Out]) -> Vec<String> {
    let mut all: Vec<String> = vec![];
    for o in out {
        let s = match o {
            Out::Ready(r) => format!("ready {r:?}"),
            Out::Abilities(_) => "abilities".into(),
            Out::Send(s) => format!("send {}", s.id),
            Out::HistoryHas(_) | Out::HistoryDone => "history".into(),
            Out::Live(l) => match l { Live::Text { .. } => "~text", Live::Thinking { .. } => "~thinking", Live::Tool { .. } => "~tool" }.into(),
            Out::Event(e) => match e {
                EventBody::SessionKnown { .. } => "session".into(),
                EventBody::TurnStarted => "turn".into(),
                EventBody::TurnEnded { end, need } => format!("end {}{}", match end { TurnEnd::Failed { why, .. } => format!("Failed {why:?}"), e => format!("{e:?}") }, need.as_ref().map_or(String::new(), |n| format!(" {n:?}"))),
                EventBody::MessageMoved { state, .. } => format!("message {state:?}"),
                EventBody::Text { text, .. } => format!("text {}", text.chars().take(12).collect::<String>().escape_debug()),
                EventBody::Thinking { text, .. } => format!("thinking {text}"),
                EventBody::ToolStarted { name, .. } => format!("tool {name}"),
                EventBody::ToolEnded { ok, .. } => format!("tool ok={ok}"),
                EventBody::Asked { ask } => format!("asked {}", ask.title),
                EventBody::AskAnswered { answer: Answer::Choice { id, .. }, .. } => format!("answered {id}"),
                EventBody::AskAnswered { answer, .. } => format!("answered {answer:?}"),
                EventBody::AskGone { .. } => "gone".into(),
                EventBody::TokensUsed { tokens: t } => format!("tokens {}/{}", t.input.unwrap(), t.output.unwrap()),
                EventBody::LimitsSeen { limits } => limits.iter().fold("limits".into(), |a, l| format!("{a} {}={}", l.window, l.used_percent)),
                EventBody::SettingChanged { setting } => format!("{setting:?}"),
                EventBody::Notice { level, .. } => format!("notice {level:?}"),
                EventBody::Unknown { .. } => "unknown".into(),
                other => format!("{other:?}"),
            },
        };
        if !(s.starts_with('~') && all.last() == Some(&s)) { all.push(s); }
    }
    all
}
