//! Real chats with Grok Build of 2026-12-26, cleaned by `clean.py`, played to the plug-in.

mod common;
use common::*;
use loaf_core::{event::*, plugin::*, status::*};

const ALL: [&str; 5] = ["approve_and_queue", "killed_while_asking", "load_and_deny", "stop_and_send_now", "signed_out"];

#[test]
fn an_approved_command_and_a_message_in_line() {
    let outs = play(&mut plugin(), &recording("approve_and_queue"));
    let e = events(&outs);
    assert_eq!(kinds(&e), [
        "session_known", "setting:model", "setting:effort", "setting:permissions", "setting:effort",
        "turn_started", "taken_up", "thinking", "text", "tool_started", "asked", "title_changed", "ask_answered", "tool_ended", "thinking", "text", "tokens_used", "turn_ended:finished", "answered",
        "turn_started", "taken_up", "thinking", "text", "tokens_used", "turn_ended:finished", "answered",
        "unknown", "unknown", "limits_seen", "unknown", "unknown",
    ]);
    let texts: Vec<_> = e.iter().filter_map(|e| if let EventBody::Text { text, .. } = e { Some(text.as_str()) } else { None }).collect();
    assert_eq!(texts[1..], ["done", "banana"]);
    let ask = e.iter().find_map(|e| if let EventBody::Asked { ask } = e { Some(ask) } else { None }).unwrap();
    assert_eq!((ask.title.as_str(), ask.details.as_str()), ("Execute `echo hello > made.txt`", "echo hello > made.txt"));
    assert!(ask.id.0.starts_with(&spec().run.to_string()));
    let AskWhat::Approval { options, .. } = &ask.what else { panic!() };
    assert_eq!(options.iter().map(|o| o.what).collect::<Vec<_>>(), [ChoiceKind::AllowAlways, ChoiceKind::AllowOnce, ChoiceKind::DenyOnce, ChoiceKind::DenyAlways]);
    let t = e.iter().find_map(|e| if let EventBody::TokensUsed { tokens } = e { Some(tokens) } else { None }).unwrap();
    assert_eq!((t.input, t.output, t.cache_read, t.thinking, t.context, t.context_size), (Some(40415), Some(116), Some(22656), Some(79), Some(20282), Some(256000)));
    assert!(e.iter().any(|e| matches!(e, EventBody::LimitsSeen { limits } if limits[0].window == "week" && limits[0].used_percent == 12.5)));
    assert!(e.iter().any(|e| matches!(e, EventBody::ToolStarted { name, what: ToolKind::Command, .. } if name == "run_terminal_command")));
    let a = abilities(&outs);
    assert_eq!(a.version.as_deref(), Some("2.0.25"));
    assert_eq!(a.models.iter().map(|m| (m.id.as_str(), m.costs_extra, m.efforts.len())).collect::<Vec<_>>(), [("default", false, 0), ("grok-4.7", false, 4), ("composer-2.5", false, 0), ("claude-opus-5-6", true, a.models[3].efforts.len())]);
    assert_eq!(a.permissions, [Permissions::AskFirst, Permissions::Auto, Permissions::PlanOnly]);
    assert!(a.resume && a.images && a.send_now && a.ask_limits && !a.joins_turn);
    assert_eq!(Status::of(e).state(), ChatState::Done);
}

#[test]
fn the_agent_dies_while_it_asks() {
    let mut p = plugin();
    let mut e = play(&mut p, &recording("killed_while_asking"));
    assert_eq!(Status::of(events(&e)).state(), ChatState::YourTurn);
    e = p.on_lost();
    assert_eq!(kinds(&events(&e)), ["ask_gone", "tool_ended", "turn_ended:cut_off"]);
    assert!(sent(&e).is_empty(), "nobody is there to answer");
}

#[test]
fn a_loaded_chat_is_not_saved_twice_and_a_no_ends_the_turn() {
    let outs = play(&mut plugin(), &recording("load_and_deny"));
    let message = sent_message(&recording("load_and_deny"));
    let history: Vec<_> = outs.iter().filter(|o| matches!(o, Out::HistoryHas(_) | Out::HistoryDone)).cloned().collect();
    assert_eq!(history, [Out::HistoryHas(message), Out::HistoryDone]);
    assert_eq!(kinds(&events(&outs)), [
        "session_known", "setting:model", "setting:effort", "setting:permissions",
        "turn_started", "taken_up", "thinking", "text", "tool_started", "asked", "ask_answered", "tool_ended", "tokens_used", "turn_ended:stopped", "answered",
    ]);
}

#[test]
fn stop_keeps_the_text_and_send_now_breaks_in() {
    let outs = play(&mut plugin(), &recording("stop_and_send_now"));
    let e = events(&outs);
    let turns = &kinds(&e)[5..];
    assert_eq!(turns, [
        "turn_started", "taken_up", "thinking", "text", "turn_ended:stopped", "answered",
        "turn_started", "taken_up", "title_changed", "thinking", "text", "turn_ended:stopped", "answered",
        "turn_started", "taken_up", "thinking", "text", "tokens_used", "turn_ended:finished", "answered",
    ]);
    let EventBody::Text { text, .. } = e.iter().find(|e| matches!(e, EventBody::Text { .. })).unwrap() else { panic!() };
    assert!(text.starts_with("1\n2\n3\n") && text.contains("\n213"), "{text}");
}

#[test]
fn without_a_login_the_user_is_told() {
    let outs = play(&mut plugin(), &recording("signed_out"));
    assert_eq!(kinds(&events(&outs)), ["notice", "turn_ended:failed"]);
    assert!(events(&outs).iter().any(|e| matches!(e, EventBody::TurnEnded { end: TurnEnd::Failed { why: FailWhy::SignIn, .. }, .. })));
    assert!(sent(&outs).is_empty(), "no other way of signing in: it would open a browser");
}

#[test]
fn the_same_recording_gives_the_same() {
    for name in ALL { assert_eq!(play(&mut plugin(), &recording(name)), play(&mut plugin(), &recording(name)), "{name}"); }
}

/// Ended at any line, an agent leaves nothing open.
#[test]
fn a_crash_at_any_line_closes_everything() {
    for name in ALL {
        let all = recording(name);
        for n in 0..all.len() {
            let mut p = plugin();
            let mut outs = play(&mut p, &all[..n]);
            outs.extend(p.on_lost());
            let s = Status::of(events(&outs));
            assert!(!s.in_turn() && s.open_asks().next().is_none(), "{name} line {n}");
            let count = |k: &str| kinds(&events(&outs)).iter().filter(|x| *x == k).count();
            assert_eq!(count("tool_started"), count("tool_ended"), "{name} line {n}");
        }
    }
}

#[test]
fn nothing_real_is_in_them() {
    for name in ALL {
        let t = std::fs::read_to_string(format!("{}/tests/recordings/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap().to_lowercase();
        for bad in ["hostname", "agentid", "instanceid", "users\\", "f:\\", "loafinity", "@"] { assert!(!t.contains(bad), "{name} has {bad}"); }
        assert!(t.split(|c: char| !c.is_ascii_hexdigit() && c != '-').filter(|w| w.len() == 36 && w.matches('-').count() == 4).all(|w| w.starts_with("00000000-")), "{name}");
    }
}
