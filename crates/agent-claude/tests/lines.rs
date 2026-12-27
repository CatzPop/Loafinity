//! What the recordings don't show, with lines made up after the types of Anthropic's Agent SDK and Claude's history files.

mod common;
use common::*;
use loaf_agent_claude::Claude;
use loaf_core::{event::*, ids::*, keeper::Said, plugin::*};
use serde_json::{Value, json};

fn cmd() -> CommandId { "00000000-0000-4000-9000-0000000000c1".parse().unwrap() }
fn started(id: &str) -> Value { json!({ "type": "command_lifecycle", "command_uuid": id, "state": "started" }) }
fn in_turn() -> Claude { let mut p = Claude::new(spec()); tell(&mut p, &message(M1, "hi")); hear(&mut p, started(M1)); p }
fn may_i(id: &str, tool: &str, input: Value) -> Value { json!({ "type": "control_request", "request_id": id, "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input, "tool_use_id": "t1",
    "permission_suggestions": [{ "type": "setMode", "mode": "acceptEdits", "destination": "session" }] } }) }
fn ask_id(out: &[Out]) -> AskId { out.iter().find_map(|o| if let Out::Event(EventBody::Asked { ask }) = o { Some(ask.id.clone()) } else { None }).unwrap() }
fn result(more: Value) -> Value { let mut v = json!({ "type": "result", "subtype": "success", "is_error": false, "result": "ok" }); v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone()); v }
fn background(tasks: Value) -> Value { json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks }) }
fn answer(ask: &AskId, answer: Answer) -> ToAgent { ToAgent::Answer { ask: ask.clone(), answer } }
fn choice(id: &str, reason: Option<&str>) -> Answer { Answer::Choice { id: id.into(), reason: reason.map(Into::into) } }

#[test]
fn starts_new_and_resumed() {
    let mut s = spec();
    (s.agent.args, s.effort, s.permissions, s.folders) = (vec!["--mine".into()], Some("low".into()), Permissions::EditsOk, vec!["C:/a".into(), "C:/b".into()]);
    let args = Claude::new(s.clone()).launch().args.join(" ");
    assert!(args.starts_with("--mine -p ") && args.contains("--permission-mode acceptEdits --session-id new-one --model haiku --effort low") && args.ends_with("--add-dir C:/a --add-dir C:/b"), "{args}");
    s.resume = Some("old-one".into());
    let p = Claude::new(s);
    let args = p.launch().args.join(" ");
    assert!(args.contains("--resume old-one") && !args.contains("--session-id"), "{args}");
    assert_eq!(p.history(), HistoryWay::File { under: std::path::Path::new("C:/home").join(".claude").join("projects"), name: "old-one.jsonl".into() });
}

#[test]
fn the_same_wish_is_the_same_line() {
    let p = in_turn();
    for what in [message(M2, "x"), ToAgent::Stop { command: cmd() }, ToAgent::AskLimits { command: cmd() }] { assert_eq!(p.compose(&what), p.compose(&what)); }
    let with = ToAgent::Message { message: M2.parse().unwrap(), text: "look".into(), images: vec![ImageData { mime: "image/png".into(), base64: "AAAA".into() }], paths: vec!["C:/a.txt".into()], now: true };
    let v: Value = serde_json::from_str(&p.compose(&with).unwrap()[0].line).unwrap();
    assert_eq!((&v["uuid"], &v["priority"], &v["message"]["content"][0]["source"]["data"], &v["message"]["content"][1]["text"]), (&json!(M2), &json!("now"), &json!("AAAA"), &json!("look\nC:/a.txt")));
}

#[test]
fn answers_reach_claude_and_come_back_from_the_log() {
    for (given, behavior, said) in [(choice("allow", None), "allow", Value::Null), (choice("always", None), "allow", Value::Null), (choice("deny", None), "deny", json!("The user said no.")),
        (choice("deny", Some("use git")), "deny", json!("The user said no: use git")), (Answer::Skipped, "deny", json!("The user closed this without an answer."))] {
        let mut p = in_turn();
        let ask = ask_id(&hear(&mut p, may_i("r1", "Write", json!({ "file_path": "C:/a.txt", "content": "x" }))));
        let (line, out) = tell(&mut p, &answer(&ask, given.clone()));
        let r = &line["response"]["response"];
        assert_eq!((&r["behavior"], &r["message"], r["updatedPermissions"].is_array()), (&json!(behavior), &said, given == choice("always", None)));
        assert_eq!(out, [Out::Event(EventBody::AskAnswered { ask: ask.clone(), answer: given })]);
        assert_eq!(p.compose(&answer(&ask, choice("allow", None))), Err(Refused::NoSuchAsk(ask.clone())), "answered once");
        assert!(hear(&mut p, line).is_empty(), "Claude repeats our answer");
    }
}

#[test]
fn questions_with_several_and_own_answers() {
    let q = |text: &str, several: bool| json!({ "question": text, "header": "h", "multiSelect": several, "options": [{ "label": "Red", "description": "warm" }, { "label": "Red, dark", "description": "" }, { "label": "Blue", "description": "" }] });
    let mut p = in_turn();
    let out = hear(&mut p, may_i("r1", "AskUserQuestion", json!({ "questions": [q("Which?", false), q("Which ones?", true), q("Else?", false)] })));
    let pick = |question: &str, options: &[&str], text: Option<&str>| QuestionAnswer { question: question.into(), options: options.iter().map(|o| o.to_string()).collect(), text: text.map(Into::into) };
    let given = Answer::Questions { answers: vec![pick("Which?", &["Red, dark"], None), pick("Which ones?", &["Red", "Blue"], Some("and green")), pick("Else?", &[], Some("no"))] };
    let ask = ask_id(&out);
    assert_eq!(p.compose(&answer(&ask, choice("allow", None))), Err(Refused::CannotDo));
    let (line, out) = tell(&mut p, &answer(&ask, given.clone()));
    assert_eq!(line["response"]["response"]["updatedInput"]["answers"], json!({ "Which?": "Red, dark", "Which ones?": "Red, Blue, and green", "Else?": "no" }));
    assert_eq!(out, [Out::Event(EventBody::AskAnswered { ask, answer: given })]);
}

#[test]
fn a_stop_ends_the_questions_of_the_turn_but_not_of_a_helper_in_the_background() {
    let mut p = in_turn();
    hear(&mut p, background(json!([{ "task_id": "h1", "description": "Look around" }, { "task_id": "w", "description": "watch", "ambient": true }])));
    hear(&mut p, may_i("r1", "Bash", json!({ "command": "ls" })));
    let mut of_helper = may_i("r2", "Bash", json!({ "command": "ls" }));
    of_helper["request"]["agent_id"] = json!("h1");
    let stays = ask_id(&hear(&mut p, of_helper));
    assert_eq!(short(&tell(&mut p, &ToAgent::Stop { command: cmd() }).1), ["gone"], "whoever is told that it stops would still see the question");
    assert_eq!(short(&hear(&mut p, result(json!({ "subtype": "error_during_execution", "is_error": true })))), ["end Stopped Waiting(\"Look around\")", "message Answered", "ready ForTurn"]);
    assert!(p.compose(&answer(&stays, choice("allow", None))).is_ok());
    assert_eq!(short(&hear(&mut p, json!({ "type": "control_cancel_request", "request_id": "r2" }))), ["gone"]);
}

#[test]
fn work_in_the_background_is_a_wait() {
    let mut p = in_turn();
    hear(&mut p, background(json!([{ "task_id": "b", "description": "Build it" }])));
    assert_eq!(short(&hear(&mut p, result(json!({}))))[0], "end Finished Waiting(\"Build it\")");
    assert_eq!(short(&hear(&mut p, background(json!([])))), ["end Finished"]);
    assert!(hear(&mut p, background(json!([]))).is_empty());
}

#[test]
fn work_in_the_background_goes_on_after_a_stop_or_a_failure() {
    for (reason, how) in [("aborted_tools", "Stopped"), ("api_error", "Failed Other")] {
        let mut p = in_turn();
        hear(&mut p, background(json!([{ "task_id": "b", "description": "Build it" }])));
        assert_eq!(short(&hear(&mut p, result(json!({ "is_error": true, "terminal_reason": reason }))))[0], format!("end {how} Waiting(\"Build it\")"));
        assert_eq!(short(&hear(&mut p, background(json!([])))), [format!("end {how}")]);
    }
}

#[test]
fn a_turn_cut_short_closes_its_tools_and_keeps_the_text() {
    let tool = |id: &str, parent: Value| json!({ "type": "assistant", "parent_tool_use_id": parent, "message": { "id": "m", "content": [{ "type": "tool_use", "id": id, "name": "Bash", "input": {} }] } });
    let task = |id: &str, tool: &str| json!({ "type": "system", "subtype": "task_started", "task_id": id, "tool_use_id": tool, "description": "x" });
    for reason in ["aborted_tools", "api_error"] {
        let mut p = in_turn();
        for v in [task("h1", "a1"), tool("a1", Value::Null), tool("in-front", json!("a1")), task("h2", "a2"), background(json!([{ "task_id": "h2", "description": "Look" }])), tool("behind", json!("a2")),
            json!({ "type": "stream_event", "event": { "type": "message_start", "message": { "id": "n" } } }), json!({ "type": "stream_event", "event": { "type": "content_block_start", "index": 0, "content_block": { "type": "text", "text": "" } } }),
            json!({ "type": "stream_event", "event": { "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Half an" } } })] { hear(&mut p, v); }
        let out = hear(&mut p, result(json!({ "is_error": true, "terminal_reason": reason })));
        let ended: Vec<&str> = out.iter().filter_map(|o| if let Out::Event(EventBody::ToolEnded { tool, .. }) = o { Some(tool.0.as_str()) } else { None }).collect();
        assert_eq!((short(&out)[0].as_str(), ended), ("text Half an", vec!["a1", "in-front"]), "{reason}");
        assert!(p.on_lost().iter().any(|o| matches!(o, Out::Event(EventBody::ToolEnded { tool, .. }) if tool.0 == "behind")));
    }
}

/// Only the outer helper stands in the list of work in the background.
#[test]
fn a_helper_of_a_helper_in_the_background_goes_on_too() {
    let task = |id: &str, tool: &str, parent: Value| json!({ "type": "system", "subtype": "task_started", "task_id": id, "tool_use_id": tool, "parent_task_id": parent, "description": "x" });
    for known in [true, false] {
        let mut p = in_turn();
        hear(&mut p, task("h1", "a1", Value::Null));
        hear(&mut p, background(json!([{ "task_id": "h1", "description": "Look" }])));
        if known { hear(&mut p, task("h2", "a2", json!("h1"))); }
        hear(&mut p, json!({ "type": "assistant", "parent_tool_use_id": "a2", "message": { "id": "m", "content": [{ "type": "tool_use", "id": "t", "name": "Bash", "input": {} }] } }));
        let mut v = may_i("r2", "Bash", json!({ "command": "ls" }));
        v["request"]["agent_id"] = json!("h2");
        let ask = ask_id(&hear(&mut p, v));
        assert_eq!(short(&hear(&mut p, result(json!({ "is_error": true })))), ["end Failed Other Waiting(\"Look\")", "message Answered", "ready ForTurn"], "{known}");
        assert!(p.compose(&answer(&ask, choice("allow", None))).is_ok());
    }
}

#[test]
fn a_stop_that_hit_nothing_does_not_hide_a_later_failure() {
    let mut p = Claude::new(spec());
    tell(&mut p, &message(M1, "hi"));
    let (stop, _) = tell(&mut p, &ToAgent::Stop { command: cmd() });
    hear(&mut p, json!({ "type": "control_response", "response": { "subtype": "success", "request_id": stop["request_id"], "response": {} } }));
    hear(&mut p, started(M1));
    assert_eq!(short(&hear(&mut p, result(json!({ "is_error": true, "api_error_status": 429 }))))[0], "end Failed Limit");
}

#[test]
fn failures_say_why() {
    for (error, status, why) in [("rate_limit", 429, "Limit"), ("authentication_failed", 401, "SignIn"), ("server_error", 500, "Other")] {
        let mut p = in_turn();
        assert_eq!(short(&hear(&mut p, json!({ "type": "assistant", "error": error, "message": { "id": "e", "content": [{ "type": "text", "text": "Sorry" }] } }))), ["text Sorry"]);
        let out = hear(&mut p, result(json!({ "is_error": true, "result": "Sorry", "api_error_status": status })));
        assert_eq!(short(&out)[0], format!("end Failed {why}"));
    }
}

#[test]
fn a_full_chat_is_not_a_reached_limit() {
    for (reason, why) in [("blocking_limit", "Other"), ("five_hour_line_reached", "Limit")] { assert_eq!(short(&hear(&mut in_turn(), result(json!({ "is_error": true, "terminal_reason": reason }))))[0], format!("end Failed {why}")); }
}

#[test]
fn settings_change_when_claude_says_so() {
    let mut p = Claude::new(spec());
    for (setting, asked) in [(Setting::Model("opus".into()), json!({ "subtype": "set_model", "model": "opus" })), (Setting::Permissions(Permissions::PlanOnly), json!({ "subtype": "set_permission_mode", "mode": "plan" })),
        (Setting::Effort("max".into()), json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": "max" } }))] {
        let (line, out) = tell(&mut p, &ToAgent::Set { command: cmd(), setting: setting.clone() });
        assert!(out.is_empty() && line["request"] == asked);
        assert_eq!(hear(&mut p, json!({ "type": "control_response", "response": { "subtype": "success", "request_id": line["request_id"], "response": {} } })), [Out::Event(EventBody::SettingChanged { setting })]);
    }
    let (line, _) = tell(&mut p, &ToAgent::Set { command: cmd(), setting: Setting::Model("none".into()) });
    assert_eq!(short(&hear(&mut p, json!({ "type": "control_response", "response": { "subtype": "error", "request_id": line["request_id"], "error": "no such model" } }))), ["notice Warning"]);
    assert_eq!(p.compose(&ToAgent::Set { command: cmd(), setting: Setting::Folders(vec![]) }), Err(Refused::CannotDo));
    assert_eq!(short(&hear(&mut p, json!({ "type": "system", "subtype": "status", "status": null, "permissionMode": "acceptEdits" }))), ["Permissions(EditsOk)"]);
}

#[test]
fn unknown_lines_are_kept_and_unknown_requests_refused() {
    let mut p = Claude::new(spec());
    for line in [r#"{"type":"brand_new","x":1}"#, "not json", r#"{"type":"system","subtype":"brand_new"}"#] {
        assert_eq!(p.on_record(0, &Said::In { line: line.into(), cut: false }), [Out::Event(EventBody::Unknown { line: line.into() })]);
    }
    let out = hear(&mut p, json!({ "type": "control_request", "request_id": "r9", "request": { "subtype": "elicitation" } }));
    assert_eq!(short(&out), ["send refuse:r9", "unknown"]);
    assert_eq!(short(&p.on_record(0, &Said::In { line: "{\"type\":\"us".into(), cut: true })), ["unknown", "notice Warning"]);
}

#[test]
fn a_helpers_words_stay_out_but_its_tools_show() {
    let mut p = in_turn();
    let said = |b: Value| json!({ "type": "assistant", "parent_tool_use_id": "t0", "message": { "id": "m", "content": [b] } });
    assert!(hear(&mut p, said(json!({ "type": "text", "text": "for Claude" }))).is_empty());
    assert_eq!(short(&hear(&mut p, said(json!({ "type": "tool_use", "id": "t5", "name": "Read", "input": { "file_path": "a" } })))), ["tool Read"]);
}

#[test]
fn an_edit_tells_which_file_and_what() {
    let mut p = in_turn();
    let out = hear(&mut p, json!({ "type": "user", "message": { "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": [{ "type": "text", "text": "Done" }] }] },
        "tool_use_result": { "filePath": "C:/a.txt", "structuredPatch": [{ "oldStart": 1, "oldLines": 1, "newStart": 1, "newLines": 1, "lines": ["-a", "+b"] }] } }));
    assert_eq!(out, [Out::Event(EventBody::ToolEnded { tool: "t1".into(), ok: true, output: "Done".into(), files: vec![FileChange { path: "C:/a.txt".into(), diff: Some("@@ -1,1 +1,1 @@\n-a\n+b\n".into()) }] })]);
}

#[test]
fn a_message_claude_dropped_unread_is_for_the_user_to_decide() {
    let mut p = in_turn();
    tell(&mut p, &message(M2, "more"));
    assert_eq!(short(&hear(&mut p, json!({ "type": "command_lifecycle", "command_uuid": M2, "state": "cancelled" }))), ["message Unclear"]);
    // A command Claude Code does by itself gives no result.
    assert_eq!(short(&hear(&mut p, json!({ "type": "command_lifecycle", "command_uuid": M1, "state": "completed", "idle": true }))), ["end Finished", "message Answered", "ready ForTurn"]);
}

/// Claude repeats a message before its part of a turn begins, or after.
#[test]
fn a_message_claude_repeated_and_dropped_is_for_the_user_to_decide_too() {
    let repeated = json!({ "type": "user", "uuid": M2, "isReplay": true, "message": { "role": "user", "content": "more" } });
    let cancelled = json!({ "type": "command_lifecycle", "command_uuid": M2, "state": "cancelled" });
    for turn in [false, true] {
        let mut p = if turn { in_turn() } else { Claude::new(spec()) };
        let first = tell(&mut p, &message(M2, "more")).0;
        assert_eq!(short(&hear(&mut p, repeated.clone())), ["message TakenUp"]);
        assert_eq!(short(&hear(&mut p, cancelled.clone())), ["message Unclear"], "in a turn: {turn}");
        assert!(hear(&mut p, cancelled.clone()).is_empty());
        let again = p.compose(&message(M2, "more")).unwrap().remove(0);
        assert_eq!((again.id.0, again.line), (format!("message:{M2}:again1"), first.to_string()));
    }
    // Its part had begun: it ends with the turn.
    for begun_first in [false, true] {
        let mut p = in_turn();
        tell(&mut p, &message(M2, "more"));
        for v in if begun_first { [started(M2), repeated.clone()] } else { [repeated.clone(), started(M2)] } { hear(&mut p, v); }
        assert!(hear(&mut p, cancelled.clone()).is_empty());
        assert_eq!(short(&hear(&mut p, result(json!({ "is_error": true, "terminal_reason": "aborted_streaming" })))), ["end Stopped", "message Answered", "message Answered", "ready ForTurn"]);
    }
}

#[test]
fn a_question_comes_back_when_claude_refuses_the_stop() {
    let mut p = in_turn();
    let ask = ask_id(&hear(&mut p, may_i("r1", "Bash", json!({ "command": "ls" }))));
    let (stop, out) = tell(&mut p, &ToAgent::Stop { command: cmd() });
    assert_eq!(out, [Out::Event(EventBody::AskGone { ask: ask.clone() })]);
    assert_eq!(p.compose(&answer(&ask, choice("allow", None))), Err(Refused::NoSuchAsk(ask.clone())));
    let out = hear(&mut p, json!({ "type": "control_response", "response": { "subtype": "error", "request_id": stop["request_id"], "error": "no" } }));
    assert_eq!((short(&out), ask_id(&out)), (vec!["notice Warning".into(), "asked Run a command".into()], ask.clone()));
    assert!(p.compose(&answer(&ask, choice("allow", None))).is_ok());
}

/// The answer had to wait for a full disk, and the stop went past it.
#[test]
fn an_answer_behind_the_stop_counts_when_claude_refuses_the_stop() {
    let mut p = in_turn();
    let ask = ask_id(&hear(&mut p, may_i("r1", "Bash", json!({ "command": "ls" }))));
    let line = p.compose(&answer(&ask, choice("allow", None))).unwrap().remove(0);
    let stop = tell(&mut p, &ToAgent::Stop { command: cmd() }).0;
    assert_eq!(short(&p.on_record(0, &Said::Out { id: line.id, line: line.line })), ["answered allow"]);
    assert_eq!(short(&hear(&mut p, json!({ "type": "control_response", "response": { "subtype": "error", "request_id": stop["request_id"], "error": "no" } }))), ["notice Warning"], "it is asked again, and no answer would arrive");
}

/// The keeper ignores a line id it has passed on, so a message that goes again needs another one: the same one each time it is asked for.
#[test]
fn a_dropped_message_can_go_again_in_the_same_run() {
    let mut p = in_turn();
    let mut ids = vec![];
    for _ in 0..3 {
        let line = p.compose(&message(M2, "more")).unwrap().remove(0);
        tell(&mut p, &message(M2, "more"));
        assert_eq!(p.compose(&message(M2, "more")).unwrap()[0].id, line.id, "on its way, it stays the same line");
        ids.push(line.id.0);
        hear(&mut p, json!({ "type": "command_lifecycle", "command_uuid": M2, "state": "cancelled" }));
    }
    assert_eq!(ids, [format!("message:{M2}"), format!("message:{M2}:again1"), format!("message:{M2}:again2")]);
}

#[test]
fn tokens_without_the_newest_field() {
    let used = |input: u64, output: u64| json!({ "modelUsage": { "haiku": { "inputTokens": input, "outputTokens": output, "cacheReadInputTokens": 0, "cacheCreationInputTokens": 0 } }, "usage": { "input_tokens": 1, "output_tokens": 2 } });
    let tokens = |p: &mut Claude, v| short(&hear(p, result(v)))[0].clone();
    let mut p = Claude::new(spec());
    assert_eq!((tokens(&mut p, used(10, 5)), tokens(&mut p, used(15, 7))), ("tokens 10/5".into(), "tokens 5/2".into()));
    let mut p = Claude::new(RunSpec { resume: Some("old-one".into()), ..spec() });
    assert_eq!((tokens(&mut p, used(1000, 500)), tokens(&mut p, used(1015, 507))), ("tokens 1/2".into(), "tokens 15/7".into()), "the totals of a resumed chat may hold older turns");
}

#[test]
fn did_it_arrive() {
    let p = Claude::new(spec());
    let id: MessageId = M1.parse().unwrap();
    let user = |u: &str| json!({ "type": "user", "promptSource": "sdk", "uuid": u, "message": { "role": "user", "content": format!("about {M1}") } }).to_string();
    let queue = |op: &str| json!({ "type": "queue-operation", "operation": op, "content": "hi" }).to_string();
    let joined = json!({ "type": "attachment", "uuid": M2, "attachment": { "type": "queued_command", "prompt": "hi", "source_uuid": M1 } }).to_string();
    let removed = |u: &str| json!({ "type": "queue-operation", "operation": "remove", "reason": "absorbed_mid_turn", "commandUuid": u }).to_string();
    for (lines, want) in [(vec![queue("enqueue"), queue("dequeue"), user(M1)], Arrived::Yes), (vec![user(M2), joined], Arrived::Yes), (vec![user(M2)], Arrived::No), (vec![user(M2), queue("enqueue"), queue("remove")], Arrived::CannotTell), (vec![queue("enqueue"), queue("remove"), user(M2)], Arrived::No),
        (vec![queue("enqueue"), queue("enqueue"), queue("dequeue"), queue("dequeue"), user(M2)], Arrived::CannotTell), (vec![queue("enqueue"), queue("dequeue"), json!({ "type": "user", "uuid": M2 }).to_string()], Arrived::CannotTell),
        (vec![user(M2), queue("enqueue"), queue("dequeue"), json!({ "type": "assistant" }).to_string()], Arrived::CannotTell),
        (vec![queue("enqueue"), removed(M2)], Arrived::No), (vec![queue("enqueue"), removed(M1)], Arrived::Yes), (vec![user(M2), queue("enqueue"), queue("dequeue")], Arrived::CannotTell),
        (vec![user(M2), queue("enqueue")], Arrived::CannotTell), (vec![user(M2), "{\"type\":\"us".into()], Arrived::CannotTell), (vec![], Arrived::CannotTell)] {
        assert_eq!(p.arrived(&lines.join("\n"), id), want, "{lines:?}");
    }
}

/// 1_800_000_000_000 is 2027-01-15T08:00:00Z.
#[test]
fn what_an_earlier_run_left_in_line_is_no_doubt() {
    let queue = |op: &str, at: &str| json!({ "type": "queue-operation", "operation": op, "timestamp": format!("2027-01-15T{at}Z") }).to_string();
    let user = json!({ "type": "user", "promptSource": "sdk", "uuid": M2 }).to_string();
    let run = |started_at: u64, sent_at: u64| {
        let mut p = Claude::new(spec());
        p.on_record(started_at, &Said::Started { pid: 1 });
        let l = p.compose(&message(M1, "hi")).unwrap().remove(0);
        p.on_record(sent_at, &Said::Out { id: l.id, line: l.line });
        p
    };
    let (id, start): (MessageId, u64) = (M1.parse().unwrap(), 1_800_000_000_000);
    let old = [queue("enqueue", "07:59:00.000"), queue("enqueue", "08:00:01.000"), queue("dequeue", "08:00:01.100"), user.clone()].join("\n");
    assert_eq!(run(start, start + 5000).arrived(&old, id), Arrived::No);
    assert_eq!(run(start, start - 5000).arrived(&old, id), Arrived::CannotTell, "the clock was set back, so times say nothing");
    assert_eq!(Claude::new(spec()).arrived(&old, id), Arrived::CannotTell, "a plug-in that never sent it");
    let new = [old, queue("enqueue", "08:00:05.900")].join("\n");
    assert_eq!(run(start, start + 5000).arrived(&new, id), Arrived::CannotTell);
    assert_eq!(run(start + 500, start + 600).arrived(&queue("enqueue", "08:00:00.700"), id), Arrived::CannotTell, "the same second");
}

#[test]
fn the_history_folder_can_be_elsewhere() {
    let mut s = spec();
    s.agent.env.0.insert("Claude_Config_Dir".into(), "D:/claude".into());
    assert_eq!(Claude::new(s).history(), HistoryWay::File { under: std::path::Path::new("D:/claude").join("projects"), name: "new-one.jsonl".into() });
}

#[test]
fn a_key_is_told_when_a_turn_begins_and_every_time_it_changes() {
    let mut p = Claude::new(spec());
    let init = |key: &str| json!({ "type": "system", "subtype": "init", "session_id": "new-one", "apiKeySource": key });
    let told = |out: Vec<Out>| out.into_iter().find_map(|o| if let Out::Abilities(a) = o { Some((a.by_key, a.models.iter().all(|m| m.costs_extra))) } else { None });
    // Before Claude has said what it can do, this would pass for all of it.
    assert_eq!(told(hear(&mut p, init("ANTHROPIC_API_KEY"))), None);
    for l in p.opening() { p.on_record(0, &Said::Out { id: l.id, line: l.line }); }
    let hello = json!({ "type": "control_response", "response": { "subtype": "success", "request_id": "init", "response": { "models": [{ "value": "haiku" }] } } });
    assert_eq!(told(hear(&mut p, hello)), Some((Some(true), true)));
    for (key, is) in [("ANTHROPIC_API_KEY", None), ("none", Some((Some(false), false))), ("oauth", None), ("user", Some((Some(true), true)))] { assert_eq!(told(hear(&mut p, init(key))), is, "{key}"); }
}
