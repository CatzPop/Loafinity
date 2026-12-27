//! Whole chats over ACP, plain and with Grok's extras. The order of the lines is the one of the recordings of 2026-12-26.

mod common;
use common::*;
use serde_json::{Value, json};
use std::path::Path;

struct Chat { a: Agent, n: u64, session: String }

impl Chat {
    fn start(dir: &Path, script: &Value) -> Self { Self { a: Agent::start(dir, "acp", script, &[]), n: 0, session: String::new() } }
    fn ask(&mut self, method: &str, params: Value) -> u64 { self.n += 1; self.a.send(json!({ "jsonrpc": "2.0", "id": self.n, "method": method, "params": params })); self.n }
    fn answer(&mut self, id: u64) -> Value { self.a.until("an answer", |v| v["id"] == id && v["method"].is_null()) }
    fn call(&mut self, method: &str, params: Value) -> Value { let i = self.ask(method, params); self.answer(i) }
    fn hello(&mut self) -> Value { self.call("initialize", json!({ "protocolVersion": 1, "clientCapabilities": {} })) }
    fn new(dir: &Path, script: &Value) -> Self {
        let mut c = Self::start(dir, script);
        c.hello();
        c.session = c.call("session/new", json!({ "cwd": "C:\\work", "mcpServers": [] }))["result"]["sessionId"].as_str().unwrap().into();
        c
    }
    fn back(dir: &Path, script: &Value, session: &str, method: &str) -> Self {
        let mut c = Self::start(dir, script);
        c.hello();
        c.session = session.into();
        let r = c.call(method, json!({ "cwd": "C:\\work", "mcpServers": [], "sessionId": session }));
        assert!(r["error"].is_null(), "{r}");
        c
    }
    fn prompt(&mut self, id: &str, text: &str) -> u64 { self.prompt_with(json!({ "promptId": id }), text) }
    fn prompt_with(&mut self, meta: Value, text: &str) -> u64 { let s = self.session.clone(); self.ask("session/prompt", json!({ "sessionId": s, "prompt": [{ "type": "text", "text": text }], "_meta": meta })) }
    fn asked(&mut self) -> Value { self.a.until("an approval", |v| v["method"] == "session/request_permission") }
    fn choose(&mut self, ask: &Value, option: &str) { self.a.send(json!({ "jsonrpc": "2.0", "id": ask["id"], "result": { "outcome": { "outcome": "selected", "optionId": option } } })) }
    fn cancel(&mut self) { let s = self.session.clone(); self.a.send(json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": { "sessionId": s } })) }
}

fn shape(said: &[Value]) -> Vec<String> {
    let mut all: Vec<String> = said.iter().map(|v| match (v["method"].as_str(), v["params"]["update"]["sessionUpdate"].as_str()) { (_, Some(u)) => u.into(), (Some(m), None) => m.into(), _ => "answer".into() }).collect();
    all.dedup();
    all
}
fn text(said: &[Value]) -> String { said.iter().filter(|v| v["params"]["update"]["sessionUpdate"] == "agent_message_chunk").filter_map(|v| v["params"]["update"]["content"]["text"].as_str()).collect() }

#[test]
fn a_whole_chat_with_a_crash_and_a_resume() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut tool = bash();
    tool["while_asked"] = json!([{ "crash": { "code": 9 } }]);
    let script = json!({ "grok": true, "limits": { "week": 1.5 }, "turns": [{ "when": "make", "do": [{ "think": "Let me see" }, { "text": "I will" }, { "tool": tool }, { "text": "done" }] }] });

    let mut a = Chat::start(dir, &script);
    let hello = a.hello()["result"].clone();
    assert_eq!((&hello["agentCapabilities"]["loadSession"], &hello["_meta"]["defaultAuthMethodId"]), (&json!(true), &json!("cached_token")));
    assert!(a.call("authenticate", json!({ "methodId": "cached_token" }))["error"].is_null());
    let new = a.call("session/new", json!({ "cwd": "C:\\work", "mcpServers": [] }))["result"].clone();
    a.session = new["sessionId"].as_str().unwrap().into();
    assert_eq!(new["models"]["currentModelId"], "fake-large");
    let session = a.session.clone();
    let set = a.call("session/set_config_option", json!({ "sessionId": session, "configId": "model", "value": "fake-small" }));
    assert_eq!(set["result"]["configOptions"][0]["currentValue"], "fake-small");
    let i = a.prompt("m1", "hello");
    assert_eq!(a.answer(i)["result"]["stopReason"], "end_turn");
    a.prompt("m2", "make a file");
    a.asked();
    assert_eq!(a.a.end().0, Some(9));
    assert_eq!((count(dir, "m1"), count(dir, "m2")), ((1, 1), (1, 1)));

    let mut b = Chat::back(dir, &script, &session, "session/load");
    let replay: Vec<Value> = b.a.said.iter().filter(|v| v["params"]["_meta"]["isReplay"] == true).cloned().collect();
    assert_eq!(shape(&replay), ["user_message_chunk", "agent_message_chunk", "turn_completed", "user_message_chunk", "agent_thought_chunk", "agent_message_chunk", "turn_completed"]);
    let ids: Vec<_> = replay.iter().filter_map(|v| v["params"]["update"]["_meta"]["messageId"].as_str()).collect();
    assert_eq!((ids, replay.last().unwrap()["params"]["update"]["stop_reason"].as_str()), (vec!["m1", "m2"], Some("interrupted")));

    let from = b.a.said.len();
    let i = b.prompt("m3", "make it now");
    let q = b.asked();
    // Counted from 0 again: the same id as the approval that died with the first one.
    assert_eq!((&q["id"], &q["params"]["toolCall"]["rawInput"]["command"]), (&json!(0), &json!("echo hello > made.txt")));
    b.choose(&q, "allow-once");
    let r = b.answer(i);
    assert_eq!((&r["result"]["stopReason"], &r["result"]["_meta"]["inputTokens"], &r["result"]["_meta"]["promptId"]), (&json!("end_turn"), &json!(2000), &json!("m3")));
    assert_eq!(shape(&b.a.said[from..]), [
        "_x.ai/queue/changed", "agent_thought_chunk", "agent_message_chunk", "tool_call", "session/request_permission", "interaction_resolved", "tool_call_update",
        "agent_message_chunk", "turn_completed", "_x.ai/session/prompt_complete", "_x.ai/queue/changed", "answer",
    ]);
    assert_eq!(b.call("_x.ai/account/usage", json!({}))["result"]["usedPercent"], 1.5);
    assert_eq!(b.a.end(), (Some(0), String::new()));
    assert_eq!(count(dir, "m3"), (1, 1));
}

#[test]
fn a_plain_agent_refuses_a_second_message_and_has_no_extras() {
    let dir = tempfile::tempdir().unwrap();
    let script = json!({ "turns": [{ "when": "make", "do": [{ "tool": bash() }, { "text": "done" }] }] });
    let mut c = Chat::new(dir.path(), &script);
    let i = c.prompt("m1", "make it");
    let q = c.asked();
    let j = c.prompt("m2", "and this");
    assert!(c.answer(j)["error"]["message"].as_str().unwrap().contains("already running"));
    // A no: this agent goes on.
    c.choose(&q, "reject-once");
    let r = c.answer(i);
    assert_eq!((&r["result"]["stopReason"], &r["result"]["usage"]["inputTokens"], &r["result"]["_meta"]), (&json!("end_turn"), &json!(2000), &Value::Null));
    assert_eq!(text(&c.a.said), "done");
    assert!(!c.a.said.iter().any(|v| v.to_string().contains("x.ai")));
    assert_eq!(c.call("_x.ai/account/usage", json!({}))["error"]["code"], -32601);
    assert_eq!((count(dir.path(), "m1"), count(dir.path(), "m2")), ((1, 1), (1, 0)));

    let session = c.session.clone();
    c.a.end();
    let mut d = Chat::back(dir.path(), &script, &session, "session/resume");
    assert!(!d.a.said.iter().any(|v| v["method"] == "session/update"), "resume replays nothing");
    let i = d.prompt("m3", "hi");
    d.answer(i);
    assert_eq!(text(&d.a.said), "You said: hi");
}

#[test]
fn grok_lines_up_breaks_in_and_ends_at_a_no() {
    let dir = tempfile::tempdir().unwrap();
    let script = json!({ "grok": true, "turns": [{ "when": "make", "do": [{ "tool": bash() }, { "text": "done" }] }] });
    let mut c = Chat::new(dir.path(), &script);
    let i = c.prompt("m1", "make it");
    let q = c.asked();
    let j = c.prompt("m2", "make more");
    let line = c.a.until("the line", |v| v["method"] == "_x.ai/queue/changed");
    assert_eq!((&line["params"]["entries"][0]["id"], &line["params"]["runningPromptId"]), (&json!("m2"), &json!("m1")));
    c.choose(&q, "reject-once");
    let r = c.answer(i);
    assert_eq!((&r["result"]["stopReason"], &r["result"]["_meta"]["cancellationCategory"], &r["result"]["_meta"]["inputTokens"]), (&json!("cancelled"), &json!("PermissionRejected"), &json!(1000)));

    c.asked();
    let k = c.prompt_with(json!({ "promptId": "m3", "sendNow": true }), "pear");
    let r = c.answer(j);
    assert_eq!((&r["result"]["stopReason"], &r["result"]["_meta"]["cancelTrigger"], &r["result"]["_meta"]["totalTokens"]), (&json!("cancelled"), &json!("send_now"), &json!(0)));
    assert_eq!(c.answer(k)["result"]["stopReason"], "end_turn");
    assert_eq!(text(&c.a.said), "You said: pear");
    for m in ["m1", "m2", "m3"] { assert_eq!(count(dir.path(), m), (1, 1), "{m}"); }
}

#[test]
fn a_stop_ends_the_turn_and_the_open_tool() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Chat::new(dir.path(), &json!({ "turns": [{ "when": "make", "do": [{ "tool": bash() }] }] }));
    let i = c.prompt("m1", "make it");
    let q = c.asked();
    c.cancel();
    // As the rules of ACP want it.
    c.a.send(json!({ "jsonrpc": "2.0", "id": q["id"], "result": { "outcome": { "outcome": "cancelled" } } }));
    let r = c.answer(i);
    assert_eq!((&r["result"]["stopReason"], &r["result"]["usage"]), (&json!("cancelled"), &Value::Null));
    assert!(c.a.said.iter().any(|v| v["params"]["update"]["status"] == "failed"));
    let i = c.prompt("m2", "still there?");
    assert_eq!(c.answer(i)["result"]["stopReason"], "end_turn");
}

#[test]
fn a_crash_while_a_message_comes_in() {
    for (spot, tally, replayed) in [("got", (1, 0), 0), ("half_history", (1, 0), 0), ("history", (1, 1), 1)] {
        let dir = tempfile::tempdir().unwrap();
        let script = json!({ "grok": true, "turns": [{ "when": "x", "crash_at": spot, "do": [{ "text": "fine" }] }] });
        let mut a = Chat::new(dir.path(), &script);
        a.prompt("message-1", "x");
        assert_eq!(a.a.end().0, Some(1), "{spot}");
        assert_eq!(count(dir.path(), "message-1"), tally, "{spot}");
        let mut b = Chat::back(dir.path(), &script, &a.session, "session/load");
        assert_eq!(b.a.said.iter().filter(|v| v["params"]["update"]["_meta"]["messageId"] == "message-1").count(), replayed, "{spot}");
        let i = b.prompt("message-1", "x");
        assert_eq!(b.answer(i)["result"]["stopReason"], "end_turn", "{spot}");
        assert_eq!(count(dir.path(), "message-1"), (2, tally.1 + 1), "{spot}");
    }
}

#[test]
fn sign_in_wrong_chats_and_strange_questions() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Chat::start(dir.path(), &json!({ "signed_out": true }));
    assert_eq!(c.hello()["result"]["authMethods"][0]["id"], "login");
    assert_eq!(c.call("session/new", json!({ "cwd": "C:\\work", "mcpServers": [] }))["error"]["code"], -32000);

    let mut c = Chat::start(dir.path(), &json!({}));
    c.hello();
    assert_eq!(c.call("session/load", json!({ "cwd": "C:\\work", "mcpServers": [], "sessionId": "..\\..\\x" }))["error"]["code"], -32002);

    let script = json!({ "turns": [{ "when": "strange", "do": [{ "raw": { "jsonrpc": "2.0", "method": "from/the_future" } }, { "request": { "method": "fs/read_text_file", "params": { "path": "a" } } }, { "text": "went on" }] }, { "when": "fail", "do": [{ "fail": { "reason": "out of order" } }] }] });
    let mut c = Chat::new(dir.path(), &script);
    let i = c.prompt("m1", "strange");
    c.a.until("the new kind", |v| v["method"] == "from/the_future");
    let q = c.a.until("the question", |v| v["method"] == "fs/read_text_file");
    c.a.send(json!({ "jsonrpc": "2.0", "id": q["id"], "error": { "code": -32601, "message": "Method not found" } }));
    assert_eq!(c.answer(i)["result"]["stopReason"], "end_turn");
    assert_eq!(text(&c.a.said), "went on");
    let i = c.prompt("m2", "fail");
    assert_eq!(c.answer(i)["error"]["message"], "out of order");
}

/// ACP has no line for the end of a text, so its last piece is all a client can go by.
#[test]
fn deaf_from_its_last_piece_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut c = Chat::new(dir.path(), &json!({ "every_ms": 50, "turns": [{ "do": [{ "text": "bye" }, { "hang": "deaf" }] }] }));
    c.prompt("p1", "go");
    c.a.until("its last word", |v| v["params"]["update"]["sessionUpdate"] == "agent_message_chunk");
    c.cancel();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(c.a.runs());
    c.a.kill();
    assert!(!serde_json::to_string(&got(dir.path())).unwrap().contains(r#""what":"stop""#));
}
