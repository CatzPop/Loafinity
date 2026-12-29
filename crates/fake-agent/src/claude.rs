//! Claude Code's lines, as recorded on 2026-12-26 from version 2.1.354 (`docs/agents.md`). What was never seen, and so may differ
//! from the real one, is marked "not seen".

use crate::{options::Options, out::{self, new_id, now_text}, player::*, script::*};
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::{collections::{BTreeMap, HashSet, VecDeque}, fs::File, io::Write, path::{Path, PathBuf}, time::Instant};

/// Where Claude keeps a chat, below the user's own folder.
pub fn history_file(home: &Path, cwd: &Path, session: &str) -> PathBuf {
    let folder: String = cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    home.join(".claude").join("projects").join(folder).join(format!("{session}.jsonl"))
}

pub struct Claude {
    session: String,
    cwd: String,
    version: String,
    models: Vec<String>,
    refuses: Option<String>,
    model: String,
    mode: String,
    /// `--include-partial-messages`
    pieces: bool,
    /// `--replay-user-messages`
    replay: bool,
    limits: BTreeMap<String, f64>,
    key: bool,
    history: File,
    /// Message ids in the history. A message that came twice is in it once, but is done twice. [seen]
    known: HashSet<String>,
    parent: Value,
    /// Of this process, as in `modelUsage`.
    used: Tokens,
    results: u64,
    turn: Turn,
}

#[derive(Default)]
struct Turn {
    messages: Vec<String>,
    tokens: Tokens,
    calls: u64,
    call: Option<Call>,
    tool: Option<Running>,
    /// What waits for an answer.
    ask: Option<String>,
    last_text: String,
    denied: Vec<Value>,
    began: Option<Instant>,
}

/// One answer of the model: `message_start` to `message_stop`.
struct Call { id: String, usage: Value, index: u64, block: Option<(Kind, String)>, /** For the history, which gets it at the end. */ said: Vec<Value> }

struct Running { id: String, name: String, input: Value }

impl Claude {
    pub fn new(o: &Options, s: &Script) -> Result<Self> {
        let resume = o.value("--resume").or_else(|| o.value("-r"));
        let session = resume.clone().or_else(|| o.value("--session-id")).unwrap_or_else(new_id);
        let path = history_file(&o.home, &o.cwd, &session);
        if resume.is_some() && !path.exists() { bail!("No conversation found with session ID: {session}") }
        if resume.is_none() && path.exists() { bail!("Session ID {session} is already in use.") }
        let old = out::read_lines(&path)?;
        let known = old.iter().filter(|l| l["type"] == "user").filter_map(|l| l["uuid"].as_str().map(str::to_owned)).collect();
        let parent = old.iter().rev().find(|l| l["type"] == "user" || l["type"] == "assistant").map_or(Value::Null, |l| l["uuid"].clone());
        Ok(Self {
            cwd: o.cwd.to_string_lossy().into_owned(), version: s.version.clone().unwrap_or_else(|| "2.1.354".into()), models: s.models.clone(), refuses: s.refuses.clone(), model: o.value("--model").unwrap_or_else(|| s.models[0].clone()),
            mode: o.value("--permission-mode").unwrap_or_else(|| "default".into()), pieces: o.has("--include-partial-messages"), replay: o.has("--replay-user-messages"), limits: s.limits.clone(), key: s.key,
            history: out::open_to_add(&path)?, known, parent, used: Tokens { input: 0, output: 0, cache_read: 0, cache_write: 0, thinking: 0 }, results: 0, turn: Turn::default(), session,
        })
    }

    /// Every line has the chat and an id of its own.
    fn line(&self, mut v: Value) {
        v["session_id"] = json!(self.session);
        if v["uuid"].is_null() { v["uuid"] = json!(new_id()); }
        out::say(&v)
    }
    fn control(&self, id: &Value, r: Result<Value, String>) {
        out::say(&json!({ "type": "control_response", "response": match r {
            Ok(Value::Null) => json!({ "subtype": "success", "request_id": id }),
            Ok(v) => json!({ "subtype": "success", "request_id": id, "response": v }),
            Err(e) => json!({ "subtype": "error", "request_id": id, "error": e }),
        } }))
    }
    fn lifecycle(&self, message: &str, state: &str) { self.moved(message, state, false) }
    fn moved(&self, message: &str, state: &str, idle: bool) {
        let mut v = json!({ "type": "command_lifecycle", "command_uuid": message, "state": state, "written_at": now_text() });
        if idle { v["idle"] = json!(true); }
        self.line(v)
    }
    fn event(&self, event: Value) {
        if self.pieces { self.line(json!({ "type": "stream_event", "event": event, "parent_tool_use_id": null, "api_message_id": self.turn.call.as_ref().map(|c| &c.id) })) }
    }

    fn keep(&mut self, mut v: Value) {
        v["sessionId"] = json!(self.session);
        v["timestamp"] = json!(now_text());
        self.write(&format!("{v}\n"))
    }
    /// A line of the talk itself: each names the one before it.
    fn keep_talk(&mut self, mut v: Value) {
        v["parentUuid"] = std::mem::replace(&mut self.parent, v["uuid"].clone());
        for (k, x) in [("isSidechain", json!(false)), ("cwd", json!(self.cwd)), ("version", json!(self.version))] { v[k] = x; }
        self.keep(v)
    }
    fn write(&mut self, text: &str) {
        if let Err(e) = self.history.write_all(text.as_bytes()) { eprintln!("loaf-fake-agent: the history can't be written: {e}"); std::process::exit(4) }
    }

    /// What this call read and wrote. What is left of the output counts for the last one.
    fn usage(&self, last: bool) -> Value {
        let k = self.turn.tokens;
        let output = if last { self.turn.tokens.output.saturating_sub(self.turn.calls.saturating_sub(1)).max(1) } else { 1 };
        let thinking = if last { self.turn.tokens.thinking.min(output) } else { 0 };
        json!({ "input_tokens": k.input - k.cache_read - k.cache_write, "cache_creation_input_tokens": k.cache_write, "cache_read_input_tokens": k.cache_read, "output_tokens": output, "output_tokens_details": { "thinking_tokens": thinking } })
    }
    fn message(&self, content: Value) -> Value {
        let (id, usage) = self.turn.call.as_ref().map_or((String::new(), Value::Null), |c| (c.id.clone(), c.usage.clone()));
        json!({ "model": self.model, "id": id, "type": "message", "role": "assistant", "content": content, "stop_reason": null, "stop_sequence": null, "usage": usage })
    }
    fn call(&mut self) -> &mut Call {
        if self.turn.call.is_none() {
            self.turn.calls += 1;
            let usage = self.usage(false);
            self.turn.call = Some(Call { id: format!("msg_fake{}", uuid::Uuid::new_v4().simple()), usage, index: 0, block: None, said: vec![] });
            self.event(json!({ "type": "message_start", "message": self.message(json!([])) }));
        }
        self.turn.call.as_mut().expect("made above")
    }
    /// A finished block goes out whole, and later into the history.
    fn whole(&mut self, block: Value, cut: bool) {
        let uuid = new_id();
        let mut v = json!({ "type": "assistant", "message": self.message(json!([block])), "parent_tool_use_id": null, "uuid": uuid, "timestamp": now_text() });
        if cut { v["aborted"] = json!(true); }
        self.line(v);
        let index = self.call().index;
        self.event(json!({ "type": "content_block_stop", "index": index }));
        let kept = json!({ "type": "assistant", "uuid": uuid, "message": self.message(json!([block])) });
        let c = self.call();
        c.index += 1;
        c.said.push(kept);
    }
    fn close_block(&mut self, cut: bool) {
        let Some((kind, text)) = self.turn.call.as_mut().and_then(|c| c.block.take()) else { return };
        if kind == Kind::Text { self.turn.last_text = text.clone(); }
        self.whole(match kind { Kind::Text => json!({ "type": "text", "text": text }), Kind::Thinking => json!({ "type": "thinking", "thinking": text, "signature": "made-up" }) }, cut);
    }
    fn close_call(&mut self, reason: Option<&str>) {
        self.close_block(reason.is_none());
        if self.turn.call.is_none() { return }
        let usage = self.usage(reason.is_some_and(|r| r != "tool_use"));
        self.event(json!({ "type": "message_delta", "delta": { "stop_reason": reason, "stop_sequence": null }, "usage": usage }));
        self.event(json!({ "type": "message_stop" }));
        for mut v in self.turn.call.take().map_or(vec![], |c| c.said) {
            v["message"]["stop_reason"] = json!(reason);
            v["message"]["usage"] = usage.clone();
            self.keep_talk(v);
        }
        // Seen: by itself, in each turn that used a tool, and in no other.
        if reason == Some("tool_use") { self.limits_line(); }
    }

    fn use_tool(&mut self, name: &str, input: Value) {
        self.end_block();
        let id = format!("toolu_fake{}", uuid::Uuid::new_v4().simple());
        let index = self.call().index;
        self.event(json!({ "type": "content_block_start", "index": index, "content_block": { "type": "tool_use", "id": id, "name": name, "input": {} } }));
        self.event(json!({ "type": "content_block_delta", "index": index, "delta": { "type": "input_json_delta", "partial_json": "" } }));
        self.event(json!({ "type": "content_block_delta", "index": index, "delta": { "type": "input_json_delta", "partial_json": input.to_string() } }));
        self.whole(json!({ "type": "tool_use", "id": id, "name": name, "input": input }), false);
        self.turn.tool = Some(Running { id, name: name.into(), input });
    }
    fn ask_for(&mut self, more: Value) -> String {
        let to = new_id();
        self.turn.ask = Some(to.clone());
        if let Some(t) = &self.turn.tool {
            let mut request = json!({ "subtype": "can_use_tool", "tool_name": t.name, "display_name": t.name, "input": t.input, "tool_use_id": t.id });
            for (k, v) in more.as_object().into_iter().flatten() { request[k] = v.clone(); }
            out::say(&json!({ "type": "control_request", "request_id": to, "request": request }));
        }
        // Seen: only now does the model's answer end, and get into the history. So a crash with an open approval may leave no trace of it.
        self.close_call(Some("tool_use"));
        to
    }
    fn tool_result(&mut self, t: &Running, text: &str, bad: bool, details: Value) {
        let uuid = new_id();
        let message = json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": t.id, "content": text, "is_error": bad }] });
        self.line(json!({ "type": "user", "message": message, "parent_tool_use_id": null, "uuid": uuid, "timestamp": now_text(), "tool_use_result": details }));
        self.keep_talk(json!({ "type": "user", "uuid": uuid, "message": message, "toolUseResult": details }));
    }

    fn limits_line(&self) {
        // The real one names the week `seven_day`, counts from 0 to 1, and says nothing where it knows nothing.
        let windows: Map<String, Value> = self.limits.iter().map(|(k, p)| (window(k).into(), json!({ "utilization": p / 100.0, "resetsAt": resets(), "status": "allowed" }))).collect();
        if !windows.is_empty() {
            self.line(json!({ "type": "rate_limit_event", "rate_limit_info": { "status": "allowed", "resetsAt": resets(), "rateLimitType": "five_hour", "unifiedWindows": windows }, "written_at": now_text() }))
        }
    }
    fn model_usage(&self, k: Tokens) -> Value {
        json!({ (self.model.as_str()): { "inputTokens": k.input - k.cache_read - k.cache_write, "outputTokens": k.output, "cacheReadInputTokens": k.cache_read, "cacheCreationInputTokens": k.cache_write, "thinkingTokens": k.thinking, "contextWindow": 200_000, "costUSD": 0.0 } })
    }
}

fn window(k: &str) -> &str { if k == "week" { "seven_day" } else { k } }
/// In seconds; a round number, five hours from now at most.
fn resets() -> u64 { (out::now_ms() / 1000).div_ceil(18_000) * 18_000 }

/// All of the old text out, all of the new in.
fn patch(c: &Change) -> Value {
    let lines: Vec<_> = c.old.lines().map(|l| format!("-{l}")).chain(c.new.lines().map(|l| format!("+{l}"))).collect();
    json!([{ "oldStart": 1, "oldLines": c.old.lines().count(), "newStart": 1, "newLines": c.new.lines().count(), "lines": lines }])
}

fn text_of(content: &Value) -> (String, usize) {
    match content {
        Value::String(s) => (s.clone(), 0),
        v => {
            let parts = v.as_array().map_or(&[][..], |a| a);
            (parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n"), parts.iter().filter(|p| p["type"] == "image").count())
        }
    }
}

impl Talk for Claude {
    const DIALECT: Dialect = Dialect::Claude;
    fn session(&self) -> Option<String> { Some(self.session.clone()) }

    fn read(&mut self, v: &Value, _in_turn: bool) -> Input {
        match v["type"].as_str() {
            Some("user") => {
                let (text, images) = text_of(&v["message"]["content"]);
                let how = match v["priority"].as_str() { Some("now") => How::Now, Some("later") => How::AfterTurn, _ => How::InTurn };
                Input::Message(Msg { id: v["uuid"].as_str().map(str::to_owned), text, images, how, request: Value::Null })
            }
            Some("control_response") => {
                let r = &v["response"];
                let Some(to) = r["request_id"].as_str() else { return Input::Bad };
                let a = &r["response"];
                let always = a["updatedPermissions"].as_array().is_some_and(|p| !p.is_empty());
                Input::Answer { to: to.into(), reply: Reply { allow: a["behavior"] == "allow", always, reason: a["message"].as_str().map(str::to_owned), said: r.clone() } }
            }
            Some("control_request") => {
                let (id, r) = (&v["request_id"], &v["request"]);
                let set = |to: &mut String, name: &str| match r[name].as_str() { Some(s) => { *to = s.into(); Ok(Value::Null) } None => Err(format!("{name} is missing")) };
                let answer = match r["subtype"].as_str() {
                    Some("interrupt") => { self.control(id, Ok(Value::Null)); return Input::Stop }
                    Some("initialize") if self.refuses.is_some() => Err(self.refuses.clone().unwrap_or_default()),
                    Some("initialize") => {
                        let models: Vec<_> = self.models.iter().map(|m| json!({ "value": m, "resolvedModel": m, "displayName": m, "description": "Made up", "supportsEffort": true, "supportedEffortLevels": ["low", "medium", "high"] })).collect();
                        Ok(json!({ "commands": [], "agents": [], "output_style": "default", "models": models, "account": { "email": "someone@example.com", "subscriptionType": "Made-up plan" }, "pid": std::process::id(), "claude_code_version": self.version }))
                    }
                    Some("set_model") => set(&mut self.model, "model"),
                    Some("set_permission_mode") => set(&mut self.mode, "mode"),
                    // How the effort is changed.
                    Some("apply_flag_settings") => Ok(Value::Null),
                    Some("get_usage") => {
                        let limits: Map<String, Value> = self.limits.iter().map(|(k, p)| (window(k).into(), json!({ "utilization": p, "resets_at": out::iso(resets() * 1000) }))).collect();
                        Ok(json!({ "session": { "model_usage": self.model_usage(self.used) }, "rate_limits_available": !limits.is_empty(), "rate_limits": limits }))
                    }
                    other => Err(format!("Unsupported control request subtype: {}", other.unwrap_or("none"))),
                };
                self.control(id, answer);
                Input::Done
            }
            _ => Input::Bad,
        }
    }

    fn queued(&mut self, m: &Msg, _: &VecDeque<Msg>) {
        if let Some(id) = &m.id { self.lifecycle(id, "queued"); }
        // Without the id: after a crash here the history has the text, but can't say which message it was. [seen]
        self.keep(json!({ "type": "queue-operation", "operation": "enqueue", "content": m.text }));
    }
    fn refuse(&mut self, _: &Msg) { unreachable!("a script for Claude can't say so") }

    fn remember(&mut self, m: &Msg, joined: bool, half: bool) {
        let id = m.id.clone().unwrap_or_else(new_id);
        // Seen: a message that joined a turn is no `user` line, and has its id in another place.
        let line = if joined {
            json!({ "type": "attachment", "uuid": new_id(), "attachment": { "type": "queued_command", "prompt": m.text, "source_uuid": id, "commandMode": "prompt" } })
        } else {
            json!({ "type": "user", "message": { "role": "user", "content": m.text }, "uuid": id, "promptSource": "sdk" })
        };
        if half {
            let mut line = line;
            line["sessionId"] = json!(self.session);
            return self.write(out::half_way(&line.to_string(), Some(&id)));
        }
        if joined {
            self.keep_talk(line);
            self.keep(json!({ "type": "queue-operation", "operation": "remove", "content": m.text, "reason": "absorbed_mid_turn", "commandUuid": id }));
        } else {
            self.keep(json!({ "type": "queue-operation", "operation": "dequeue" }));
            if self.known.insert(id) { self.keep_talk(line); }
        }
    }

    fn begin(&mut self, m: &Msg, _: &VecDeque<Msg>, tokens: Tokens) {
        self.turn = Turn { messages: m.id.iter().cloned().collect(), tokens, began: Some(Instant::now()), ..Turn::default() };
        if let Some(id) = &m.id { self.lifecycle(id, "started"); }
        self.line(json!({ "type": "system", "subtype": "init", "cwd": self.cwd, "tools": ["Bash", "Read", "Edit", "AskUserQuestion"], "mcp_servers": [], "model": self.model, "permissionMode": self.mode, "slash_commands": [], "apiKeySource": if self.key { "ANTHROPIC_API_KEY" } else { "none" }, "claude_code_version": self.version, "output_style": "default", "user_message_uuids": self.turn.messages, "written_at": now_text() }));
        self.line(json!({ "type": "system", "subtype": "status", "status": "requesting", "user_message_uuids": self.turn.messages, "written_at": now_text() }));
        self.echo(m);
    }
    fn joined(&mut self, m: &Msg) {
        self.echo(m);
        if let Some(id) = &m.id { self.lifecycle(id, "started"); self.turn.messages.push(id.clone()); }
    }

    fn piece(&mut self, kind: Kind, piece: &str) {
        if self.call().block.as_ref().is_some_and(|b| b.0 != kind) { self.close_block(false); }
        let c = self.call();
        let (index, new) = (c.index, c.block.is_none());
        c.block.get_or_insert_with(|| (kind, String::new())).1.push_str(piece);
        let (empty, delta) = match kind {
            Kind::Text => (json!({ "type": "text", "text": "" }), json!({ "type": "text_delta", "text": piece })),
            Kind::Thinking => (json!({ "type": "thinking", "thinking": "", "signature": "" }), json!({ "type": "thinking_delta", "thinking": piece })),
        };
        if new { self.event(json!({ "type": "content_block_start", "index": index, "content_block": empty })); }
        self.event(json!({ "type": "content_block_delta", "index": index, "delta": delta }));
    }
    fn end_block(&mut self) { self.close_block(false) }

    fn tool(&mut self, t: &Tool, asks: bool) {
        let input = match (&t.input, &t.change) { (Value::Null, Some(c)) => json!({ "file_path": c.path, "old_string": c.old, "new_string": c.new }), (Value::Null, None) => json!({}), (i, _) => i.clone() };
        self.use_tool(&t.name, input);
        if !asks { self.close_call(Some("tool_use")); }
    }
    fn ask(&mut self, t: &Tool) -> String {
        self.ask_for(json!({ "permission_suggestions": [{ "type": "addRules", "rules": [{ "toolName": t.name }], "behavior": "allow", "destination": "session" }] }))
    }
    // Not seen; as Catz Code reads it.
    fn question(&mut self, q: &Question) -> String {
        let options: Vec<_> = q.options.iter().map(|o| json!({ "label": o, "description": "" })).collect();
        self.use_tool("AskUserQuestion", json!({ "questions": [{ "question": q.text, "header": "Question", "options": options, "multiSelect": q.several }] }));
        self.ask_for(Value::Null)
    }
    fn request(&mut self, method: &str, params: &Value) -> String {
        self.end_block();
        let (to, mut request): (String, Value) = (new_id(), if params.is_object() { params.clone() } else { json!({}) });
        request["subtype"] = json!(method);
        self.turn.ask = Some(to.clone());
        out::say(&json!({ "type": "control_request", "request_id": to, "request": request }));
        to
    }
    /// Seen: it says the answer back.
    fn answered(&mut self, _: &str, reply: &Reply) {
        self.turn.ask = None;
        out::say(&json!({ "type": "control_response", "response": reply.said }));
    }
    fn tool_ended(&mut self, t: &Tool, denied: Option<&Reply>) {
        // Something may have been said meanwhile.
        self.close_call(Some("tool_use"));
        let Some(r) = self.turn.tool.take() else { return };
        if let Some(d) = denied {
            let why = d.reason.clone().unwrap_or_else(|| "Denied".into());
            self.turn.denied.push(json!({ "tool_name": r.name, "tool_use_id": r.id, "tool_input": r.input }));
            return self.tool_result(&r, &why, true, json!(format!("Error: {why}")));
        }
        if r.name == "AskUserQuestion" { return self.tool_result(&r, "The user has answered.", false, Value::Null) }
        let details = match &t.change { Some(c) => json!({ "filePath": c.path, "oldString": c.old, "newString": c.new, "structuredPatch": patch(c) }), None => json!({ "stdout": if t.failed { "" } else { &t.output }, "stderr": if t.failed { &t.output } else { "" }, "interrupted": false }) };
        self.tool_result(&r, &t.output, t.failed, details)
    }

    fn limits(&mut self, now: &BTreeMap<String, f64>) { self.limits = now.clone(); self.limits_line() }

    fn end(&mut self, end: &End, waiting: &VecDeque<Msg>) {
        let stopped = matches!(end, End::Stopped | End::BrokenInto);
        self.close_call(if stopped { None } else { Some("end_turn") });
        // Both not seen: a stop was only tried in the middle of a text.
        if let Some(to) = self.turn.ask.take() { out::say(&json!({ "type": "control_cancel_request", "request_id": to })); }
        if let Some(t) = self.turn.tool.take() { self.tool_result(&t, "The user doesn't want to proceed with this tool use.", true, json!("Error: interrupted")); }
        if stopped {
            let (uuid, message) = (new_id(), json!({ "role": "user", "content": [{ "type": "text", "text": "[Request interrupted by user]" }] }));
            self.line(json!({ "type": "user", "message": message, "parent_tool_use_id": null, "uuid": uuid, "timestamp": now_text() }));
            self.keep_talk(json!({ "type": "user", "uuid": uuid, "message": message }));
        }
        let mut status = Value::Null;
        if let End::Failed(f) = end {
            // Not seen; the words for `error` are the ones Catz Code goes by.
            let (error, code) = match f.why { Why::Limit => ("rate_limit", 429), Why::SignIn => ("authentication_failed", 401), Why::Other => ("server_error", 500) };
            status = json!(code);
            self.turn.last_text = f.reason.clone();
            let (uuid, message) = (new_id(), json!({ "model": "<synthetic>", "id": new_id(), "type": "message", "role": "assistant", "content": [{ "type": "text", "text": f.reason }], "stop_reason": "stop_sequence", "usage": { "input_tokens": 0, "output_tokens": 0 } }));
            self.line(json!({ "type": "assistant", "message": message, "parent_tool_use_id": null, "uuid": uuid, "error": error }));
            self.keep_talk(json!({ "type": "assistant", "uuid": uuid, "message": message, "error": error, "isApiErrorMessage": true }));
        }

        // What joined is done before the result, the message that started the turn after it. [seen]
        for id in self.turn.messages.iter().skip(1) { self.lifecycle(id, if stopped { "cancelled" } else { "completed" }); }
        let none = Tokens { input: 0, output: 0, cache_read: 0, cache_write: 0, thinking: 0 };
        let (k, n) = (self.turn.tokens, self.turn.calls);
        let k = if n == 0 { none } else { Tokens { input: k.input * n, cache_read: k.cache_read * n, cache_write: k.cache_write * n, ..k } };
        let u = &mut self.used;
        (u.input, u.output, u.cache_read, u.cache_write, u.thinking) = (u.input + k.input, u.output + k.output, u.cache_read + k.cache_read, u.cache_write + k.cache_write, u.thinking + k.thinking);
        // Seen: the result of a stopped turn counts nothing, but its `modelUsage` does.
        let told = if stopped { none } else { k };
        let mut v = json!({
            "type": "result", "subtype": if stopped { "error_during_execution" } else { "success" }, "is_error": stopped || !status.is_null(), "api_error_status": status,
            "stop_reason": if stopped { Value::Null } else { json!("end_turn") }, "terminal_reason": if stopped { "aborted_streaming" } else { "completed" }, "num_turns": self.turn.calls.max(1),
            "duration_ms": self.turn.began.map_or(0, |b| b.elapsed().as_millis() as u64), "total_cost_usd": 0.0, "permission_denials": self.turn.denied, "result_index": self.results, "queued_turn_count": 0,
            "usage": { "input_tokens": told.input - told.cache_read - told.cache_write, "cache_creation_input_tokens": told.cache_write, "cache_read_input_tokens": told.cache_read, "output_tokens": told.output, "output_tokens_details": { "thinking_tokens": told.thinking } },
            "modelUsage": self.model_usage(self.used), "model_usage_since_last_result": self.model_usage(k),
            "user_message_uuid": self.turn.messages.first(), "user_message_uuids": self.turn.messages, "written_at": now_text(),
        });
        if stopped { v["errors"] = json!(["[made up] stopped"]) } else { v["result"] = json!(self.turn.last_text) }
        self.line(v);
        self.results += 1;
        // `idle` only here: whoever reads it takes the turn for over. [seen]
        if let Some(id) = self.turn.messages.first() { self.moved(id, if stopped { "cancelled" } else { "completed" }, stopped && waiting.is_empty()); }
    }
}

impl Claude {
    fn echo(&self, m: &Msg) {
        if self.replay { self.line(json!({ "type": "user", "message": { "role": "user", "content": m.text }, "parent_tool_use_id": null, "uuid": m.id, "timestamp": now_text(), "isReplay": true })) }
    }
}

#[cfg(test)]
mod tests {
    // The name of a real folder, with made-up parts.
    #[test]
    fn where_the_history_is() {
        let f = super::history_file("H".as_ref(), r"C:\My Work\.a_b".as_ref(), "s");
        assert_eq!(f, std::path::Path::new("H").join(".claude").join("projects").join("C--My-Work--a-b").join("s.jsonl"));
    }
}
