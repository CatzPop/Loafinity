//! Risk 4 of the design: the same story in the live recordings of Claude Code and of Grok gives the same kinds of events.
//! What only one of them tells (thinking, tokens, limits, settings, titles) is left out.

mod common;
use common::{events, kinds};
use loaf_agent_claude::Claude;
use loaf_core::{event::*, keeper::Said, plugin::*};
use serde_json::Value;

fn claude(name: &str) -> (Claude, Vec<EventBody>) {
    let path = format!("{}/../agent-claude/tests/recordings/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
    let mut p = Claude::new(common::spec());
    let mut all = vec![];
    for (i, l) in std::fs::read_to_string(path).unwrap().lines().enumerate() {
        let v: Value = serde_json::from_str(l).unwrap();
        let said = if v["in"].is_null() { Said::Out { id: format!("line:{i}").into(), line: v["out"].to_string() } } else { Said::In { line: v["in"].to_string(), cut: false } };
        all.extend(events(&p.on_record(0, &said)).into_iter().cloned());
    }
    (p, all)
}
fn grok(name: &str) -> (loaf_agent_acp::Acp, Vec<EventBody>) {
    let mut p = common::plugin();
    let outs = common::play(&mut p, &common::recording(name));
    (p, events(&outs).into_iter().cloned().collect())
}

/// The first turn, up to the message being answered, in the words both share.
fn turn(all: &[EventBody]) -> Vec<String> {
    let kept: Vec<_> = all.iter().filter(|e| matches!(e, EventBody::TurnStarted | EventBody::TurnEnded { .. } | EventBody::MessageMoved { .. } | EventBody::Text { .. } | EventBody::ToolStarted { .. } | EventBody::ToolEnded { .. } | EventBody::Asked { .. } | EventBody::AskAnswered { .. } | EventBody::AskGone { .. })).collect();
    let all = kinds(&kept);
    let end = all.iter().position(|k| k == "answered").map_or(all.len(), |n| n + 1);
    all[..end].to_vec()
}
/// From the tool's start to its end.
fn tool(all: &[EventBody]) -> Vec<&EventBody> {
    let from = all.iter().position(|e| matches!(e, EventBody::ToolStarted { .. })).unwrap();
    let to = all.iter().position(|e| matches!(e, EventBody::ToolEnded { .. })).unwrap();
    all[from..=to].iter().filter(|e| !matches!(e, EventBody::LimitsSeen { .. } | EventBody::TitleChanged { .. })).collect()
}

#[test]
fn an_approved_and_a_refused_command() {
    for (c, g, done) in [("approve", "approve_and_queue", true), ("resume-deny", "load_and_deny", false)] {
        for all in [claude(c).1, grok(g).1] {
            assert_eq!(turn(&all)[..2], ["turn_started", "taken_up"]);
            let t = tool(&all);
            let [EventBody::ToolStarted { tool, what: ToolKind::Command, .. }, EventBody::Asked { ask }, EventBody::AskAnswered { ask: id, answer: Answer::Choice { id: choice, .. } }, EventBody::ToolEnded { tool: ended, ok, .. }] = t[..] else { panic!("{t:#?}") };
            assert_eq!((ask.tool.as_ref(), &ask.id, ended, *ok), (Some(tool), id, tool, done));
            assert_eq!(ask.details, "echo hello > made.txt");
            let AskWhat::Approval { options, .. } = &ask.what else { panic!() };
            let chosen = options.iter().find(|o| o.id == *choice).unwrap().what;
            assert_eq!(matches!(chosen, ChoiceKind::AllowOnce | ChoiceKind::AllowAlways), done);
        }
    }
}

/// The one difference in a story: after a "no" Claude goes on and says something, Grok ends its turn.
#[test]
fn after_a_no() {
    let (c, g) = (turn(&claude("resume-deny").1), turn(&grok("load_and_deny").1));
    assert_eq!(c[c.len() - 3..], ["text", "turn_ended:finished", "answered"]);
    assert_eq!(g[g.len() - 3..], ["tool_ended", "turn_ended:stopped", "answered"]);
}

#[test]
fn a_stopped_text() {
    let c = turn(&claude("stop").1);
    assert_eq!(c, ["turn_started", "taken_up", "text", "turn_ended:stopped", "answered"]);
    assert_eq!(c, turn(&grok("stop_and_send_now").1));
}

#[test]
fn an_agent_that_dies_while_it_asks() {
    let end = |outs: Vec<Out>| events(&outs).into_iter().cloned().collect::<Vec<_>>();
    let ((mut c, _), (mut g, _)) = (claude("crash"), grok("killed_while_asking"));
    let c = turn(&end(c.on_lost()));
    assert_eq!(c, ["ask_gone", "tool_ended", "turn_ended:cut_off"]);
    assert_eq!(c, turn(&end(g.on_lost())));
}
