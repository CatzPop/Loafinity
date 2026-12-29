//! What is going on in one run of Claude Code, and what each line means for it.

use crate::{history, words::{self, text}};
use loaf_core::{Millis, event::*, ids::*, keeper::Said, plugin::*};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::PathBuf};

const ALLOW: &str = "allow";
const ALWAYS: &str = "always";
const DENY: &str = "deny";
// Claude reads these. They are also how a "no" is told apart when the log is played again, so they stay as they are.
const NO: &str = "The user said no.";
const NO_BECAUSE: &str = "The user said no: ";
const SKIPPED: &str = "The user closed this without an answer.";
/// Our request at the start. It costs no tokens and brings the list of models.
const HELLO: &str = "init";

pub struct Claude {
    spec: RunSpec,
    session: Option<SessionId>,
    /// Whether that came from Claude in this run.
    named: bool,
    version: Option<String>,
    abilities: Abilities,
    /// The names in the model list, and the model each stands for now.
    models: BTreeMap<String, String>,
    model: Option<String>,
    mode: String,
    ready: Readiness,
    in_turn: bool,
    /// The user asked to stop this turn.
    stopping: bool,
    /// How the last turn ended; and whether work in the background went on after it.
    ended: Option<TurnEnd>,
    waiting: bool,
    /// Why Claude's last message was an error.
    fault: Option<FailWhy>,
    /// When this run began.
    started: Option<Millis>,
    /// Given to Claude and when, not taken up yet; how often Claude dropped one unread; and taken up, with whether its part of a turn began.
    sent: BTreeMap<MessageId, Millis>,
    dropped: BTreeMap<MessageId, u32>,
    taken: Vec<(MessageId, bool)>,
    asks: Vec<OpenAsk>,
    /// Gone with the user's stop. They come back if Claude refuses it.
    stopped: Vec<OpenAsk>,
    /// Running, and for a tool of a helper of Claude's: the tool that is that helper.
    tools: BTreeMap<ToolId, Option<String>>,
    /// Which piece of work (its id) a tool started, and which work each of them is a part of.
    works: BTreeMap<String, String>,
    part_of: BTreeMap<String, Option<String>>,
    /// What we asked Claude, until it answers.
    requests: BTreeMap<String, Value>,
    /// Work that goes on by itself: its id and what it is.
    background: Vec<(String, String)>,
    /// Claude's current message, the number of its next block, and the block being written.
    message: String,
    next_block: u64,
    writing: Option<Writing>,
    /// The running totals of the last result, per model.
    totals: BTreeMap<String, Used>,
    context: Option<u64>,
}

struct OpenAsk { ask: Ask, request: String, input: Value, always: Vec<Value>, helper: Option<String> }
struct Writing { index: u64, thinking: bool, tool: Option<ToolId>, text: String }

#[derive(Clone, Copy, Default, PartialEq)]
struct Used { fresh: u64, read: u64, written: u64, output: u64, thinking: Option<u64>, size: Option<u64> }
impl Used {
    fn of(v: &Value) -> Self {
        let n = |k: &str| v[k].as_u64();
        Self { fresh: n("inputTokens").unwrap_or(0), read: n("cacheReadInputTokens").unwrap_or(0), written: n("cacheCreationInputTokens").unwrap_or(0), output: n("outputTokens").unwrap_or(0), thinking: n("thinkingTokens"), size: n("contextWindow") }
    }
    fn since(self, old: Self) -> Self {
        Self { fresh: self.fresh.saturating_sub(old.fresh), read: self.read.saturating_sub(old.read), written: self.written.saturating_sub(old.written), output: self.output.saturating_sub(old.output),
            thinking: self.thinking.map(|t| t.saturating_sub(old.thinking.unwrap_or(0))), size: self.size }
    }
    fn input(self) -> u64 { self.fresh + self.read + self.written }
}

fn event(out: &mut Vec<Out>, e: EventBody) { out.push(Out::Event(e)); }
fn notice(out: &mut Vec<Out>, level: NoticeLevel, text: impl Into<String>) { event(out, EventBody::Notice { level, text: text.into() }); }
fn bare(model: &str) -> &str { model.split('[').next().unwrap_or(model) }
fn line(id: String, v: Value) -> Vec<SendLine> { vec![SendLine { id: id.into(), line: v.to_string() }] }
fn request(id: String, what: Value) -> Vec<SendLine> { let v = json!({ "type": "control_request", "request_id": id, "request": what }); line(id, v) }

impl Claude {
    pub fn new(spec: RunSpec) -> Self {
        Self { session: spec.resume.clone(), named: false, model: spec.model.clone(), mode: words::mode_of(spec.permissions).into(), spec, version: None, abilities: Abilities::default(), models: BTreeMap::new(), ready: Readiness::No,
            in_turn: false, stopping: false, ended: None, waiting: false, fault: None, started: None, sent: BTreeMap::new(), dropped: BTreeMap::new(), taken: vec![], asks: vec![], stopped: vec![], tools: BTreeMap::new(), works: BTreeMap::new(), part_of: BTreeMap::new(), requests: BTreeMap::new(), background: vec![],
            message: String::new(), next_block: 0, writing: None, totals: BTreeMap::new(), context: None }
    }

    fn be(&mut self, now: Readiness, out: &mut Vec<Out>) { if self.ready != now { self.ready = now; out.push(Out::Ready(now)); } }

    fn begin(&mut self, out: &mut Vec<Out>) {
        if self.in_turn { return; }
        (self.in_turn, self.waiting, self.ended, self.fault) = (true, false, None, None);
        event(out, EventBody::TurnStarted);
        self.be(Readiness::InTurn, out);
    }

    fn end(&mut self, end: TurnEnd, out: &mut Vec<Out>) {
        self.keep_writing(out);
        self.stopped.clear();
        if end != TurnEnd::Finished { self.drop_open(out); }
        (self.in_turn, self.stopping, self.ended) = (false, false, Some(end.clone()));
        let need = self.background_need();
        self.waiting = need.is_some();
        event(out, EventBody::TurnEnded { end, need });
        for (message, _) in std::mem::take(&mut self.taken) { event(out, EventBody::MessageMoved { message, state: MessageState::Answered }); }
        self.be(Readiness::ForTurn, out);
    }
    fn background_need(&self) -> Option<Need> {
        (!self.background.is_empty()).then(|| Need::Waiting(self.background.iter().map(|b| b.1.as_str()).collect::<Vec<_>>().join(", ")))
    }
    /// The user saw this being written, and no finished block comes any more.
    fn keep_writing(&mut self, out: &mut Vec<Out>) {
        let Some(w) = self.writing.take().filter(|w| !w.text.is_empty()) else { return };
        let block = self.block(w.index);
        event(out, if w.thinking { EventBody::Thinking { block, text: w.text } } else { EventBody::Text { block, text: w.text } });
    }
    /// Whether this work, or work it is a part of, is in the background. Work we can't place counts as such: a question must never be hidden.
    fn goes_on(&self, work: Option<&String>) -> bool {
        let mut work = work;
        for _ in 0..=self.part_of.len() {
            let Some(w) = work else { break };
            if self.background.iter().any(|b| b.0 == *w) { return true; }
            match self.part_of.get(w) { Some(None) => return false, Some(Some(up)) => work = Some(up), None => break }
        }
        !self.background.is_empty()
    }
    /// Ends the open questions and tools, but not those of helpers in the background: these go on.
    fn drop_open(&mut self, out: &mut Vec<Out>) {
        let gone = self.asks_of_turn();
        let (keep, drop) = std::mem::take(&mut self.tools).into_iter().partition(|t| t.1.as_ref().is_some_and(|h| self.goes_on(self.works.get(h))));
        self.tools = keep;
        self.gone(&gone, out);
        let drop: BTreeMap<ToolId, Option<String>> = drop;
        for tool in drop.into_keys() { event(out, EventBody::ToolEnded { tool, ok: false, output: String::new(), files: vec![] }); }
    }
    /// Takes the open questions out, but not those of helpers in the background.
    fn asks_of_turn(&mut self) -> Vec<OpenAsk> {
        let (stay, gone) = std::mem::take(&mut self.asks).into_iter().partition(|a| a.helper.is_some() && self.goes_on(a.helper.as_ref()));
        self.asks = stay;
        gone
    }
    fn gone(&self, asks: &[OpenAsk], out: &mut Vec<Out>) { for a in asks { event(out, EventBody::AskGone { ask: a.ask.id.clone() }); } }

    /// Claude's program is gone, and all that was open with it.
    fn over(&mut self) -> Vec<Out> {
        let mut out = vec![];
        self.background.clear();
        self.stopped.clear();
        self.keep_writing(&mut out);
        self.drop_open(&mut out);
        if std::mem::take(&mut self.in_turn) { event(&mut out, EventBody::TurnEnded { end: TurnEnd::CutOff, need: None }); }
        self.ended = None;
        self.be(Readiness::No, &mut out);
        out
    }

    /// Claude has read this message. Its lines also name messages that are not ours. `begun`: its part of a turn has begun.
    fn take_up(&mut self, id: &Value, begun: bool, out: &mut Vec<Out>) {
        let Some(message) = id.as_str().and_then(|i| i.parse::<MessageId>().ok()) else { return };
        if self.sent.remove(&message).is_none() {
            if let Some(t) = self.taken.iter_mut().find(|t| t.0 == message) { t.1 |= begun; }
            return;
        }
        self.taken.push((message, begun));
        event(out, EventBody::MessageMoved { message, state: MessageState::TakenUp });
    }

    // ---- to Claude

    fn passed_on(&mut self, at: Millis, v: &Value, out: &mut Vec<Out>) {
        match text(v, "type") {
            Some("user") => if let Some(m) = text(v, "uuid").and_then(|i| i.parse().ok()) { self.sent.insert(m, at); },
            Some("control_request") => if let Some(id) = text(v, "request_id") {
                if text(&v["request"], "subtype") == Some("interrupt") && (self.in_turn || !self.sent.is_empty()) { self.stopping = true; }
                // Now, and not when Claude says so: whoever is told that it stops doesn't find them open any more.
                if text(&v["request"], "subtype") == Some("interrupt") && self.in_turn { let gone = self.asks_of_turn(); self.gone(&gone, out); self.stopped.extend(gone); }
                self.requests.insert(id.into(), v["request"].clone());
            },
            Some("control_response") => {
                // Also behind a stop: Claude has its answer now, whatever comes of the stop.
                let to = |a: &OpenAsk| v["response"]["request_id"] == a.request.as_str();
                let list = if self.asks.iter().any(to) { &mut self.asks } else { &mut self.stopped };
                let Some(at) = list.iter().position(to) else { return };
                let a = list.remove(at);
                event(out, EventBody::AskAnswered { answer: answer_in(&v["response"]["response"], &a.ask.what), ask: a.ask.id });
            }
            _ => {}
        }
    }

    // ---- from Claude

    fn heard(&mut self, line: &str, out: &mut Vec<Out>) {
        if line.trim().is_empty() { return; }
        let known = serde_json::from_str::<Value>(line).is_ok_and(|v| self.known(&v, out));
        if !known { event(out, EventBody::Unknown { line: line.into() }); }
    }

    /// Whether the line is one we know. Some are known and mean nothing to the user.
    fn known(&mut self, v: &Value, out: &mut Vec<Out>) -> bool {
        // (After `/clear` Claude goes on under a new id, in a new history file.)
        if let Some(s) = text(v, "session_id") && self.version.is_some() { self.session_is(s, out); }
        let main = v["parent_tool_use_id"].is_null();
        match text(v, "type") {
            Some("system") => return self.system(v, out),
            Some("command_lifecycle") => self.message_moved(v, out),
            Some("stream_event") => if main { self.streamed(&v["event"], out); },
            Some("assistant") => return self.said(v, main, out),
            Some("user") => {
                if v["isReplay"] == true { self.take_up(&v["uuid"], false, out); }
                self.tool_results(v, out);
            }
            Some("result") => self.result(v, out),
            Some("control_request") => return self.asked(v, out),
            Some("control_cancel_request") => if let Some(at) = self.asks.iter().position(|a| v["request_id"] == a.request.as_str()) { let a = self.asks.remove(at); self.gone(&[a], out); } else { self.stopped.retain(|a| v["request_id"] != a.request.as_str()); },
            Some("control_response") => self.replied(&v["response"], out),
            Some("rate_limit_event") => { let limits = words::limits_told(&v["rate_limit_info"]); if !limits.is_empty() { event(out, EventBody::LimitsSeen { limits }); } }
            Some("keep_alive" | "tool_progress" | "tool_use_summary" | "prompt_suggestion" | "auth_status" | "conversation_reset") => {}
            _ => return false,
        }
        true
    }

    fn session_is(&mut self, session: &str, out: &mut Vec<Out>) {
        // (A resumed chat says it once too: the version may be another one.)
        if self.named && self.session.as_ref().is_some_and(|s| s.0 == session) { return; }
        (self.named, self.session) = (true, Some(session.into()));
        event(out, EventBody::SessionKnown { session: session.into(), agent_version: self.version.clone() });
    }

    fn system(&mut self, v: &Value, out: &mut Vec<Out>) -> bool {
        use NoticeLevel as L;
        let said = |key: &str| text(v, key).filter(|t| !t.trim().is_empty()).map(String::from);
        match text(v, "subtype") {
            Some("init") => {
                if let Some(version) = said("claude_code_version") { self.version = Some(version); }
                if let Some(s) = text(v, "session_id") { self.session_is(s, out); }
                if let Some(m) = text(v, "model") { self.model_is(m, out); }
                if let Some(m) = text(v, "permissionMode") { self.mode_is(m, out); }
                // An API key is paid per use, a plan is not.
                if let Some(key) = text(v, "apiKeySource").map(|k| !matches!(k, "none" | "oauth")).filter(|k| self.abilities.by_key != Some(*k)) {
                    self.abilities.by_key = Some(key);
                    self.abilities.models.iter_mut().for_each(|m| m.costs_extra = key);
                    // Before Claude has introduced itself nothing else is known, and this would pass for all it can do.
                    if self.abilities.resume { out.push(Out::Abilities(Box::new(self.abilities.clone()))); }
                }
            }
            Some("status") => if let Some(m) = text(v, "permissionMode") { self.mode_is(m, out); },
            Some("background_tasks_changed") => {
                let Some(tasks) = v["tasks"].as_array() else { return false };
                self.background = tasks.iter().filter(|t| t["ambient"] != true).map(|t| (text(t, "task_id").unwrap_or("").into(), text(t, "description").filter(|d| !d.is_empty()).unwrap_or("work in the background").into())).collect();
                // Between two turns the end of the last one is said again when this changes what it waits for.
                let need = self.background_need();
                if !self.in_turn && need.is_some() != self.waiting && let Some(end) = self.ended.clone() {
                    self.waiting = need.is_some();
                    event(out, EventBody::TurnEnded { end, need });
                }
            }
            Some("compact_boundary") => {
                self.context = v["compact_metadata"]["post_tokens"].as_u64().or(self.context);
                notice(out, L::Info, "Claude summed up the older part of the chat to make room.");
            }
            Some("api_retry") => if v["attempt"] == 1 { notice(out, L::Info, "Claude's service didn't answer; Claude Code tries again."); },
            Some("local_command_output") => if let Some(t) = said("content") { event(out, EventBody::Text { block: text(v, "uuid").unwrap_or("command").into(), text: t }); },
            Some("informational") => if let Some(t) = said("content") { notice(out, if v["level"] == "warning" { L::Warning } else { L::Info }, t); },
            Some("notification") => if let Some(t) = said("text") { notice(out, L::Info, t); },
            Some("model_refusal_fallback" | "model_refusal_no_fallback") => if let Some(t) = said("content") { notice(out, L::Warning, t); },
            Some("mirror_error" | "session_writes_lost") => notice(out, L::Error, "Claude Code couldn't write a part of its own history."),
            Some("task_started") => if let Some(work) = text(v, "task_id") {
                if let Some(tool) = text(v, "tool_use_id") { self.works.insert(tool.into(), work.into()); }
                self.part_of.insert(work.into(), text(v, "parent_task_id").map(Into::into));
            },
            Some("thinking_tokens" | "task_progress" | "task_updated" | "task_notification" | "hook_started" | "hook_progress" | "hook_response" | "permission_denied" | "session_state_changed" | "files_persisted"
                | "commands_changed" | "plugin_install" | "memory_recall" | "control_request_progress" | "elicitation_complete" | "worker_shutting_down" | "active_goal") => {}
            _ => return false,
        }
        true
    }

    fn model_is(&mut self, model: &str, out: &mut Vec<Out>) {
        let real = |m: &str| bare(self.models.get(m).map_or(m, String::as_str)).to_string();
        if self.model.as_deref().is_some_and(|m| real(m) == real(model)) { return; }
        self.model = Some(model.into());
        event(out, EventBody::SettingChanged { setting: Setting::Model(model.into()) });
    }
    fn mode_is(&mut self, mode: &str, out: &mut Vec<Out>) {
        if self.mode == mode { return; }
        self.mode = mode.into();
        match words::permissions_of(mode) {
            Some(p) => event(out, EventBody::SettingChanged { setting: Setting::Permissions(p) }),
            None => notice(out, NoticeLevel::Warning, format!("Claude now works in its own mode \"{mode}\".")),
        }
    }

    fn message_moved(&mut self, v: &Value, out: &mut Vec<Out>) {
        let state = text(v, "state");
        match state {
            Some("started") => { self.begin(out); self.take_up(&v["command_uuid"], true, out); }
            Some("completed") => {
                self.take_up(&v["command_uuid"], true, out);
                if !self.in_turn { for (message, _) in std::mem::take(&mut self.taken) { event(out, EventBody::MessageMoved { message, state: MessageState::Answered }); } }
            }
            // Dropped before Claude began with it. Whether it should go again is the user's choice. One it had begun with ends with its turn.
            Some("cancelled") => if let Some(message) = text(v, "command_uuid").and_then(|i| i.parse::<MessageId>().ok()).filter(|m| self.sent.remove(m).is_some() || self.taken.contains(&(*m, false))) {
                self.taken.retain(|t| t.0 != message);
                *self.dropped.entry(message).or_default() += 1;
                event(out, EventBody::MessageMoved { message, state: MessageState::Unclear });
            },
            _ => {}
        }
        // Nothing runs any more, though no result came: a command that Claude Code does by itself.
        if v["idle"] == true && self.in_turn && state != Some("started") { self.end(if state == Some("cancelled") { TurnEnd::Stopped } else { TurnEnd::Finished }, out); }
    }

    fn block(&self, index: u64) -> BlockId { format!("{}:{index}", self.message).into() }

    fn streamed(&mut self, e: &Value, out: &mut Vec<Out>) {
        let index = e["index"].as_u64().unwrap_or(0);
        match text(e, "type") {
            Some("message_start") => {
                self.begin(out);
                (self.message, self.next_block, self.writing) = (text(&e["message"], "id").unwrap_or("").into(), 0, None);
            }
            Some("content_block_start") => {
                let b = &e["content_block"];
                self.writing = Some(Writing { index, thinking: text(b, "type") == Some("thinking"), tool: text(b, "id").map(Into::into), text: String::new() });
            }
            Some("content_block_delta") => {
                let d = &e["delta"];
                let piece = text(d, "text").or_else(|| text(d, "thinking")).filter(|p| !p.is_empty());
                let block = self.block(index);
                if let (Some(p), Some(tool)) = (text(d, "partial_json").filter(|p| !p.is_empty()), self.writing.as_ref().and_then(|w| w.tool.clone())) { out.push(Out::Live(Live::Tool { tool, piece: p.into() })); }
                if let (Some(p), Some(w)) = (piece, self.writing.as_mut()) {
                    w.text += p;
                    out.push(Out::Live(if w.thinking { Live::Thinking { block, piece: p.into() } } else { Live::Text { block, piece: p.into() } }));
                }
            }
            Some("message_delta") => {
                let u = &e["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                let all = n("input_tokens") + n("cache_read_input_tokens") + n("cache_creation_input_tokens") + n("output_tokens");
                if all > 0 { self.context = Some(all); }
            }
            _ => {}
        }
    }

    /// A finished block of a message, one per line. From a helper only its tools are shown: what it says is for Claude.
    fn said(&mut self, v: &Value, main: bool, out: &mut Vec<Out>) -> bool {
        let m = &v["message"];
        if main {
            self.begin(out);
            self.fault = text(v, "error").map(|e| match e {
                "rate_limit" => FailWhy::Limit,
                "authentication_failed" | "oauth_org_not_allowed" => FailWhy::SignIn,
                _ => FailWhy::Other,
            });
            let id = text(m, "id").unwrap_or("");
            if self.message != id { (self.message, self.next_block, self.writing) = (id.into(), 0, None); }
        }
        let mut known = true;
        for b in m["content"].as_array().into_iter().flatten() {
            let index = if main { self.writing.take().map_or(self.next_block, |w| w.index) } else { 0 };
            if main { self.next_block = index + 1; }
            match text(b, "type") {
                Some("text") => if let (true, Some(t)) = (main, text(b, "text").filter(|t| !t.is_empty())) { event(out, EventBody::Text { block: self.block(index), text: t.into() }); },
                // Often empty: Claude may keep its thinking to itself.
                Some("thinking") => if let (true, Some(t)) = (main, text(b, "thinking").filter(|t| !t.is_empty())) { event(out, EventBody::Thinking { block: self.block(index), text: t.into() }); },
                Some("redacted_thinking") => {}
                Some("tool_use" | "server_tool_use") => {
                    let (id, name) = (ToolId::from(text(b, "id").unwrap_or("")), text(b, "name").unwrap_or("?"));
                    self.tools.insert(id.clone(), text(v, "parent_tool_use_id").map(Into::into));
                    event(out, EventBody::ToolStarted { tool: id, name: name.into(), what: words::tool_kind(name), title: words::title(name, &b["input"], false), input: b["input"].clone() });
                }
                Some(t) if t.ends_with("_tool_result") => self.tool_result(b, &Value::Null, out),
                _ => known = false,
            }
        }
        known
    }

    fn tool_results(&mut self, v: &Value, out: &mut Vec<Out>) {
        let results: Vec<&Value> = v["message"]["content"].as_array().into_iter().flatten().filter(|b| text(b, "type") == Some("tool_result")).collect();
        // The readable result stands next to the message, so whose it is is only known when there is one.
        let readable = if results.len() == 1 { &v["tool_use_result"] } else { &Value::Null };
        for b in results { self.tool_result(b, readable, out); }
    }
    fn tool_result(&mut self, b: &Value, readable: &Value, out: &mut Vec<Out>) {
        let tool = ToolId::from(text(b, "tool_use_id").unwrap_or(""));
        self.tools.remove(&tool);
        let ok = b["is_error"] != true;
        event(out, EventBody::ToolEnded { tool, ok, output: words::content_text(&b["content"]), files: if ok { words::file_changes(readable) } else { vec![] } });
    }

    fn result(&mut self, v: &Value, out: &mut Vec<Out>) {
        for id in v["user_message_uuids"].as_array().into_iter().flatten() { self.take_up(id, true, out); }
        self.tokens(v, out);
        let failed = v["is_error"] == true || text(v, "subtype") != Some("success");
        let why = text(v, "terminal_reason").unwrap_or("");
        let end = if why.starts_with("aborted") || (failed && self.stopping) { TurnEnd::Stopped } else if failed {
            let errors = v["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
            let reason = [text(v, "result").unwrap_or(""), &errors, why, text(v, "subtype").unwrap_or("")].into_iter().find(|t| !t.trim().is_empty()).unwrap_or("Claude didn't say why").to_string();
            let why = match (why, v["api_error_status"].as_u64()) {
                // (`blocking_limit` is most likely the chat being full, not the account. The types don't say, so it is not told as a limit.)
                ("five_hour_line_reached", _) | (_, Some(429)) => FailWhy::Limit,
                (_, Some(401)) => FailWhy::SignIn,
                _ => self.fault.unwrap_or_default(),
            };
            TurnEnd::Failed { reason, why }
        } else { TurnEnd::Finished };
        self.end(end, out);
    }

    /// `usage` of a stopped turn says 0, and it never counts Claude's helpers. The totals per model hold both. What they grew by since the
    /// last result comes with it; where it doesn't, it is worked out, except for the first result of a resumed chat, whose totals may be older.
    fn tokens(&mut self, v: &Value, out: &mut Vec<Out>) {
        let read = |x: &Value| x.as_object().map(|o| o.iter().map(|(k, u)| (k.clone(), Used::of(u))).collect::<BTreeMap<_, _>>());
        let totals = read(&v["modelUsage"]);
        let grown = read(&v["model_usage_since_last_result"]).or_else(|| {
            let now = totals.clone().filter(|_| self.spec.resume.is_none() || !self.totals.is_empty())?;
            Some(now.into_iter().map(|(k, u)| { let old = self.totals.get(&k).copied().unwrap_or_default(); (k, u.since(old)) }).collect())
        }).unwrap_or_else(|| {
            let (u, n) = (&v["usage"], |k: &str| v["usage"][k].as_u64().unwrap_or(0));
            let model = self.model.clone().unwrap_or_default();
            BTreeMap::from([(model, Used { fresh: n("input_tokens"), read: n("cache_read_input_tokens"), written: n("cache_creation_input_tokens"), output: n("output_tokens"), thinking: u["output_tokens_details"]["thinking_tokens"].as_u64(), size: None })])
        });
        if let Some(t) = totals { self.totals = t; }
        let main = self.model.as_deref().map(|m| bare(self.models.get(m).map_or(m, String::as_str)).to_string());
        for (model, u) in grown.into_iter().filter(|(_, u)| u.input() + u.output > 0) {
            // How full the chat is says something about the chat's own model, not about a helper's.
            let own = main.as_deref().is_none_or(|m| m == bare(&model));
            event(out, EventBody::TokensUsed { tokens: Tokens { input: Some(u.input()), output: Some(u.output), cache_read: Some(u.read), cache_write: Some(u.written), thinking: u.thinking,
                context: self.context.filter(|_| own), context_size: u.size.filter(|s| own && *s > 0), model: Some(model).filter(|m| !m.is_empty()) } });
        }
    }

    fn asked(&mut self, v: &Value, out: &mut Vec<Out>) -> bool {
        let (r, Some(id)) = (&v["request"], text(v, "request_id")) else { return false };
        if text(r, "subtype") != Some("can_use_tool") {
            let no = json!({ "type": "control_response", "response": { "subtype": "error", "request_id": id, "error": "This app can't do that." } });
            out.extend(line(format!("refuse:{id}"), no).into_iter().map(Out::Send));
            return false;
        }
        let (name, input) = (text(r, "tool_name").unwrap_or("?"), &r["input"]);
        // Where Claude wouldn't keep an "always", it isn't offered.
        let always = r["permission_suggestions"].as_array().filter(|_| r["suppress_always_allow_rule"] != true && r["auto_mode_unchecked"] != true).cloned().unwrap_or_default();
        let questions = if name == "AskUserQuestion" { words::questions(input) } else { vec![] };
        let what = if questions.is_empty() {
            let choice = |id: &str, what, label: String| Choice { id: id.into(), what, label };
            let mut options = vec![choice(ALLOW, ChoiceKind::AllowOnce, "Allow".into())];
            if !always.is_empty() { options.push(choice(ALWAYS, ChoiceKind::AllowAlways, words::always_label(&always))); }
            options.push(choice(DENY, ChoiceKind::DenyOnce, "Deny".into()));
            AskWhat::Approval { options, deny_with_reason: true }
        } else { AskWhat::Questions { questions } };
        let details = if matches!(what, AskWhat::Questions { .. }) { String::new() } else { words::details(name, input) };
        let ask = Ask { id: format!("{}:{id}", self.spec.run).into(), tool: text(r, "tool_use_id").map(Into::into), title: words::title(name, input, true), details, what };
        event(out, EventBody::Asked { ask: ask.clone() });
        self.asks.push(OpenAsk { ask, request: id.into(), input: input.clone(), always, helper: text(r, "agent_id").map(Into::into) });
        true
    }

    /// The answer to something we asked. (Claude also repeats our own answers to its questions; those are no requests of ours.)
    fn replied(&mut self, r: &Value, out: &mut Vec<Out>) {
        let Some((id, asked)) = text(r, "request_id").and_then(|id| self.requests.remove_entry(id)) else { return };
        let (ok, answer) = (text(r, "subtype") == Some("success"), &r["response"]);
        if !ok { notice(out, NoticeLevel::Warning, format!("Claude Code refused \"{}\": {}", text(&asked, "subtype").unwrap_or(&id), text(r, "error").unwrap_or("no reason given"))); }
        match text(&asked, "subtype") {
            Some("initialize") => {
                if ok { self.introduced(answer, out); }
                if !self.in_turn { self.be(Readiness::ForTurn, out); }
            }
            // Refused, or there was nothing to stop: a later turn that fails wasn't stopped by the user.
            Some("interrupt") => {
                if !ok || !self.in_turn { self.stopping = false; }
                let back = std::mem::take(&mut self.stopped);
                if !ok { for a in back { event(out, EventBody::Asked { ask: a.ask.clone() }); self.asks.push(a); } }
            }
            Some("set_model") if ok => if let Some(m) = text(&asked, "model") {
                self.model = Some(m.into());
                event(out, EventBody::SettingChanged { setting: Setting::Model(m.into()) });
            },
            Some("set_permission_mode") if ok => if let Some(m) = text(answer, "mode").or_else(|| text(&asked, "mode")) { self.mode.clear(); self.mode_is(m, out); },
            Some("apply_flag_settings") if ok => if let Some(e) = text(&asked["settings"], "effortLevel") { event(out, EventBody::SettingChanged { setting: Setting::Effort(e.into()) }); },
            Some("get_usage") if ok => { let limits = words::limits_asked(&answer["rate_limits"]); if !limits.is_empty() { event(out, EventBody::LimitsSeen { limits }); } }
            _ => {}
        }
    }

    fn introduced(&mut self, a: &Value, out: &mut Vec<Out>) {
        if let Some(v) = text(a, "claude_code_version") { self.version = Some(v.into()); }
        let list = a["models"].as_array().map_or(&[][..], Vec::as_slice);
        self.models = list.iter().filter_map(|m| Some((text(m, "value")?.into(), text(m, "resolvedModel")?.into()))).collect();
        let mut permissions = vec![Permissions::AskFirst, Permissions::EditsOk, Permissions::PlanOnly];
        if list.iter().any(|m| m["supportsAutoMode"] == true) { permissions.insert(2, Permissions::Auto); }
        self.abilities = Abilities { version: self.version.clone(), models: words::models(&a["models"]), permissions, resume: true, joins_turn: true, send_now: true, images: true, ask_limits: true, folders_live: false, tells_background: true, by_key: self.abilities.by_key, in_plan: vec![] };
        if self.abilities.by_key == Some(true) { self.abilities.models.iter_mut().for_each(|m| m.costs_extra = true); }
        out.push(Out::Abilities(Box::new(self.abilities.clone())));
    }
}

fn answer_in(r: &Value, what: &AskWhat) -> Answer {
    let choice = |id: &str, reason: Option<&str>| Answer::Choice { id: id.into(), reason: reason.map(Into::into) };
    if text(r, "behavior") == Some("allow") {
        return match what {
            AskWhat::Questions { questions } => Answer::Questions { answers: words::answers_from_claude(&r["updatedInput"]["answers"], questions) },
            AskWhat::Approval { .. } => choice(if r["updatedPermissions"].as_array().is_some_and(|p| !p.is_empty()) { ALWAYS } else { ALLOW }, None),
        };
    }
    match text(r, "message") { Some(SKIPPED) => Answer::Skipped, None | Some(NO) => choice(DENY, None), Some(m) => choice(DENY, Some(m.strip_prefix(NO_BECAUSE).unwrap_or(m))) }
}

impl Plugin for Claude {
    fn launch(&self) -> Launch {
        let s = &self.spec;
        let mut l = s.agent.clone();
        let mut add = |a: &[&str]| l.args.extend(a.iter().map(|x| x.to_string()));
        add(&["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--replay-user-messages"]);
        // (Not in the docs: with `stdio` approvals come to us as lines.)
        add(&["--permission-prompt-tool", "stdio", "--permission-mode", words::mode_of(s.permissions)]);
        match &s.resume { Some(old) => add(&["--resume", &old.0]), None => add(&["--session-id", &s.new_session.0]) }
        if let Some(m) = &s.model { add(&["--model", m]); }
        if let Some(e) = &s.effort { add(&["--effort", e]); }
        if let Some(n) = &s.note { add(&["--append-system-prompt", n]); }
        for f in &s.folders { add(&["--add-dir", &f.to_string_lossy()]); }
        l
    }

    fn opening(&self) -> Vec<SendLine> { request(HELLO.into(), json!({ "subtype": "initialize" })) }

    fn compose(&self, what: &ToAgent) -> Result<Vec<SendLine>, Refused> {
        Ok(match what {
            ToAgent::Message { message, text, images, paths, now } => {
                let words = [text.as_str()].into_iter().chain(paths.iter().map(String::as_str)).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
                let content = if images.is_empty() { json!(words) } else {
                    let mut blocks: Vec<Value> = images.iter().map(|i| json!({ "type": "image", "source": { "type": "base64", "media_type": i.mime, "data": i.base64 } })).collect();
                    if !words.is_empty() { blocks.push(json!({ "type": "text", "text": words })); }
                    json!(blocks)
                };
                let mut v = json!({ "type": "user", "uuid": message, "message": { "role": "user", "content": content } });
                if *now { v["priority"] = json!("now"); }
                // One that Claude dropped may go again. How often it did is in the log, so this too is the same id each time.
                line(self.dropped.get(message).map_or_else(|| format!("message:{message}"), |n| format!("message:{message}:again{n}")), v)
            }
            ToAgent::Answer { ask, answer } => {
                let a = self.asks.iter().find(|a| a.ask.id == *ask).ok_or_else(|| Refused::NoSuchAsk(ask.clone()))?;
                let deny = |m: String| json!({ "behavior": "deny", "message": m });
                let r = match (answer, &a.ask.what) {
                    (Answer::Skipped, _) => deny(SKIPPED.into()),
                    (Answer::Choice { id, reason }, AskWhat::Approval { options, .. }) if options.iter().any(|o| o.id == *id) => match id.as_str() {
                        DENY => deny(reason.as_deref().map(str::trim).filter(|r| !r.is_empty()).map_or_else(|| NO.into(), |r| format!("{NO_BECAUSE}{r}"))),
                        ALWAYS => json!({ "behavior": "allow", "updatedInput": a.input, "updatedPermissions": a.always }),
                        _ => json!({ "behavior": "allow", "updatedInput": a.input }),
                    },
                    (Answer::Questions { answers }, AskWhat::Questions { .. }) => {
                        let mut input = a.input.clone();
                        input["answers"] = words::answers_to_claude(answers);
                        json!({ "behavior": "allow", "updatedInput": input })
                    }
                    _ => return Err(Refused::CannotDo),
                };
                // One id per question, whatever the answer: only the first one is passed on.
                line(format!("answer:{}", a.request), json!({ "type": "control_response", "response": { "subtype": "success", "request_id": a.request, "response": r } }))
            }
            ToAgent::Stop { command } => request(format!("stop:{command}"), json!({ "subtype": "interrupt" })),
            ToAgent::Set { command, setting } => request(format!("set:{command}"), match setting {
                Setting::Model(m) => json!({ "subtype": "set_model", "model": m }),
                Setting::Effort(e) => json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": e } }),
                Setting::Permissions(p) => json!({ "subtype": "set_permission_mode", "mode": words::mode_of(*p) }),
                Setting::Folders(_) => return Err(Refused::CannotDo),
            }),
            ToAgent::AskLimits { command } => request(format!("limits:{command}"), json!({ "subtype": "get_usage" })),
        })
    }

    fn on_record(&mut self, at: Millis, said: &Said) -> Vec<Out> {
        let mut out = vec![];
        match said {
            Said::Started { .. } => self.started = Some(at),
            Said::In { line, cut: false } => self.heard(line, &mut out),
            Said::In { line, cut: true } => {
                event(&mut out, EventBody::Unknown { line: line.clone() });
                notice(&mut out, NoticeLevel::Warning, "A line of Claude's was too long to read, so something may be missing here.");
            }
            Said::Out { line, .. } => if let Ok(v) = serde_json::from_str(line) { self.passed_on(at, &v, &mut out); },
            Said::Err { line } => if !line.trim().is_empty() { notice(&mut out, NoticeLevel::Warning, line.as_str()); },
            Said::Ended { .. } | Said::CouldNotStart { .. } => out = self.over(),
        }
        out
    }
    fn on_lost(&mut self) -> Vec<Out> { self.over() }

    fn history(&self) -> HistoryWay {
        // (Windows doesn't care about capitals in these names.)
        let own = self.spec.agent.env.0.iter().find(|(k, d)| k.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR") && !d.is_empty()).map_or_else(|| self.spec.home.join(".claude"), |(_, d)| PathBuf::from(d));
        HistoryWay::File { under: own.join("projects"), name: format!("{}.jsonl", self.session.as_ref().unwrap_or(&self.spec.new_session)) }
    }
    fn arrived(&self, text: &str, message: MessageId) -> Arrived {
        // Sent before the run began: the clock was set back, and times say nothing.
        let since = self.started.filter(|s| self.sent.get(&message).is_some_and(|sent| sent >= s));
        history::arrived(text, message, since)
    }
}
