//! Whole chats as Claude Code. The order of the lines is the one of the recordings of 2026-12-26.

mod common;
use common::*;
use loaf_fake_agent::claude_history_file;
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

const CHAT: &str = "11111111-1111-4111-8111-111111111111";

fn start(dir: &Path, script: &Value, resume: bool) -> Agent {
    let home = dir.join("home");
    let more = ["-p", "--input-format", "stream-json", "--include-partial-messages", "--replay-user-messages", "--home", home.to_str().unwrap(), "--model", "small", if resume { "--resume" } else { "--session-id" }, CHAT];
    Agent::start(dir, "claude", script, &more)
}
fn say(a: &mut Agent, id: &str, text: &str) { a.send(json!({ "type": "user", "uuid": id, "message": { "role": "user", "content": text } })) }
fn ask(a: &mut Agent) -> Value { a.until("an approval", |v| v["type"] == "control_request") }
fn result(a: &mut Agent) -> Value { a.until("a result", |v| v["type"] == "result") }
fn answer(a: &mut Agent, ask: &Value, r: Value) { a.send(json!({ "type": "control_response", "response": { "subtype": "success", "request_id": ask["request_id"], "response": r } })) }
fn allow(ask: &Value) -> Value { json!({ "behavior": "allow", "updatedInput": ask["request"]["input"] }) }
fn stop(a: &mut Agent) { a.send(json!({ "type": "control_request", "request_id": "s", "request": { "subtype": "interrupt" } })) }
fn history(dir: &Path) -> String { std::fs::read_to_string(claude_history_file(&dir.join("home"), &work(dir), CHAT)).unwrap_or_default() }
/// What kind of line each is, without repeats in a row.
fn shape(said: &[Value]) -> Vec<String> {
    let mut all: Vec<String> = said.iter().map(|v| {
        let more = [&v["subtype"], &v["event"]["type"], &v["state"], &v["message"]["content"][0]["type"]].into_iter().find_map(Value::as_str);
        format!("{}{}", v["type"].as_str().unwrap_or("?"), more.map_or(String::new(), |m| format!(" {m}")))
    }).collect();
    all.dedup();
    all
}

#[test]
fn a_whole_chat_with_a_crash_and_a_resume() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut tool = bash();
    tool["while_asked"] = json!([{ "crash": { "code": 9 } }]);
    let script = json!({ "limits": { "five_hour": 12.0, "week": 49.0 }, "turns": [{ "when": "make", "do": [{ "think": "Let me see" }, { "tool": tool }, { "text": "done" }] }] });

    let mut a = start(dir, &script, false);
    a.send(json!({ "type": "control_request", "request_id": "i", "request": { "subtype": "initialize" } }));
    let hello = a.until("the greeting", |v| v["response"]["request_id"] == "i");
    assert_eq!(hello["response"]["response"]["models"][0]["value"], "fake-large");
    say(&mut a, "m1", "hello");
    let r = result(&mut a);
    assert_eq!((&r["result"], &r["user_message_uuids"]), (&json!("You said: hello"), &json!(["m1"])));
    a.until("the end of the message", |v| v["state"] == "completed");
    say(&mut a, "m2", "make a file");
    ask(&mut a);
    assert_eq!(a.end().0, Some(9));
    assert_eq!((count(dir, "m1"), count(dir, "m2")), ((1, 1), (1, 1)));
    assert!(history(dir).contains(r#""uuid":"m2""#), "the history knows the message after a crash");

    // The spot crashes once, so now the chat goes on.
    let mut b = start(dir, &script, true);
    say(&mut b, "m3", "make it now");
    let q = ask(&mut b);
    assert_eq!((&q["request"]["tool_name"], &q["request"]["input"]["command"]), (&json!("Bash"), &json!("echo hello > made.txt")));
    answer(&mut b, &q, allow(&q));
    let r = result(&mut b);
    assert_eq!((&r["result"], &r["is_error"], &r["num_turns"]), (&json!("done"), &json!(false), &json!(2)));
    b.until("the end of the message", |v| v["state"] == "completed");
    assert_eq!(shape(&b.said), [
        "command_lifecycle queued", "command_lifecycle started", "system init", "system status", "user", "stream_event message_start",
        "stream_event content_block_start", "stream_event content_block_delta", "assistant thinking", "stream_event content_block_stop",
        "stream_event content_block_start", "stream_event content_block_delta", "assistant tool_use", "stream_event content_block_stop", "control_request", "stream_event message_delta", "stream_event message_stop", "rate_limit_event",
        "control_response", "user tool_result", "stream_event message_start", "stream_event content_block_start", "stream_event content_block_delta", "assistant text", "stream_event content_block_stop",
        "stream_event message_delta", "stream_event message_stop", "result success", "command_lifecycle completed",
    ]);
    assert_eq!(b.end(), (Some(0), String::new()));
    assert_eq!(count(dir, "m3"), (1, 1));
}

#[test]
fn tokens_and_limits_add_up() {
    let dir = tempfile::tempdir().unwrap();
    let mut tool = bash();
    tool["ask"] = json!(false);
    let script = json!({ "limits": { "week": 49.0 }, "turns": [{ "tokens": { "input": 100, "cache_read": 60, "cache_write": 30, "output": 20, "thinking": 5 }, "do": [{ "tool": tool }, { "text": "ok" }] }] });
    let mut a = start(dir.path(), &script, false);
    say(&mut a, "m", "go");
    let r = result(&mut a);
    let sum = |name: &str| a.said.iter().filter(|v| v["event"]["type"] == "message_delta").map(|v| v["event"]["usage"][name].as_u64().unwrap()).sum::<u64>();
    for (name, n) in [("input_tokens", 20), ("cache_read_input_tokens", 120), ("cache_creation_input_tokens", 60), ("output_tokens", 20)] { assert_eq!((r["usage"][name].as_u64(), sum(name)), (Some(n), n), "{name}"); }
    let limit = a.said.iter().find(|v| v["type"] == "rate_limit_event").unwrap();
    assert_eq!(limit["rate_limit_info"]["unifiedWindows"]["seven_day"]["utilization"], 0.49);
}

#[test]
fn a_message_during_a_turn_joins_it_or_waits_or_breaks_in() {
    let dir = tempfile::tempdir().unwrap();
    let script = json!({ "turns": [{ "when": "make", "do": [{ "tool": bash() }, { "text": "done" }] }] });
    let mut a = start(dir.path(), &script, false);
    say(&mut a, "m1", "make it");
    let q = ask(&mut a);
    say(&mut a, "m2", "and banana");
    a.send(json!({ "type": "user", "uuid": "m3", "priority": "later", "message": { "role": "user", "content": [{ "type": "text", "text": "last" }, { "type": "image", "source": {} }] } }));
    answer(&mut a, &q, allow(&q));
    let r = result(&mut a);
    assert_eq!((&r["user_message_uuids"], &r["result"]), (&json!(["m1", "m2"]), &json!("You said: and banana")));
    // Its id is in another place of the history than that of a message that started a turn.
    assert!(history(dir.path()).contains(r#""source_uuid":"m2""#) && !history(dir.path()).contains(r#""uuid":"m2""#));
    assert_eq!(result(&mut a)["user_message_uuids"], json!(["m3"]));

    say(&mut a, "m4", "make another");
    let q = ask(&mut a);
    a.send(json!({ "type": "user", "uuid": "m5", "priority": "now", "message": { "role": "user", "content": "stop that" } }));
    assert_eq!(result(&mut a)["subtype"], "error_during_execution");
    assert_eq!(result(&mut a)["result"], "You said: stop that");
    // Too late: noted, and nothing happens.
    answer(&mut a, &q, allow(&q));
    assert_eq!(a.end().0, Some(0));
    for m in ["m1", "m2", "m3", "m4", "m5"] { assert_eq!(count(dir.path(), m), (1, 1), "{m}"); }
    let tally = serde_json::to_value(got(dir.path())).unwrap();
    let answers: Vec<_> = tally.as_array().unwrap().iter().filter(|g| g["what"] == "answer").map(|g| &g["open"]).collect();
    assert_eq!(answers, [&json!(true), &json!(false)]);
    assert!(tally.as_array().unwrap().iter().any(|g| g["id"] == "m3" && g["images"] == 1));
}

#[test]
fn no_goes_on_and_always_asks_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let mut tool = bash();
    tool["if_denied"] = json!([{ "text": "then not" }]);
    let mut a = start(dir.path(), &json!({ "turns": [{ "do": [{ "tool": tool }, { "text": "done" }] }] }), false);
    say(&mut a, "m1", "go");
    let q = ask(&mut a);
    answer(&mut a, &q, json!({ "behavior": "deny", "message": "not today" }));
    let no = a.until("the refusal", |v| v["message"]["content"][0]["type"] == "tool_result");
    assert_eq!((&no["message"]["content"][0]["content"], &no["message"]["content"][0]["is_error"]), (&json!("not today"), &json!(true)));
    assert_eq!(result(&mut a)["result"], "then not");
    say(&mut a, "m2", "go");
    let q = ask(&mut a);
    let mut yes = allow(&q);
    yes["updatedPermissions"] = q["request"]["permission_suggestions"].clone();
    answer(&mut a, &q, yes);
    assert_eq!(result(&mut a)["result"], "done");
    let from = a.said.len();
    say(&mut a, "m3", "go");
    assert_eq!(result(&mut a)["result"], "done");
    assert!(!a.said[from..].iter().any(|v| v["type"] == "control_request"));
}

#[test]
fn a_stop_in_a_text_keeps_it_and_counts_no_tokens() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = start(dir.path(), &json!({ "every_ms": 1, "turns": [{ "when": "count", "do": [{ "count": { "to": 1000000 } }] }] }), false);
    say(&mut a, "m1", "count");
    a.until("the third number", |v| v["event"]["delta"]["text"] == "3\n");
    stop(&mut a);
    let text = a.until("the text so far", |v| v["type"] == "assistant");
    assert!(text["aborted"] == true && text["message"]["content"][0]["text"].as_str().unwrap().starts_with("1\n2\n3\n"));
    let r = result(&mut a);
    assert_eq!((&r["subtype"], &r["usage"]["input_tokens"], &r["model_usage_since_last_result"]["small"]["outputTokens"]), (&json!("error_during_execution"), &json!(0), &json!(50)));
    a.until("the end of the message", |v| v["state"] == "cancelled");
    say(&mut a, "m2", "still there?");
    assert_eq!(result(&mut a)["result"], "You said: still there?");
}

#[test]
fn a_stop_takes_an_open_question_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = start(dir.path(), &json!({ "turns": [{ "do": [{ "question": { "text": "Which?", "options": ["A", "B"] } }, { "text": "fine" }] }] }), false);
    say(&mut a, "m1", "go");
    let q = ask(&mut a);
    assert_eq!((&q["request"]["tool_name"], &q["request"]["input"]["questions"][0]["options"][1]["label"]), (&json!("AskUserQuestion"), &json!("B")));
    stop(&mut a);
    assert_eq!(a.until("taking it back", |v| v["type"] == "control_cancel_request")["request_id"], q["request_id"]);
    result(&mut a);
    say(&mut a, "m2", "go");
    let q = ask(&mut a);
    answer(&mut a, &q, json!({ "behavior": "allow", "updatedInput": { "answers": { "Which?": "B" } } }));
    assert_eq!(result(&mut a)["result"], "fine");
}

#[test]
fn every_way_a_turn_ends_leaves_nothing_open() {
    let dir = tempfile::tempdir().unwrap();
    let script = json!({ "turns": [
        { "when": "one", "do": [{ "tool": { "name": "Bash", "ask": true, "if_denied": [{ "text": "then not" }] } }, { "text": "never" }] },
        { "when": "two", "do": [{ "tool": { "name": "Bash", "ask": true, "while_asked": [{ "fail": { "reason": "no more", "why": "limit" } }] } }], "after": [{ "limits": { "week": 100.0 } }] },
        { "when": "three", "do": [{ "tool": { "name": "Bash", "ask": true } }, { "hang": "quiet" }], "after": [{ "hang": "quiet" }] },
        { "when": "joins", "do": [{ "text": "me too" }] },
    ] });
    let mut a = start(dir.path(), &script, false);
    // Joined, and then the approval was a no: the one that joined is still answered.
    say(&mut a, "m1", "one");
    let q = ask(&mut a);
    say(&mut a, "m2", "joins");
    answer(&mut a, &q, json!({ "behavior": "deny", "message": "no" }));
    assert_eq!(result(&mut a)["result"], "me too");
    assert!(a.said.iter().any(|v| v["message"]["content"][0]["text"] == "then not") && !a.said.iter().any(|v| v["message"]["content"][0]["text"] == "never"));

    let from = a.said.len();
    say(&mut a, "m3", "two");
    result(&mut a);
    assert!(a.said[from..].iter().any(|v| v["type"] == "control_cancel_request") && a.said[from..].iter().any(|v| v["message"]["content"][0]["type"] == "tool_result"));
    a.until("the limits after a failed turn", |v| v["type"] == "rate_limit_event");

    // Stopped with a second message in it: only the last line says that the agent is idle.
    say(&mut a, "m4", "three");
    let q = ask(&mut a);
    say(&mut a, "m5", "joins");
    answer(&mut a, &q, allow(&q));
    a.until("the second one", |v| v["command_uuid"] == "m5" && v["state"] == "started");
    stop(&mut a);
    let r = result(&mut a);
    assert_eq!(r["user_message_uuids"], json!(["m4", "m5"]));
    let last = a.until("the end", |v| v["state"] == "cancelled");
    assert_eq!((&last["command_uuid"], a.said.iter().filter(|v| v["idle"] == true).count()), (&json!("m4"), 1));
    // It hangs after the turn too, until it is stopped.
    say(&mut a, "m6", "hello");
    stop(&mut a);
    assert_eq!(result(&mut a)["result"], "You said: hello");
}

/// Each spot a message can be at when the agent dies, and what is then in the tally and in the history.
#[test]
fn a_crash_while_a_message_comes_in() {
    for (spot, tally, in_history) in [("got", (1, 0), false), ("half_history", (1, 0), false), ("history", (1, 1), true)] {
        let dir = tempfile::tempdir().unwrap();
        let script = json!({ "turns": [{ "when": "x", "crash_at": spot, "do": [{ "text": "fine" }] }] });
        let id = "22222222-2222-4222-8222-222222222222";
        let mut a = start(dir.path(), &script, false);
        say(&mut a, id, "x");
        assert_eq!(a.end().0, Some(1), "{spot}");
        assert_eq!((count(dir.path(), id), history(dir.path()).contains(id)), (tally, in_history), "{spot}");
        assert_eq!(history(dir.path()).contains(&id[..18]), spot != "got", "{spot}");
        let mut b = start(dir.path(), &script, true);
        say(&mut b, id, "x");
        assert_eq!(result(&mut b)["result"], "fine", "{spot}");
        // The same id twice is done twice, as with the real one, but is in the history once.
        assert_eq!((count(dir.path(), id), history(dir.path()).matches(&format!("\"uuid\":\"{id}\"")).count()), ((2, tally.1 + 1), 1), "{spot}");
    }
}

#[test]
fn strange_lines_failures_and_other_questions() {
    let dir = tempfile::tempdir().unwrap();
    let script = json!({ "turns": [
        { "when": "strange", "do": [{ "raw": { "type": "from_the_future", "n": 1 } }, { "raw": "no JSON" }, { "stderr": "a warning" }, { "request": { "method": "never_heard_of", "params": { "a": 1 } } }, { "text": "went on" }], "after": [{ "limits": { "week": 50.0 } }] },
        { "when": "limit", "do": [{ "text": "a start" }, { "fail": { "reason": "You've hit your limit", "why": "limit" } }] },
        { "when": "break", "do": [{ "half_text": "and th" }, { "crash": { "code": 7, "half_line": true } }] },
    ] });
    let mut a = start(dir.path(), &script, false);
    say(&mut a, "m1", "strange");
    a.until("the new kind", |v| v["type"] == "from_the_future");
    a.until("the bare text", |v| v == "no JSON");
    let q = ask(&mut a);
    assert_eq!((&q["request"]["subtype"], &q["request"]["a"]), (&json!("never_heard_of"), &json!(1)));
    a.send(json!({ "type": "control_response", "response": { "subtype": "error", "request_id": q["request_id"], "error": "unknown" } }));
    assert_eq!(result(&mut a)["result"], "went on");
    a.until("the limits after the turn", |v| v["type"] == "rate_limit_event");
    say(&mut a, "m2", "limit");
    a.until("the error", |v| v["error"] == "rate_limit");
    let r = result(&mut a);
    assert_eq!((&r["is_error"], &r["api_error_status"], &r["result"]), (&json!(true), &json!(429), &json!("You've hit your limit")));
    a.send(json!({ "nobody": "sends this" }));
    say(&mut a, "m3", "break");
    let (code, error) = a.end();
    assert_eq!((code, error.trim()), (Some(7), "a warning"));
    assert_eq!(a.said.last().unwrap(), r#"{"type":"half a li"#);
    assert!(!history(dir.path()).contains("and th"));
    assert!(serde_json::to_value(got(dir.path())).unwrap().as_array().unwrap().iter().any(|g| g["what"] == "bad"));
}

#[test]
fn a_hanging_agent() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = start(dir.path(), &json!({ "turns": [{ "when": "quiet", "do": [{ "hang": "quiet" }] }, { "when": "deaf", "do": [{ "text": "bye" }, { "hang": "deaf" }] }] }), false);
    say(&mut a, "m1", "quiet");
    a.until("the start", |v| v["subtype"] == "status");
    stop(&mut a);
    assert_eq!(result(&mut a)["is_error"], true);
    say(&mut a, "m2", "deaf");
    a.until("its last word", |v| v["type"] == "assistant");
    stop(&mut a);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(a.runs());
    a.kill();
    assert_eq!(serde_json::to_string(&got(dir.path())).unwrap().matches(r#""what":"stop""#).count(), 1);
}

/// Who has seen the last piece before it turns deaf can rely on it, also when no whole block comes.
#[test]
fn deaf_from_its_last_piece_on() {
    for word in ["half_text", "text", "think", "count"] {
        let dir = tempfile::tempdir().unwrap();
        let mut a = start(dir.path(), &json!({ "every_ms": 50, "turns": [{ "do": [{ word: if word == "count" { json!({ "to": 1 }) } else { json!("1") } }, { "hang": "deaf" }] }] }), false);
        say(&mut a, "m1", "go");
        a.until("its last piece", |v| v["event"]["type"] == "content_block_delta");
        stop(&mut a);
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(a.runs());
        a.kill();
        assert!(!serde_json::to_string(&got(dir.path())).unwrap().contains(r#""what":"stop""#), "{word}");
    }
}

#[test]
fn chats_that_dont_start() {
    let dir = tempfile::tempdir().unwrap();
    let (code, error) = start(dir.path(), &json!({}), true).end();
    assert!(code == Some(1) && error.contains("No conversation found"), "{error}");
    start(dir.path(), &json!({}), false).end();
    let (code, error) = start(dir.path(), &json!({}), false).end();
    assert!(code == Some(1) && error.contains("already in use"), "{error}");
    let (code, error) = start(dir.path(), &json!({ "wont_start": "no licence" }), true).end();
    assert!(code == Some(1) && error.contains("no licence"), "{error}");
    let mut a = start(dir.path(), &json!({ "signed_out": true }), true);
    say(&mut a, "m", "hi");
    assert_eq!(result(&mut a)["api_error_status"], 401);
}

/// What the engine's crash tests lean on: every number once, also after the input is closed, and fast.
#[test]
fn counts_to_ten_thousand() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = start(dir.path(), &json!({ "turns": [{ "when": "fast", "do": [{ "count": { "to": 1000, "per_block": 100 } }] }, { "do": [{ "count": { "to": 10_000, "per_block": 100 } }] }] }), false);
    // Again until it was fast once: on a busy PC others take the processor. One that sleeps at each number never is.
    let began = Instant::now();
    loop {
        let from = Instant::now();
        say(&mut a, "f", "fast");
        result(&mut a);
        if from.elapsed().as_millis() < 1500 { break }
        assert!(began.elapsed().as_secs() < 300, "a thousand still take {:?}", from.elapsed());
    }
    a.until("the end of the message", |v| v["state"] == "completed");
    a.said.clear();
    say(&mut a, "m", "count");
    assert_eq!(a.end().0, Some(0));
    let blocks: Vec<&str> = a.said.iter().filter(|v| v["type"] == "assistant").map(|v| v["message"]["content"][0]["text"].as_str().unwrap()).collect();
    let numbers: Vec<u64> = blocks.iter().flat_map(|b| b.lines()).map(|n| n.parse().unwrap()).collect();
    assert!(blocks.len() == 100 && numbers.iter().copied().eq(1..=10_000), "{} blocks, {} numbers", blocks.len(), numbers.len());
}
