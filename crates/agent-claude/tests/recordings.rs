//! Real chats of 2026-12-26 with Claude Code 2.1.354, cleaned: ids, dates, folders and limits are made up.

mod common;
use common::*;
use loaf_agent_claude::Claude;
use loaf_core::{event::*, keeper::Said, plugin::*};

fn outs(name: &str) -> Vec<Out> { play(&mut Claude::new(spec()), &recording(name)) }
fn events(out: &[Out]) -> Vec<EventBody> { out.iter().filter_map(|o| if let Out::Event(e) = o { Some(e.clone()) } else { None }).collect() }
const DIED: Said = Said::Ended { code: Some(1), asked: false };

#[test]
fn a_recording_played_twice_gives_the_same() {
    for name in ["hello", "approve", "crash", "resume-deny", "stop", "crash-first-turn"] {
        let first = outs(name);
        assert!(!first.is_empty() && first == outs(name), "{name}");
        assert!(!short(&first).contains(&"unknown".to_string()), "{name} has a line we don't know");
    }
}

#[test]
fn hello_brings_the_models() {
    let out = outs("hello");
    assert_eq!(short(&out), ["abilities", "ready ForTurn"]);
    let Out::Abilities(a) = &out[0] else { panic!() };
    assert_eq!((a.version.as_deref(), a.models[1].id.as_str(), a.models[1].name.as_str(), a.models[1].efforts.len()), (Some("2.1.354"), "opus", "Opus 5.6", 5));
    // Claude names the model in use like this.
    assert_eq!(["claude-opus-5-6", "claude-sonnet-5-6"].map(|m| a.model(m).map(|m| m.id.as_str())), [Some("opus"), Some("sonnet")]);
    assert_eq!(a.permissions, [Permissions::AskFirst, Permissions::EditsOk, Permissions::Auto, Permissions::PlanOnly]);
}

#[test]
fn an_approval_and_a_message_that_joins_the_turn() {
    let out = outs("approve");
    assert_eq!(short(&out), ["turn", "ready InTurn", "message TakenUp", "session", "Model(\"claude-haiku-5-5\")", "~tool", "tool Bash", "asked Run a command", "limits five_hour=25 week=25", "answered allow", "tool ok=true",
        "message TakenUp", "~text", "text done\\n\\nbanana", "tokens 55362/90", "end Finished", "message Answered", "message Answered", "ready ForTurn"]);
    let all = events(&out);
    let ask = all.iter().find_map(|e| if let EventBody::Asked { ask } = e { Some(ask) } else { None }).unwrap();
    assert!(ask.id.0.starts_with(RUN), "the run is in the id");
    assert_eq!(ask.details, "echo hello > made.txt");
    let AskWhat::Approval { options, deny_with_reason: true } = &ask.what else { panic!() };
    assert_eq!(options.iter().map(|o| (o.id.as_str(), o.what)).collect::<Vec<_>>(), [("allow", ChoiceKind::AllowOnce), ("always", ChoiceKind::AllowAlways), ("deny", ChoiceKind::DenyOnce)]);
    assert_eq!(options[1].label, "Always allow Bash(echo hello *) and the folder C:\\work\\demo");
    let tool = all.iter().find_map(|e| if let EventBody::ToolStarted { tool, .. } = e { Some(tool.clone()) } else { None });
    assert_eq!(ask.tool, tool);
    let t = all.iter().find_map(|e| if let EventBody::TokensUsed { tokens } = e { Some(tokens) } else { None }).unwrap();
    assert_eq!((t.cache_read, t.cache_write, t.context, t.context_size), (Some(46938), Some(8420), Some(27795), Some(1_000_000)));
}

/// What was shown live has the same block id as the finished block, and is the same text.
#[test]
fn live_pieces_become_the_saved_block() {
    for name in ["approve", "resume-deny", "stop"] {
        let out = outs(name);
        for e in events(&out) {
            let EventBody::Text { block, text } = e else { continue };
            let live: String = out.iter().filter_map(|o| if let Out::Live(Live::Text { block: b, piece }) = o && *b == block { Some(piece.as_str()) } else { None }).collect();
            assert_eq!(live, text, "{name}");
        }
    }
}

#[test]
fn a_no_lets_claude_go_on() {
    let out = outs("resume-deny");
    assert_eq!(short(&out), ["turn", "ready InTurn", "message TakenUp", "session", "Model(\"claude-haiku-5-5\")", "~tool", "tool Bash", "limits five_hour=25 week=25", "asked Run a command", "answered deny", "tool ok=false",
        "~text", "text I couldn\\'t r", "tokens 55416/250", "end Finished", "message Answered", "ready ForTurn",
        "turn", "ready InTurn", "message TakenUp", "~text", "text No. You decl", "tokens 27975/39", "end Finished", "message Answered", "ready ForTurn"]);
}

#[test]
fn a_stopped_turn_keeps_its_text_and_its_tokens() {
    let out = outs("stop");
    assert_eq!(short(&out), ["turn", "ready InTurn", "message TakenUp", "session", "Model(\"claude-haiku-5-5\")", "~text", "text 1\\n2\\n3\\n4\\n5\\n6\\n", "tokens 27552/423", "end Stopped", "message Answered", "ready ForTurn", "limits five_hour=25 week=25 week, Fable=25"]);
}

#[test]
fn a_crash_closes_what_was_open() {
    for name in ["crash", "crash-first-turn"] {
        let mut p = Claude::new(spec());
        let before = short(&play(&mut p, &recording(name)));
        assert_eq!(before.last().unwrap(), "asked Run a command", "{name}");
        assert_eq!(short(&p.on_record(0, &DIED)), ["gone", "tool ok=false", "end CutOff", "ready No"], "{name}");
        assert!(p.on_record(0, &DIED).is_empty(), "only once");
    }
}

#[test]
fn a_crash_in_the_middle_of_a_text_keeps_what_was_shown() {
    let all = recording("stop");
    let cut = all.iter().position(|s| matches!(s, Said::In { line, .. } if line.contains("\"text\":\"\\n2\\n3\\n4\\n5\""))).unwrap();
    let mut p = Claude::new(spec());
    play(&mut p, &all[..=cut]);
    let out = p.on_lost();
    assert_eq!(short(&out), ["text 1\\n2\\n3\\n4\\n5", "end CutOff", "ready No"]);
}
