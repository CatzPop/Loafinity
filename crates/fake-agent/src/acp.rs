//! ACP version 1, and with `grok` the extras Grok Build 2.0.25 sent on 2026-12-26 (`docs/agents.md`). What was never seen, and so
//! may differ from a real one, is marked "not seen".

use crate::{options::Options, out::{self, new_id, now_ms}, player::*, script::*};
use serde_json::{Value, json};
use std::{collections::{BTreeMap, VecDeque}, fs::File, io::Write, path::PathBuf};

const NOT_FOUND: i64 = -32601;
const BAD_PARAMS: i64 = -32602;
const NO_SUCH_CHAT: i64 = -32002;
const SIGN_IN: i64 = -32000;
const BUSY: i64 = -32600;
const INTERNAL: i64 = -32603;
const EFFORTS: [&str; 3] = ["low", "medium", "high"];
const MODES: [&str; 2] = ["default", "plan"];

pub struct Acp {
    grok: bool,
    signed_out: bool,
    bare: bool,
    version: String,
    models: Vec<String>,
    model: String,
    effort: String,
    mode: String,
    limits: BTreeMap<String, f64>,
    dir: PathBuf,
    /// Its own file, not a real agent's: ACP gives the history by `session/load`.
    chat: Option<(String, File)>,
    asked: u64,
    turn: Turn,
}

#[derive(Default)]
struct Turn {
    request: Value,
    prompt: Option<String>,
    tokens: Tokens,
    began: u64,
    block: Option<(Kind, String)>,
    tool: Option<Value>,
    /// Answers of the model, counted as in the Claude dialect, and whether one is going on.
    calls: u64,
    in_call: bool,
}

impl Acp {
    pub fn new(o: &Options, s: &Script) -> Self {
        Self {
            grok: s.grok, signed_out: s.signed_out, bare: s.bare, version: s.version.clone().unwrap_or_else(|| "2.0.25".into()), models: s.models.clone(), model: s.models[0].clone(), effort: "high".into(), mode: MODES[0].into(),
            limits: s.limits.clone(), dir: o.dir.join("chats"), chat: None, asked: 0, turn: Turn::default(),
        }
    }

    fn file(&self, session: &str) -> PathBuf { self.dir.join(format!("{session}.jsonl")) }
    fn id(&self) -> &str { self.chat.as_ref().map_or("", |c| &c.0) }

    fn answer(&self, id: &Value, r: Result<Value, (i64, String)>) {
        out::say(&match r { Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }), Err((code, m)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": m } }) })
    }
    fn notify(&self, method: &str, params: Value) { out::say(&json!({ "jsonrpc": "2.0", "method": method, "params": params })) }
    fn update(&self, update: Value) {
        let mut p = json!({ "sessionId": self.id(), "update": update });
        if self.grok && let Some(id) = &self.turn.prompt { p["_meta"] = json!({ "promptId": id, "turnStartMs": self.turn.began }); }
        self.notify("session/update", p)
    }
    /// One of Grok's own. Other agents: nothing.
    fn extra(&self, method: &str, more: Value) {
        if !self.grok { return }
        let mut p = json!({ "sessionId": self.id() });
        for (k, v) in more.as_object().into_iter().flatten() { p[k] = v.clone(); }
        self.notify(method, p)
    }
    fn line(&self, waiting: &VecDeque<Msg>, running: Option<&str>) {
        let entries: Vec<_> = waiting.iter().enumerate().map(|(i, m)| json!({ "id": m.id, "version": 0, "kind": "prompt", "text": m.text, "position": i })).collect();
        let mut v = json!({ "entries": entries });
        if let Some(id) = running { v["runningPromptId"] = json!(id); v["runningKind"] = json!("prompt"); }
        self.extra("_x.ai/queue/changed", v)
    }

    fn write(&mut self, text: &str) {
        let Some((_, f)) = &mut self.chat else { return };
        if let Err(e) = f.write_all(text.as_bytes()) { eprintln!("loaf-fake-agent: the history can't be written: {e}"); std::process::exit(4) }
    }
    fn keep(&mut self, v: Value) { self.write(&format!("{v}\n")) }

    fn options(&self) -> Value {
        let list = |all: &[String]| all.iter().map(|v| json!({ "value": v, "name": v })).collect::<Vec<_>>();
        json!([
            { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": self.model, "options": list(&self.models) },
            { "id": "reasoning_effort", "name": "Reasoning Effort", "category": "thought_level", "type": "select", "currentValue": self.effort, "options": list(&EFFORTS.map(String::from)) },
            { "id": "mode", "name": "Mode", "category": "mode", "type": "select", "currentValue": self.mode, "options": list(&MODES.map(String::from)) },
        ])
    }
    fn state(&self) -> Value {
        let models: Vec<_> = self.models.iter().map(|m| json!({ "modelId": m, "name": m, "description": "Made up", "_meta": { "totalContextTokens": 256_000, "supportsReasoningEffort": true, "reasoningEfforts": EFFORTS.map(|e| json!({ "id": e, "value": e, "label": e })) } })).collect();
        json!({ "modes": { "currentModeId": self.mode, "availableModes": MODES.map(|m| json!({ "id": m, "name": m })) }, "models": { "currentModelId": self.model, "availableModels": models }, "configOptions": self.options() })
    }
    fn auth(&self) -> Value { if self.grok { json!([{ "id": "cached_token", "name": "cached_token" }, { "id": "fake.example", "name": "Fake", "description": "Sign in" }]) } else if self.signed_out { json!([{ "id": "login", "name": "Sign in", "description": "Run `fake login`" }]) } else { json!([]) } }

    fn hello(&self) -> Value {
        let mut v = json!({
            "protocolVersion": 1,
            "agentCapabilities": { "loadSession": true, "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true }, "mcpCapabilities": { "http": false, "sse": false }, "sessionCapabilities": { "resume": {}, "close": {} } },
            "authMethods": self.auth(), "agentInfo": { "name": "loaf-fake-agent", "version": self.version },
        });
        // Seen; by names like this one a client can tell that it is Grok.
        if self.grok { v["agentCapabilities"]["_meta"] = json!({ "x.ai/session/turns/list": true }); }
        if self.grok { v["_meta"] = json!({ "agentVersion": self.version, "defaultAuthMethodId": "cached_token" }); }
        v
    }

    fn open(&mut self, p: &Value, method: &str) -> Result<Value, (i64, String)> {
        if self.signed_out { return Err((SIGN_IN, "Authentication required".into())) }
        if self.chat.is_some() { return Err((BAD_PARAMS, "the fake agent has one chat per process".into())) }
        if !p["cwd"].is_string() || !p["mcpServers"].is_array() { return Err((BAD_PARAMS, "cwd and mcpServers are needed".into())) }
        let new = method == "session/new";
        let session = if new { new_id() } else { p["sessionId"].as_str().unwrap_or_default().to_owned() };
        // The name becomes a file name, so only one we could have given out ourselves.
        let path = self.file(&session);
        if !new && (uuid::Uuid::parse_str(&session).is_err() || !path.exists()) { return Err((NO_SUCH_CHAT, "Resource not found".into())) }
        let failed = |e: std::io::Error| (INTERNAL, format!("the history: {e}"));
        let old = out::read_lines(&path).map_err(failed)?;
        self.chat = Some((session.clone(), out::open_to_add(&path).map_err(failed)?));
        if new { self.keep(json!({ "kind": "chat", "cwd": p["cwd"] })); }
        if method == "session/load" { self.replay(&old); }
        let mut v = if self.bare { json!({}) } else { self.state() };
        if new { v["sessionId"] = json!(session); }
        Ok(v)
    }

    fn replay(&self, old: &[Value]) {
        let again = |mut update: Value, message: Option<&Value>| {
            if let Some(id) = message && self.grok { update["_meta"] = json!({ "messageId": id }); }
            let mut p = json!({ "sessionId": self.id(), "update": update });
            if self.grok { p["_meta"] = json!({ "isReplay": true }); }
            self.notify("session/update", p)
        };
        let ended = |id: &Value, stop: &str| self.extra("_x.ai/session/update", json!({ "update": { "sessionUpdate": "turn_completed", "prompt_id": id, "stop_reason": stop }, "_meta": { "isReplay": true } }));
        let mut open = None;
        for l in old {
            let chunk = |kind: &str| json!({ "sessionUpdate": kind, "content": { "type": "text", "text": l["text"] } });
            match l["kind"].as_str() {
                Some("user") => {
                    if let Some(id) = open.replace(&l["id"]) { ended(id, "interrupted"); }
                    again(chunk("user_message_chunk"), Some(&l["id"]))
                }
                Some("text") => again(chunk("agent_message_chunk"), None),
                Some("thinking") => again(chunk("agent_thought_chunk"), None),
                Some("tool") => again(l["update"].clone(), None),
                Some("end") => { open = None; ended(&l["id"], l["stop"].as_str().unwrap_or_default()) }
                _ => {}
            }
        }
        if let Some(id) = open { ended(id, "interrupted"); }
    }

    fn set(&mut self, id: &Value, what: &str, value: &Value) {
        let known = |all: &[String]| value.as_str().filter(|v| all.iter().any(|a| a == v)).map(str::to_owned);
        let (now, all) = match what { "model" => (&mut self.model, self.models.clone()), "reasoning_effort" => (&mut self.effort, EFFORTS.map(String::from).to_vec()), "mode" => (&mut self.mode, MODES.map(String::from).to_vec()), _ => return self.answer(id, Err((BAD_PARAMS, format!("no option {what}")))) };
        let Some(v) = known(&all) else { return self.answer(id, Err((BAD_PARAMS, format!("no such {what}: {value}")))) };
        *now = v;
        self.answer(id, Ok(json!({ "configOptions": self.options() })));
        self.extra("_x.ai/session_notification", json!({ "update": { "sessionUpdate": "model_changed", "model_id": self.model, "reasoning_effort": self.effort } }));
        self.update(json!({ "sessionUpdate": "config_option_update", "configOptions": self.options() }))
    }

    fn call(&mut self) { if !self.turn.in_call { self.turn.calls += 1; self.turn.in_call = true; } }
    /// Of the whole turn.
    fn used(&self) -> Tokens {
        let (k, n) = (self.turn.tokens, self.turn.calls);
        Tokens { input: k.input * n, cache_read: k.cache_read * n, cache_write: k.cache_write * n, output: if n == 0 { 0 } else { k.output }, thinking: if n == 0 { 0 } else { k.thinking } }
    }
    fn usage(&self) -> Value {
        let k = self.used();
        json!({ "inputTokens": k.input, "outputTokens": k.output, "totalTokens": k.input + k.output, "cachedReadTokens": k.cache_read })
    }
    fn grok_usage(&self) -> Value {
        let k = self.used();
        let mut v = self.usage();
        for (name, n) in [("cacheCreationTokens", k.cache_write), ("reasoningTokens", k.thinking), ("modelCalls", self.turn.calls), ("apiDurationMs", 0)] { v[name] = json!(n); }
        let of_model = v.clone();
        v["modelUsage"] = json!({ (self.model.as_str()): of_model });
        v["numTurns"] = json!(self.turn.calls);
        v
    }
    fn ask_client(&mut self, method: &str, params: &Value) -> String {
        // Counts from 0 in every run, as Grok does: an answer to an old question may look like one to a new question.
        let id = self.asked;
        self.asked += 1;
        out::say(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id.to_string()
    }
}

fn kind_of(tool: &str) -> &str {
    match tool { "Bash" => "execute", "Read" => "read", "Edit" | "Write" => "edit", "Grep" | "Glob" => "search", "WebFetch" | "WebSearch" => "fetch", _ => "other" }
}

impl Talk for Acp {
    const DIALECT: Dialect = Dialect::Acp;
    fn session(&self) -> Option<String> { self.chat.as_ref().map(|c| c.0.clone()) }

    fn read(&mut self, v: &Value, in_turn: bool) -> Input {
        let (id, p) = (&v["id"], &v["params"]);
        let Some(method) = v["method"].as_str() else {
            if id.is_null() || (v["result"].is_null() && v["error"].is_null()) { return Input::Bad }
            let chosen = v["result"]["outcome"]["optionId"].as_str().filter(|_| v["result"]["outcome"]["outcome"] == "selected").unwrap_or("");
            let to = id.as_str().map_or_else(|| id.to_string(), str::to_owned);
            return Input::Answer { to, reply: Reply { allow: matches!(chosen, "allow-once" | "always-allow"), always: chosen == "always-allow", reason: None, said: v.clone() } };
        };
        let here = |s: &Self| s.chat.as_ref().is_some_and(|c| p["sessionId"] == c.0.as_str());
        match method {
            "session/cancel" => return if here(self) { Input::Stop } else { Input::Bad },
            // A notice it doesn't know is no mistake.
            _ if id.is_null() => return Input::Done,
            "initialize" => {
                if !p["protocolVersion"].is_u64() { self.answer(id, Err((BAD_PARAMS, "protocolVersion is needed".into()))); return Input::Bad }
                self.answer(id, Ok(if self.bare { json!({ "protocolVersion": 1 }) } else { self.hello() }));
            }
            "authenticate" => {
                let known = self.auth().as_array().is_some_and(|a| a.iter().any(|m| m["id"] == p["methodId"]));
                self.answer(id, if self.signed_out { Err((SIGN_IN, "Authentication required".into())) } else if known { Ok(json!({})) } else { Err((BAD_PARAMS, "no such way to sign in".into())) });
            }
            "session/new" | "session/load" | "session/resume" => { let r = self.open(p, method); self.answer(id, r); }
            "_x.ai/account/usage" if self.grok => {
                let r = match self.limits.get("week") {
                    Some(used) => json!({ "kind": "planUsage", "plan": "Made-up plan", "period": "weekly", "usedPercent": used, "resetsAtMs": now_ms().div_ceil(604_800_000) * 604_800_000, "onDemand": { "mode": "off", "usedCents": 0 }, "partialFailure": null }),
                    None => Value::Null,
                };
                self.answer(id, Ok(r));
            }
            "session/prompt" | "session/close" | "session/set_config_option" | "session/set_mode" | "session/set_model" if !here(self) => self.answer(id, Err((NO_SUCH_CHAT, "Resource not found".into()))),
            "session/prompt" => {
                let Some(parts) = p["prompt"].as_array() else { self.answer(id, Err((BAD_PARAMS, "prompt is needed".into()))); return Input::Bad };
                let text = parts.iter().filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n");
                let images = parts.iter().filter(|b| b["type"] == "image").count();
                let how = if self.grok && p["_meta"]["sendNow"] == true { How::Now } else { How::AfterTurn };
                return Input::Message(Msg { id: p["_meta"]["promptId"].as_str().map(str::to_owned), text, images, how, request: id.clone() });
            }
            "session/close" => { self.answer(id, Ok(json!({}))); if in_turn { return Input::Stop } }
            "session/set_config_option" => self.set(id, p["configId"].as_str().unwrap_or_default(), &p["value"]),
            "session/set_mode" => self.set(id, "mode", &p["modeId"]),
            "session/set_model" => self.set(id, "model", &p["modelId"]),
            other => self.answer(id, Err((NOT_FOUND, format!("Method not found: {other}")))),
        }
        Input::Done
    }

    fn queued(&mut self, _: &Msg, waiting: &VecDeque<Msg>) { if let Some(id) = self.turn.prompt.clone() { self.line(waiting, Some(&id)) } }
    fn refuse(&mut self, m: &Msg) { self.answer(&m.request, Err((BUSY, "A turn is already running".into()))) }

    fn remember(&mut self, m: &Msg, _: bool, half: bool) {
        let line = json!({ "kind": "user", "text": m.text, "id": m.id });
        if half { self.write(out::half_way(&line.to_string(), m.id.as_deref())) } else { self.keep(line) }
    }

    fn begin(&mut self, m: &Msg, waiting: &VecDeque<Msg>, tokens: Tokens) {
        self.turn = Turn { request: m.request.clone(), prompt: m.id.clone(), tokens, began: now_ms(), ..Turn::default() };
        self.line(waiting, m.id.as_deref());
    }
    fn joined(&mut self, _: &Msg) { unreachable!("a script for ACP can't say so") }

    fn piece(&mut self, kind: Kind, piece: &str) {
        if self.turn.block.as_ref().is_some_and(|b| b.0 != kind) { self.end_block(); }
        self.call();
        self.turn.block.get_or_insert_with(|| (kind, String::new())).1.push_str(piece);
        let name = match kind { Kind::Text => "agent_message_chunk", Kind::Thinking => "agent_thought_chunk" };
        self.update(json!({ "sessionUpdate": name, "content": { "type": "text", "text": piece } }))
    }
    /// ACP doesn't say where a block ends, so two in a row look like one.
    fn end_block(&mut self) {
        if let Some((kind, text)) = self.turn.block.take() { self.keep(json!({ "kind": match kind { Kind::Text => "text", Kind::Thinking => "thinking" }, "text": text })) }
    }

    fn tool(&mut self, t: &Tool, asks: bool) {
        self.end_block();
        self.call();
        self.turn.in_call = false;
        let title = t.input["command"].as_str().map_or_else(|| t.name.clone(), |c| format!("Execute `{c}`"));
        let mut v = json!({ "sessionUpdate": "tool_call", "toolCallId": format!("call-{}", new_id()), "title": title, "kind": kind_of(&t.name), "status": "pending", "rawInput": t.input });
        if let Some(c) = &t.change { v["locations"] = json!([{ "path": c.path }]); }
        if self.grok { v["_meta"] = json!({ "x.ai/tool": { "version": 1, "name": t.name, "kind": kind_of(&t.name) } }); }
        self.update(v.clone());
        self.turn.tool = Some(v);
        if !asks { self.runs(); }
    }
    fn ask(&mut self, _: &Tool) -> String {
        let mut call = self.turn.tool.clone().unwrap_or_default();
        if let Some(c) = call.as_object_mut() { c.remove("sessionUpdate"); }
        let options = json!([
            { "optionId": "always-allow", "name": "Yes, and don't ask again", "kind": "allow_always" }, { "optionId": "allow-once", "name": "Yes, proceed", "kind": "allow_once" },
            { "optionId": "reject-once", "name": "No", "kind": "reject_once" }, { "optionId": "reject-always", "name": "No, and don't ask again", "kind": "reject_always" },
        ]);
        self.ask_client("session/request_permission", &json!({ "sessionId": self.id(), "toolCall": call, "options": options }))
    }
    fn question(&mut self, _: &Question) -> String { unreachable!("a script for ACP can't say so") }
    fn request(&mut self, method: &str, params: &Value) -> String {
        self.end_block();
        let mut p = if params.is_object() { params.clone() } else { json!({}) };
        if p["sessionId"].is_null() { p["sessionId"] = json!(self.id()); }
        self.ask_client(method, &p)
    }
    fn answered(&mut self, _: &str, reply: &Reply) {
        let Some(call) = self.turn.tool.as_ref().map(|t| t["toolCallId"].clone()) else { return };
        self.extra("_x.ai/session_notification", json!({ "update": { "sessionUpdate": "interaction_resolved", "tool_call_id": call } }));
        if reply.allow { self.runs(); }
    }
    fn tool_ended(&mut self, t: &Tool, denied: Option<&Reply>) {
        let output = if denied.is_some() { "User rejected the execution" } else { &t.output };
        self.close_tool(output, denied.is_some() || t.failed, t.change.as_ref().filter(|_| denied.is_none()));
        self.turn.in_call = false;
    }

    fn limits(&mut self, now: &BTreeMap<String, f64>) { self.limits = now.clone(); }

    fn end(&mut self, end: &End, waiting: &VecDeque<Msg>) {
        self.end_block();
        self.close_tool("Cancelled", true, None);
        let stop = match end { End::Finished => "end_turn", End::Failed(_) => "error", _ => "cancelled" };
        let prompt = json!(self.turn.prompt);
        self.keep(json!({ "kind": "end", "id": prompt, "stop": stop }));

        // A no counts its tokens, a stop doesn't. [seen]
        let counted = matches!(end, End::Finished | End::Denied);
        // How full the chat is: what the last answer read and wrote. Each one before it wrote one, as in the Claude dialect.
        let (k, full) = (self.used(), self.turn.tokens.input + self.turn.tokens.output.saturating_sub(self.turn.calls.saturating_sub(1)).max(1));
        if counted && !self.grok { self.update(json!({ "sessionUpdate": "usage_update", "used": full, "size": 256_000 })); }
        let mut done = json!({ "sessionUpdate": "turn_completed", "prompt_id": prompt, "stop_reason": stop, "elapsed_ms": now_ms().saturating_sub(self.turn.began) });
        if counted { done["usage"] = self.grok_usage(); }
        let why = match end { End::Denied => Some("PermissionRejected"), End::Stopped | End::BrokenInto => Some("MidTurnAbort"), _ => None };
        self.extra("_x.ai/session_notification", json!({ "update": done, "_meta": { "cancellationCategory": why } }));
        self.extra("_x.ai/session/prompt_complete", json!({ "promptId": prompt, "stopReason": stop, "agentResult": null, "cancellationCategory": why }));
        self.line(waiting, None);

        let result = match end {
            // Not seen.
            End::Failed(f) => Err((if f.why == Why::SignIn { SIGN_IN } else { INTERNAL }, f.reason.clone())),
            _ if self.grok => {
                let mut m = json!({ "sessionId": self.id(), "promptId": prompt, "requestId": prompt, "modelId": self.model, "totalTokens": if counted { full } else { 0 }, "cancellationCategory": why });
                if counted {
                    for (name, n) in [("inputTokens", k.input), ("outputTokens", k.output), ("cachedReadTokens", k.cache_read), ("reasoningTokens", k.thinking)] { m[name] = json!(n); }
                    m["usage"] = self.grok_usage();
                }
                if matches!(end, End::BrokenInto) { m["cancelTrigger"] = json!("send_now"); }
                Ok(json!({ "stopReason": stop, "_meta": m }))
            }
            _ => {
                let mut r = json!({ "stopReason": stop });
                if counted { r["usage"] = self.usage(); r["usage"]["cachedWriteTokens"] = json!(k.cache_write); r["usage"]["thoughtTokens"] = json!(k.thinking); }
                Ok(r)
            }
        };
        self.answer(&self.turn.request, result);
        self.turn = Turn::default();
    }
}

impl Acp {
    fn runs(&self) {
        if let Some(t) = &self.turn.tool { self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": t["toolCallId"], "status": "in_progress" })) }
    }
    /// The tool that is still open, if one is. Only now it goes into the history: a crash before leaves no trace of it. [seen]
    fn close_tool(&mut self, output: &str, failed: bool, change: Option<&Change>) {
        let Some(mut t) = self.turn.tool.take() else { return };
        let mut content = vec![json!({ "type": "content", "content": { "type": "text", "text": output } })];
        if let Some(c) = change { content.push(json!({ "type": "diff", "path": c.path, "oldText": c.old, "newText": c.new })); }
        let status = if failed { "failed" } else { "completed" };
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": t["toolCallId"], "status": status, "content": content, "rawOutput": { "output": output } }));
        t["status"] = json!(status);
        t["content"] = json!(content);
        self.keep(json!({ "kind": "tool", "update": t }));
    }
}
