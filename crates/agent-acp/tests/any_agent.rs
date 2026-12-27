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
    assert_eq!(kinds(&e), ["session_known", "turn_started", "taken_up", "text", "tool_started", "asked", "ask_answered", "tool_ended", "tokens_used", "answered", "turn_ended:finished"]);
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
    assert_eq!(kinds(&events(&end)), ["tool_ended", "answered", "turn_ended:stopped"]);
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
