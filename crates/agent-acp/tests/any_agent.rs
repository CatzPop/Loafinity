//! An agent that is not Grok, played by hand from the ACP version 1 docs.

mod common;
use common::*;
use loaf_core::{event::*, ids::*, keeper::Said, plugin::*};
use serde_json::{Value, json};

fn started(spec: RunSpec, can: Value, session: Value) -> Chat {
    let mut c = Chat::new(spec);
    assert_eq!(c.last()["params"]["clientCapabilities"]["fs"], json!({ "readTextFile": false, "writeTextFile": false }));
    c.reply(json!({ "protocolVersion": 1, "agentCapabilities": can, "agentInfo": { "name": "x", "version": "7" } }));
    c.reply(session);
    c
}
fn plain() -> Chat { started(spec(), json!({}), json!({ "sessionId": "s1" })) }
fn message() -> (MessageId, ToAgent) { let m = MessageId::new(); (m, ToAgent::Message { message: m, text: "hi".into(), images: vec![], paths: vec![], now: false }) }
fn ask_line(id: Value) -> Value {
    json!({ "id": id, "method": "session/request_permission", "params": { "sessionId": "s1", "toolCall": { "toolCallId": "t1", "title": "Edit a.txt", "kind": "edit", "content": [{ "type": "diff", "path": "a.txt", "oldText": "one\ntwo\nthree", "newText": "one\n2\nthree" }] }, "options": [{ "optionId": "y", "name": "Yes", "kind": "allow_once" }, { "optionId": "n", "name": "No", "kind": "reject_once" }] } })
}
fn asked(outs: &[Out]) -> Ask { events(outs).iter().find_map(|e| if let EventBody::Asked { ask } = e { Some(ask.clone()) } else { None }).unwrap() }

#[test]
fn a_whole_turn() {
    let mut c = plain();
    assert_eq!(c.outs.last(), Some(&Out::Ready(Readiness::ForTurn)));
    let (m, line) = message();
    assert_eq!(c.tell(&line), [Out::Ready(Readiness::No)]);
    assert!(c.last()["params"]["_meta"].is_null(), "Grok's extras are for Grok");
    assert!(matches!(c.p.compose(&message().1), Err(Refused::NotNow(_))));
    let now = ToAgent::Message { message: m, text: String::new(), images: vec![], paths: vec![], now: true };
    assert_eq!(c.p.compose(&now), Err(Refused::CannotDo));
    c.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "a" } }));
    let ask = asked(&c.say(ask_line(json!(5))));
    assert_eq!(ask.details, "a.txt\n@@ -2,1 +2,1 @@\n-two\n+2");
    c.tell(&ToAgent::Answer { ask: ask.id.clone(), answer: Answer::Choice { id: "y".into(), reason: None } });
    assert_eq!(c.last()["id"], 5);
    assert!(matches!(c.p.compose(&ToAgent::Answer { ask: ask.id, answer: Answer::Skipped }), Err(Refused::NoSuchAsk(_))));
    c.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
    c.update(json!({ "sessionUpdate": "usage_update", "used": 5, "size": 100 }));
    let id = format!("message-{m}");
    c.say(json!({ "id": id, "result": { "stopReason": "end_turn", "usage": { "inputTokens": 9, "outputTokens": 3, "thoughtTokens": 1 } } }));
    let e = events(&c.outs);
    assert_eq!(kinds(&e), ["session_known", "turn_started", "taken_up", "text", "tool_started", "asked", "ask_answered", "tool_ended", "tokens_used", "turn_ended:finished", "answered"]);
    assert!(e.iter().any(|e| matches!(e, EventBody::ToolEnded { ok: true, files, .. } if files.len() == 1)));
    assert!(e.iter().any(|e| matches!(e, EventBody::TokensUsed { tokens } if tokens.thinking == Some(1) && tokens.context == Some(5) && tokens.cache_read.is_none())));
    assert_eq!(play(&mut plugin(), &c.log).iter().filter(|o| !matches!(o, Out::Send(_))).collect::<Vec<_>>(), c.outs.iter().filter(|o| !matches!(o, Out::Send(_))).collect::<Vec<_>>());
}

#[test]
fn a_stop_answers_open_questions_as_cancelled_also_late_ones() {
    let mut c = plain();
    let (m, line) = message();
    c.tell(&line);
    let ask = asked(&c.say(ask_line(json!("q")))).id;
    let outs = c.tell(&ToAgent::Stop { command: CommandId::new() });
    assert!(outs.contains(&Out::Event(EventBody::AskGone { ask: ask.clone() })));
    assert_eq!(sent(&outs)[0].id.0, format!("answer-{ask}"));
    assert_eq!(c.last(), json!({ "jsonrpc": "2.0", "id": "q", "result": { "outcome": { "outcome": "cancelled" } } }));
    let late = c.say(ask_line(json!("late")));
    assert!(!kinds(&events(&late)).contains(&"asked".into()));
    assert_eq!(c.last()["id"], "late");
    // Some agents end a stopped turn with an error.
    let end = c.say(json!({ "id": format!("message-{m}"), "error": { "code": -32603, "message": "aborted" } }));
    assert_eq!(kinds(&events(&end)), ["tool_ended", "turn_ended:stopped", "answered"]);
    assert_eq!(end.last(), Some(&Out::Ready(Readiness::ForTurn)));
}

#[test]
fn a_form_is_a_question() {
    let mut c = plain();
    c.tell(&message().1);
    let schema = json!({ "type": "object", "required": ["how"], "properties": { "how": { "type": "string", "title": "How?", "enum": ["slow", "fast"] }, "many": { "type": "integer" } } });
    let ask = asked(&c.say(json!({ "id": 1, "method": "elicitation/create", "params": { "sessionId": "s1", "mode": "form", "message": "Tell me", "requestedSchema": schema } })));
    let AskWhat::Questions { questions } = &ask.what else { panic!() };
    assert_eq!((questions[0].text.as_str(), questions[0].options.len(), questions[1].own_text), ("How?", 2, true));
    let answer = |how: &str, many: &str| Answer::Questions { answers: vec![QuestionAnswer { question: "how".into(), options: vec![how.into()], text: None }, QuestionAnswer { question: "many".into(), options: vec![], text: Some(many.into()) }] };
    assert!(matches!(c.p.compose(&ToAgent::Answer { ask: ask.id.clone(), answer: answer("fast", "x") }), Err(Refused::NotNow(_))));
    let outs = c.tell(&ToAgent::Answer { ask: ask.id.clone(), answer: answer("fast", "3") });
    assert_eq!(c.last()["result"], json!({ "action": "accept", "content": { "how": "fast", "many": 3 } }));
    assert_eq!(outs, [Out::Event(EventBody::AskAnswered { ask: ask.id, answer: answer("fast", "3") })]);
}

#[test]
fn unknown_lines_are_kept_and_unknown_requests_refused() {
    let mut c = plain();
    for line in ["not json", r#"{"method":"new/thing","params":{}}"#, r#"{"method":"session/update","params":{"sessionId":"s1","update":{"sessionUpdate":"new"}}}"#] {
        assert_eq!(c.record(Said::In { line: line.into(), cut: false }), [Out::Event(EventBody::Unknown { line: line.into() })]);
    }
    c.say(json!({ "id": 3, "method": "fs/read_text_file", "params": {} }));
    assert_eq!((&c.last()["id"], &c.last()["error"]["code"]), (&json!(3), &json!(-32601)));
}

#[test]
fn settings_are_made_one_by_one_before_the_first_message() {
    let options = |model: &str, mode: &str| json!([{ "id": "m", "category": "model", "type": "select", "currentValue": model, "options": [{ "group": "g", "name": "G", "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "B" }] }] }, { "id": "p", "category": "mode", "type": "select", "currentValue": mode, "options": [{ "value": "default", "name": "D" }, { "value": "acceptEdits", "name": "E" }] }]);
    let spec = RunSpec { model: Some("b".into()), effort: Some("high".into()), permissions: Permissions::EditsOk, folders: vec!["C:\\more".into()], ..spec() };
    let mut c = started(spec, json!({ "sessionCapabilities": { "additionalDirectories": {} } }), json!({ "sessionId": "s1", "configOptions": options("a", "default") }));
    assert_eq!(c.last()["params"], json!({ "sessionId": "s1", "configId": "m", "value": "b" }));
    assert!(!c.outs.contains(&Out::Ready(Readiness::ForTurn)));
    c.reply(json!({ "configOptions": options("b", "default") }));
    assert_eq!(c.last()["params"]["value"], "acceptEdits");
    c.reply(json!({ "configOptions": options("b", "acceptEdits") }));
    assert_eq!(kinds(&events(&c.outs)), ["session_known", "notice", "setting:model", "setting:permissions"]);
    assert_eq!(abilities(&c.outs).permissions, [Permissions::AskFirst, Permissions::EditsOk]);
    assert_eq!(c.outs.last(), Some(&Out::Ready(Readiness::ForTurn)));
}

#[test]
fn going_on_with_a_chat() {
    let again = || RunSpec { resume: Some("s1".into()), ..spec() };
    // Without a replay where it can; a replay of another agent than Grok proves nothing about our messages.
    let c = started(again(), json!({ "loadSession": true, "sessionCapabilities": { "resume": {} } }), json!({}));
    assert!(c.log.iter().any(|s| matches!(s, Said::Out { line, .. } if line.contains("session/resume"))));
    let mut c = Chat::new(again());
    c.reply(json!({ "protocolVersion": 1, "agentCapabilities": { "loadSession": true } }));
    assert_eq!(c.last()["method"], "session/load");
    assert_eq!(c.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "old" } })), []);
    c.reply(Value::Null);
    assert_eq!(kinds(&events(&c.outs)), ["session_known"]);
    assert!(!c.outs.contains(&Out::HistoryDone));
    assert_eq!(c.p.history(), HistoryWay::None);
    let mut c = Chat::new(again());
    c.reply(json!({ "protocolVersion": 1, "agentCapabilities": {} }));
    assert_eq!(kinds(&events(&c.outs)), ["notice", "turn_ended:failed"]);
}

#[test]
fn signing_in_is_the_users() {
    let mut c = Chat::new(spec());
    c.reply(json!({ "protocolVersion": 1, "agentCapabilities": {}, "authMethods": [{ "id": "browser", "name": "Browser" }] }));
    let id = c.last()["id"].clone();
    let outs = c.say(json!({ "id": id, "error": { "code": -32000, "message": "Authentication required" } }));
    assert!(matches!(events(&outs)[1], EventBody::TurnEnded { end: TurnEnd::Failed { why: FailWhy::SignIn, .. }, .. }));
}

fn chunk(text: &str) -> Value { json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }) }
fn permission(id: i32, session: &str, call: Value) -> Value {
    json!({ "id": id, "method": "session/request_permission", "params": { "sessionId": session, "toolCall": call, "options": [{ "optionId": "y", "name": "Yes", "kind": "allow_once" }, { "optionId": "s", "name": "For this session", "kind": "allow_session" }, { "optionId": "n", "name": "No", "kind": "reject_once" }] } })
}
fn grok(spec: RunSpec, session: Value) -> Chat {
    let mut c = Chat::new(spec);
    c.reply(json!({ "protocolVersion": 1, "agentCapabilities": { "_meta": { "x.ai/x": {} } }, "_meta": { "defaultAuthMethodId": "saved" } }));
    c.reply(json!({}));
    c.reply(session);
    c
}
fn grok_modes(now: &str) -> Value { json!({ "sessionId": "s1", "modes": { "currentModeId": now, "availableModes": [{ "id": "default" }, { "id": "plan" }] } }) }

#[test]
fn an_approval_shows_what_will_run() {
    let mut c = plain();
    c.tell(&message().1);
    c.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute", "status": "in_progress", "rawInput": { "command": "ls" } }));
    let ask = asked(&c.say(permission(1, "s1", json!({ "toolCallId": "t1", "rawInput": { "command": "git", "args": ["push", "--force"], "cwd": "C:\\other" } }))));
    assert_eq!((ask.title.as_str(), ask.details.as_str()), ("Run", "git\nargs: [\"push\",\"--force\"]\ncwd: C:\\other"));
    let AskWhat::Approval { options, .. } = &ask.what else { panic!() };
    assert_eq!(options.iter().map(|o| o.what).collect::<Vec<_>>(), [ChoiceKind::AllowOnce, ChoiceKind::AllowAlways, ChoiceKind::DenyOnce], "a new kind of yes is never a no");
    // A question that repeats nothing is about what was told before.
    assert_eq!(asked(&c.say(permission(2, "s1", json!({ "toolCallId": "t1" })))).details, "ls");
}

#[test]
fn a_late_piece_starts_no_second_tool() {
    let mut c = plain();
    c.tell(&message().1);
    c.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "status": "completed" }));
    for late in [json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": [] }), json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" })] { assert_eq!(c.update(late), []); }
    assert_eq!(kinds(&events(&c.update(chunk("a")))), Vec::<String>::new());
    // Some agents count their tools from 1 in every turn.
    assert_eq!(kinds(&events(&c.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "status": "in_progress" })))), ["text", "tool_started"]);
}

#[test]
fn a_helpers_settings_and_tools_are_its_own() {
    let options = |m: &str| json!([{ "id": "m", "category": "model", "type": "select", "currentValue": m, "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "B" }] }]);
    let mut c = started(spec(), json!({}), json!({ "sessionId": "s1", "configOptions": options("a") }));
    let update = |s: &str| json!({ "method": "session/update", "params": { "sessionId": s, "update": { "sessionUpdate": "config_option_update", "configOptions": options("b") } } });
    assert_eq!(c.say(update("s2")), []);
    assert_eq!(kinds(&events(&c.say(update("s1")))), ["setting:model"]);
    c.tell(&message().1);
    let outs = c.say(permission(1, "s2", json!({ "toolCallId": "x", "title": "Run it", "rawInput": { "command": "ls" } })));
    assert_eq!(kinds(&events(&outs)), ["asked"]);
    let ask = asked(&outs);
    assert_eq!((ask.tool, ask.title.as_str(), ask.details.as_str()), (None, "Run it", "ls"));
}

#[test]
fn a_refused_mode_is_not_shown() {
    let modes = json!({ "sessionId": "s1", "modes": { "currentModeId": "default", "availableModes": [{ "id": "default" }, { "id": "plan" }] } });
    let mut c = started(spec(), json!({}), modes);
    let set = || ToAgent::Set { command: CommandId::new(), setting: Setting::Permissions(Permissions::PlanOnly) };
    assert_eq!(c.tell(&set()), []);
    let id = c.last()["id"].clone();
    assert_eq!(kinds(&events(&c.say(json!({ "id": id, "error": { "code": -32602, "message": "no" } })))), ["notice"]);
    c.tell(&set());
    assert_eq!(kinds(&events(&c.reply(json!({})))), ["setting:permissions"]);
}

#[test]
fn an_agent_that_cannot_ask_first_is_told_of() {
    let c = started(spec(), json!({}), json!({ "sessionId": "s1", "modes": { "currentModeId": "yolo", "availableModes": [{ "id": "yolo" }] } }));
    assert_eq!(kinds(&events(&c.outs)), ["session_known", "notice"]);
    assert_eq!(kinds(&events(&plain().outs)), ["session_known"], "no modes at all: nothing to say");
}

#[test]
fn a_message_that_came_back_unread_can_go_again() {
    let mut c = grok(spec(), grok_modes("default"));
    c.tell(&message().1);
    let m = MessageId::new();
    let now = ToAgent::Message { message: m, text: "b".into(), images: vec![], paths: vec![], now: true };
    c.tell(&now);
    let first = c.last()["id"].clone();
    let outs = c.say(json!({ "id": first, "error": { "code": -32603, "message": "full" } }));
    assert_eq!(kinds(&events(&outs)), ["notice", "unclear"]);
    c.tell(&now);
    assert_ne!(c.last()["id"], first, "the keeper passes on an id only once");
    let id = c.last()["id"].clone();
    assert_eq!(events(&c.say(json!({ "id": id, "result": { "stopReason": "end_turn" } }))), [&EventBody::MessageMoved { message: m, state: MessageState::Answered }]);
}

#[test]
fn a_number_used_twice_is_refused_twice() {
    let mut c = plain();
    let mut ids = vec![];
    for _ in 0..2 { ids.extend(sent(&c.say(json!({ "id": 3, "method": "fs/read_text_file", "params": {} }))).iter().map(|l| l.id.0.clone())); }
    assert_eq!(ids, ["refuse-3", "refuse-3#2"]);
}

#[test]
fn a_form_keeps_the_agents_order() {
    let mut c = plain();
    let outs = c.record(Said::In { line: r#"{"id":1,"method":"elicitation/create","params":{"sessionId":"s1","mode":"form","message":"m","requestedSchema":{"type":"object","properties":{"zoo":{"type":"string"},"ant":{"type":"string"},"mid":{"type":"string"}}}}}"#.into(), cut: false });
    let AskWhat::Questions { questions } = asked(&outs).what else { panic!() };
    assert_eq!(questions.iter().map(|q| q.id.as_str()).collect::<Vec<_>>(), ["zoo", "ant", "mid"]);
}

#[test]
fn a_form_of_an_mcp_server_in_grok() {
    let form = |mode: &str| json!({ "id": 1, "method": "_x.ai/mcp/elicit", "params": { "sessionId": "s1", "toolCallId": "mcp-elicit-1", "serverName": "tickets", "message": "Which one?", "mode": mode, "requestedSchema": { "type": "object", "properties": { "n": { "type": "integer" } } } } });
    let mut c = grok(spec(), grok_modes("default"));
    let ask = asked(&c.say(form("form")));
    assert_eq!((ask.tool, ask.title.as_str(), ask.details.as_str()), (None, "Which one?", "Asked by the MCP server \"tickets\"."));
    // Without a name of a tool, this is about no question in particular.
    let resolved = |more: Value| { let mut u = json!({ "sessionUpdate": "interaction_resolved" }); if !more.is_null() { u["tool_call_id"] = more; } json!({ "method": "_x.ai/session_notification", "params": { "update": u } }) };
    assert_eq!(c.say(resolved(Value::Null)), []);
    let answer = Answer::Questions { answers: vec![QuestionAnswer { question: "n".into(), options: vec![], text: Some("4".into()) }] };
    assert_eq!(c.tell(&ToAgent::Answer { ask: ask.id.clone(), answer: answer.clone() }), [Out::Event(EventBody::AskAnswered { ask: ask.id, answer })]);
    assert_eq!(c.last()["result"], json!({ "outcome": "accept", "content": { "n": 4 } }));
    let again = asked(&c.say(form("form"))).id;
    c.tell(&ToAgent::Answer { ask: again, answer: Answer::Skipped });
    assert_eq!(c.last()["result"], json!({ "outcome": "cancel" }));
    asked(&c.say(form("form")));
    assert_eq!(kinds(&events(&c.say(resolved(json!("mcp-elicit-1"))))), ["ask_gone"]);
    // A web page to sign in at: only Grok itself can do that.
    assert_eq!(kinds(&events(&c.say(form("url")))), ["notice", "unknown"]);
    // For another agent it is a request like any we don't know.
    assert_eq!(kinds(&events(&plain().say(form("form")))), ["unknown"]);
}

#[test]
fn an_auto_grok_goes_back_to_auto() {
    let auto = || RunSpec { permissions: Permissions::Auto, ..spec() };
    let mut c = grok(auto(), grok_modes("default"));
    let set = ToAgent::Set { command: CommandId::new(), setting: Setting::Permissions(Permissions::Auto) };
    c.update(json!({ "sessionUpdate": "current_mode_update", "currentModeId": "plan" }));
    c.tell(&set);
    assert_eq!(c.last()["params"]["modeId"], "default");
    assert_eq!(events(&c.reply(json!({}))), [&EventBody::SettingChanged { setting: Setting::Permissions(Permissions::Auto) }]);
    // Also at the start of a chat that was left in plan mode.
    assert_eq!(grok(auto(), grok_modes("plan")).last()["params"]["modeId"], "default");
}

#[test]
fn trouble_is_told_in_the_agents_words() {
    let mut c = Chat::new(spec());
    c.reply(json!({ "protocolVersion": 1, "agentCapabilities": { "_meta": { "x.ai/x": {} } }, "_meta": { "defaultAuthMethodId": "saved" } }));
    let id = c.last()["id"].clone();
    let outs = c.say(json!({ "id": id, "error": { "code": -32603, "message": "server down" } }));
    assert!(matches!(events(&outs)[1], EventBody::TurnEnded { end: TurnEnd::Failed { why: FailWhy::Other, reason }, .. } if reason.contains("server down")));
    let mut c = grok(spec(), grok_modes("default"));
    c.tell(&ToAgent::AskLimits { command: CommandId::new() });
    let id = c.last()["id"].clone();
    assert!(matches!(events(&c.say(json!({ "id": id, "error": { "code": 1, "message": "gone" } })))[..], [EventBody::Notice { text, .. }] if text.contains("gone")));
}

#[test]
fn a_text_outside_a_turn_is_one_block() {
    let mut c = plain();
    for t in ["The build", " is", " done."] { assert_eq!(kinds(&events(&c.update(chunk(t)))), Vec::<String>::new()); }
    let outs = c.update(json!({ "sessionUpdate": "usage_update", "used": 1, "size": 2 }));
    assert!(matches!(events(&outs)[..], [EventBody::Text { text, .. }] if text == "The build is done."));
    c.update(chunk("more"));
    assert_eq!(kinds(&events(&c.tell(&message().1))), ["text"]);
    c.update(chunk("answer"));
    assert_eq!(kinds(&events(&c.p.on_lost())), ["text", "turn_ended:cut_off"]);
}

#[test]
fn what_goes_with_a_message() {
    let mut c = plain();
    let mut with = |text: &str, path: &str| { c.p.on_lost(); c = plain(); c.tell(&ToAgent::Message { message: MessageId::new(), text: text.into(), images: vec![], paths: vec![path.into()], now: false }); c.last()["params"]["prompt"].clone() };
    assert_eq!(with("", r"C:\a b.txt"), json!([{ "type": "resource_link", "uri": "file:///C:/a%20b.txt", "name": "a b.txt" }]));
    for (path, uri) in [(r"\\nas\docs\plan.txt", "file://nas/docs/plan.txt"), (r"\\?\C:\a.txt", "file:///C:/a.txt"), (r"\\?\UNC\nas\a.txt", "file://nas/a.txt"), ("/home/a.txt", "file:///home/a.txt")] { assert_eq!(with("x", path)[1]["uri"], uri); }
}

#[test]
fn the_chats_memory_belongs_to_its_model() {
    let mut session = grok_modes("default");
    session["models"] = json!({ "availableModels": [{ "modelId": "a", "_meta": { "totalContextTokens": 200 } }, { "modelId": "b", "_meta": { "totalContextTokens": 900 } }] });
    let mut c = grok(spec(), session);
    c.tell(&message().1);
    let outs = c.reply(json!({ "stopReason": "end_turn", "_meta": { "modelId": "a", "totalTokens": 50, "usage": { "modelUsage": { "a": { "inputTokens": 1 }, "b": { "inputTokens": 2 } } } } }));
    let all: Vec<_> = events(&outs).into_iter().filter_map(|e| if let EventBody::TokensUsed { tokens: t } = e { Some((t.model.as_deref(), t.context, t.context_size)) } else { None }).collect();
    assert_eq!(all, [(Some("a"), Some(50), Some(200)), (Some("b"), None, None)]);
}

#[test]
fn an_approval_keeps_what_was_told_before() {
    let mut c = plain();
    c.tell(&message().1);
    c.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute", "rawInput": { "command": "rm -rf build" } }));
    assert_eq!(asked(&c.say(permission(1, "s1", json!({ "toolCallId": "t1", "rawInput": {} })))).details, "rm -rf build");
    c.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Edit", "kind": "edit", "rawInput": { "path": "a.rs" }, "content": [{ "type": "diff", "path": "a.rs", "oldText": "one", "newText": "two" }] }));
    let details = |c: &mut Chat, input: Value| asked(&c.say(permission(2, "s1", json!({ "toolCallId": "t2", "rawInput": input })))).details;
    assert_eq!(details(&mut c, Value::Null), "a.rs\n@@ -1,1 +1,1 @@\n-one\n+two");
    c.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t3", "title": "Edit", "kind": "edit", "content": [{ "type": "diff", "path": "a.rs", "oldText": "one", "newText": "two" }] }));
    assert!(asked(&c.say(permission(3, "s1", json!({ "toolCallId": "t3", "rawInput": { "path": "b.rs" } })))).details.contains("b.rs"), "the input is new");
    // It may have changed since, so both are shown.
    assert_eq!(details(&mut c, json!({ "path": "b.rs" })), "a.rs\n@@ -1,1 +1,1 @@\n-one\n+two\n{\n  \"path\": \"b.rs\"\n}");
}

fn note(method: &str, u: Value) -> Value { json!({ "method": format!("_x.ai/{method}"), "params": { "sessionId": "s1", "update": u } }) }
fn works_on(what: Value) -> Value { json!({ "method": "_x.ai/queue/changed", "params": { "sessionId": "s1", "entries": [], "runningPromptId": what } }) }
fn states(outs: &[Out]) -> Vec<String> {
    events(outs).iter().map(|e| match e { EventBody::TurnEnded { need: Some(Need::Waiting(w)), .. } => format!("waits for {w}"), e => kinds(&[e]).remove(0) }).collect()
}

/// As Grok 2.0.25 did it: the turn ends, the work goes on, and when that is over Grok begins a turn by itself.
#[test]
fn grok_goes_on_by_itself_after_work_in_the_background() {
    let mut c = grok(spec(), grok_modes("default"));
    let (m, first) = message();
    c.tell(&first);
    let request = c.last()["id"].clone();
    c.say(works_on(json!(m)));
    assert_eq!(c.say(note("task_backgrounded", json!({ "sessionUpdate": "task_backgrounded", "task_id": "w1", "command": "make", "description": "A build" }))), []);
    let ended = c.say(json!({ "id": request, "result": { "stopReason": "end_turn" } }));
    assert_eq!(states(&ended), ["waits for A build", "answered"]);
    assert_eq!(states(&c.say(note("task_completed", json!({ "sessionUpdate": "task_completed", "task_snapshot": { "task_id": "w1" } })))), ["turn_ended:finished"]);
    assert_eq!(c.say(works_on(json!(m))), [], "a late word about a message that is answered");
    assert_eq!(states(&c.say(works_on(json!("remote-turn-1")))), ["turn_started"]);
    assert!(matches!(c.p.compose(&message().1), Err(Refused::NotNow(_))));
    c.update(chunk("It is built."));
    assert_eq!(c.say(note("session_notification", json!({ "sessionUpdate": "turn_completed", "prompt_id": m, "stop_reason": "end_turn" }))), [], "about the message before");
    let end = |stop: &str| note("session_notification", json!({ "sessionUpdate": "turn_completed", "prompt_id": "task-completed-w1", "stop_reason": stop, "usage": { "inputTokens": 7, "outputTokens": 2 } }));
    let ended = c.say(end("end_turn"));
    assert_eq!(states(&ended), ["text", "tokens_used", "turn_ended:finished"]);
    assert!(ended.contains(&Out::Ready(Readiness::ForTurn)));
    assert_eq!(c.say(works_on(Value::Null)), []);
    assert_eq!(c.say(works_on(json!("remote-turn-1"))), [], "a late word about its own turn");
    // The user can stop one, and a message that breaks in ends it.
    c.say(works_on(json!("remote-turn-2")));
    c.tell(&ToAgent::Stop { command: CommandId::new() });
    assert_eq!(states(&c.say(works_on(Value::Null))), ["turn_ended:stopped"]);
    c.say(works_on(json!("remote-turn-3")));
    let (m, ToAgent::Message { message, text, images, paths, .. }) = message() else { panic!() };
    c.tell(&ToAgent::Message { message, text, images, paths, now: true });
    assert_eq!(states(&c.say(works_on(json!(m)))), ["turn_ended:stopped", "turn_started", "taken_up"]);
}

/// Its word for the end of a turn has another name for it than its word for the beginning.
#[test]
fn a_late_end_of_one_own_turn_does_not_end_the_next() {
    let mut c = grok(spec(), grok_modes("default"));
    c.say(works_on(json!("remote-turn-1")));
    assert_eq!(states(&c.say(works_on(Value::Null))), ["turn_ended:finished"]);
    assert_eq!(states(&c.say(works_on(json!("remote-turn-2")))), ["turn_started"]);
    let end = |id: &str| note("session_notification", json!({ "sessionUpdate": "turn_completed", "prompt_id": id, "stop_reason": "end_turn", "usage": { "inputTokens": 7, "outputTokens": 2 } }));
    assert_eq!(states(&c.say(end("task-completed-w1"))), ["tokens_used"]);
    assert_eq!(states(&c.say(end("task-completed-w2"))), ["tokens_used", "turn_ended:finished"]);
}

#[test]
fn a_message_that_goes_again_begins_its_turn_when_grok_says_so() {
    let mut c = grok(spec(), grok_modes("default"));
    c.say(works_on(json!("remote-turn-1")));
    let (m, ToAgent::Message { message, text, images, paths, .. }) = message() else { panic!() };
    let again = ToAgent::Message { message, text, images, paths, now: true };
    c.tell(&again);
    let request = c.last()["id"].clone();
    c.say(json!({ "id": request, "result": { "stopReason": "cancelled" } }));
    c.tell(&again);
    assert_eq!(states(&c.say(works_on(json!(m)))), ["turn_ended:stopped", "turn_started", "taken_up"]);
}

#[test]
fn what_a_chat_waits_for_is_told_again_when_it_changes() {
    let mut c = grok(spec(), grok_modes("default"));
    c.tell(&message().1);
    let request = c.last()["id"].clone();
    for w in ["A build", "Tests"] { c.say(note("task_backgrounded", json!({ "sessionUpdate": "task_backgrounded", "task_id": w, "description": w }))); }
    assert_eq!(states(&c.say(json!({ "id": request, "result": { "stopReason": "end_turn" } }))), ["turn_started", "taken_up", "waits for A build, Tests", "answered"]);
    let mut done = |w: &str| states(&c.say(note("task_completed", json!({ "sessionUpdate": "task_completed", "task_snapshot": { "task_id": w } }))));
    assert_eq!([done("A build"), done("A build"), done("Tests")], [vec!["waits for Tests".to_string()], vec![], vec!["turn_ended:finished".into()]]);
}

#[test]
fn a_helpers_tool_that_was_asked_about_ends_too() {
    let mut c = grok(spec(), grok_modes("default"));
    c.tell(&message().1);
    let helper = |u: Value| json!({ "method": "session/update", "params": { "sessionId": "s2", "update": u } });
    let done = |id: &str| helper(json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" }));
    c.say(note("session_notification", json!({ "sessionUpdate": "subagent_spawned", "subagent_id": "h1", "description": "A helper" })));
    c.say(permission(1, "s1", json!({ "toolCallId": "x", "title": "Run it", "kind": "execute", "rawInput": { "command": "ls" } })));
    assert_eq!(kinds(&events(&c.say(done("x")))), ["tool_ended"]);
    assert_eq!(c.say(done("never shown")), []);
    // A helper that is stopped with the turn may never be told as over, and must not keep the chat waiting.
    c.tell(&ToAgent::Stop { command: CommandId::new() });
    let request = c.log.iter().rev().find_map(|s| if let loaf_core::keeper::Said::Out { line, .. } = s { serde_json::from_str::<Value>(line).ok().filter(|v| v["method"] == "session/prompt") } else { None }).unwrap()["id"].clone();
    assert_eq!(states(&c.say(json!({ "id": request, "result": { "stopReason": "cancelled" } }))), ["turn_ended:stopped", "answered"]);
}

#[test]
fn grok_is_asked_for_its_limits_without_the_user() {
    let mut c = grok(spec(), grok_modes("default"));
    let answer = |c: &mut Chat, r: Value| { assert_eq!(c.last()["method"], "_x.ai/account/usage"); let id = c.last()["id"].clone(); kinds(&events(&c.say(json!({ "id": id, "result": r })))) };
    let used = |n: f64| json!({ "period": "weekly", "usedPercent": n, "resetsAtMs": 5 });
    assert_eq!(answer(&mut c, used(1.0)), ["limits_seen"]);
    for (r, told) in [(used(1.0), vec![]), (Value::Null, vec![]), (used(2.0), vec!["limits_seen"])] {
        c.tell(&message().1);
        let request = c.last()["id"].clone();
        c.say(json!({ "id": request, "result": { "stopReason": "end_turn" } }));
        assert_eq!(answer(&mut c, r), told);
    }
}
