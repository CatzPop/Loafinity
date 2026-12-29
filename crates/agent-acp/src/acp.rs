use crate::{grok, words::*};
use loaf_core::{Millis, event::*, ids::*, keeper::Said, plugin::*};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// A request of ours that is not answered yet. Learnt from the log, so also after a restart.
/// `mode`: what `session/set_mode` asks for. Its answer says only yes or no.
enum Asked { Init, SignIn, Session { replay: bool }, Set { setup: bool, mode: Option<String> }, Prompt, Limits }

struct Prompt { rpc: String, message: Option<MessageId> }

/// `key`: ACP's own form calls what became of it `action`, Grok's calls it `outcome`.
enum Kind { Permission, Form { schema: Value, key: &'static str }, Grok }
struct Open { rpc: Value, tool: Option<String>, what: AskWhat, kind: Kind }

/// Work of the agent that goes on by itself. `helper`: ends with a turn that is stopped or fails.
struct Work { what: String, helper: bool }

struct Block { id: BlockId, thinking: bool, message: Option<String>, text: String }

pub struct Acp {
    spec: RunSpec,
    init: Value,
    is_grok: bool,
    /// Grok's own list of models.
    models: Value,
    config: Config,
    abilities: Abilities,
    session: Option<String>,
    waiting: BTreeMap<String, Asked>,
    /// What is still to be set before the first message.
    setup: VecDeque<&'static str>,
    ready: bool,
    replaying: bool,
    prompts: VecDeque<Prompt>,
    /// How often the agent gave a message back unread.
    dropped: BTreeMap<MessageId, u32>,
    /// The first of `prompts` is being worked on.
    in_turn: bool,
    /// The turn is being stopped: whatever it still asks is answered with "cancelled".
    stopping: bool,
    block: Option<Block>,
    blocks: u32,
    tools: BTreeMap<String, Tool>,
    /// Tools that are over. A late piece about one doesn't start it again.
    ended: BTreeSet<String>,
    asks: BTreeMap<AskId, Open>,
    /// Ids made from the agent's own numbers, which it may use twice.
    used: BTreeSet<String>,
    context: Option<(u64, u64)>,
    told: (Option<String>, Option<String>, Option<Permissions>, Option<String>),
    last_error: Option<String>,
    /// Grok works on a turn it began by itself, for example because its work in the background is over. No message of ours belongs to it.
    own_turn: bool,
    /// By its name for them, the messages and own turns that are over. A late word about one begins or ends nothing.
    over: BTreeSet<String>,
    /// What it named last as the turn it works on.
    runs: Option<String>,
    /// Own turns that were over before Grok said how they ended. That word is still to come, under a name we can't tell from the next one's.
    unsaid: u32,
    background: BTreeMap<String, Work>,
    /// How the last turn ended, and what it was told to wait for.
    turn_end: Option<TurnEnd>,
    waits: Option<Need>,
    /// How often we asked for the limits by ourselves, and what was told last.
    limits_asked: u32,
    limits: Vec<Limit>,
}

fn send(id: impl Into<String>, line: Value) -> Out { Out::Send(SendLine { id: LineId(id.into()), line: line.to_string() }) }
fn notice(level: NoticeLevel, text: impl Into<String>) -> Out { Out::Event(EventBody::Notice { level, text: text.into() }) }
fn request(id: &str, method: &str, params: Value) -> Value { json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }) }
fn result(rpc: &Value, result: Value) -> Value { json!({ "jsonrpc": "2.0", "id": rpc, "result": result }) }

impl Acp {
    pub fn new(spec: RunSpec) -> Self {
        Self {
            spec, init: Value::Null, is_grok: false, models: Value::Null, config: Config::default(), abilities: Abilities::default(), session: None, waiting: BTreeMap::new(),
            setup: VecDeque::new(), ready: false, replaying: false, prompts: VecDeque::new(), dropped: BTreeMap::new(), in_turn: false, stopping: false, block: None, blocks: 0,
            tools: BTreeMap::new(), ended: BTreeSet::new(), asks: BTreeMap::new(), used: BTreeSet::new(), context: None, told: Default::default(), last_error: None,
            own_turn: false, over: BTreeSet::new(), runs: None, unsaid: 0, background: BTreeMap::new(), turn_end: None, waits: None, limits_asked: 0, limits: vec![],
        }
    }

    fn session_params(&self, mut p: Value) -> Value { p["sessionId"] = json!(self.session); p }

    /// The one place that writes a prompt. Version 2 of ACP wants our message id here as `idempotencyKey`.
    fn prompt(&self, message: MessageId, blocks: Vec<Value>, now: bool) -> Value {
        let mut p = self.session_params(json!({ "prompt": blocks }));
        if self.is_grok { p["_meta"] = json!({ "promptId": message }); }
        if now { p["_meta"]["sendNow"] = json!(true); }
        p
    }

    fn open_session(&self, out: &mut Vec<Out>) {
        let can = &self.init["agentCapabilities"];
        let mut p = json!({ "cwd": self.spec.agent.cwd, "mcpServers": [] });
        if !self.spec.folders.is_empty() {
            if can["sessionCapabilities"]["additionalDirectories"].is_object() { p["additionalDirectories"] = json!(self.spec.folders); }
            else { out.push(notice(NoticeLevel::Warning, "This agent can't be given extra folders.")); }
        }
        if let Some(note) = &self.spec.note {
            if can["sessionCapabilities"]["systemPrompt"].is_object() { p["systemPrompt"] = json!({ "mode": "append", "content": [{ "type": "text", "text": note }] }); }
            else if self.is_grok { p["_meta"]["rules"] = json!(note); }
        }
        if self.is_grok && self.spec.permissions == Permissions::Auto { p["_meta"]["autoMode"] = json!(true); }
        let method = match &self.spec.resume {
            None => "session/new",
            Some(s) => {
                p["sessionId"] = json!(s);
                let (load, resume) = (can["loadSession"] == true, can["sessionCapabilities"]["resume"].is_object());
                // Grok's replay tells which messages arrived. Of another agent it tells nothing we need, so rather without.
                if load && (self.is_grok || !resume) { "session/load" } else if resume { "session/resume" } else {
                    return self.cannot_start("This agent can't go on with an earlier chat.", FailWhy::Other, out);
                }
            }
        };
        out.push(send("open-session", request("open-session", method, p)));
    }

    fn cannot_start(&self, text: &str, why: FailWhy, out: &mut Vec<Out>) {
        out.push(notice(NoticeLevel::Error, text));
        out.push(Out::Event(EventBody::TurnEnded { end: TurnEnd::Failed { reason: text.into(), why }, need: None }));
    }
    /// Grok's "auto" is no mode but a way to open a session, which works in its default mode.
    fn mode_for(&self, p: Permissions) -> Option<String> {
        self.config.mode_for(p).or_else(|| self.config.mode_for(Permissions::AskFirst).filter(|_| self.is_grok && p == Permissions::Auto && self.spec.permissions == p))
    }
    /// The id itself, or with a mark when it was there before: the keeper passes on each id only once.
    fn once(&mut self, id: String) -> String {
        let mut one = id.clone();
        for n in 2.. { if self.used.insert(one.clone()) { break; } one = format!("{id}#{n}"); }
        one
    }
    /// Whether this is about our chat, and not that of a helper with a session of its own.
    fn is_ours(&self, p: &Value) -> bool { self.session.is_none() || p["sessionId"].as_str() == self.session.as_deref() }
    fn sign_in(&self, out: &mut Vec<Out>) { self.cannot_start("Sign in first, in the agent's own program.", FailWhy::SignIn, out); }

    /// Sets model, effort and permissions one after the other, because the effort levels depend on the model.
    fn next_setup(&mut self, out: &mut Vec<Out>) {
        while let Some(what) = self.setup.pop_front() {
            let (want, now) = match what {
                "model" => (self.spec.model.clone(), self.config.get("model").map(|s| s.current)),
                "thought_level" => (self.spec.effort.clone(), self.config.get("thought_level").map(|s| s.current)),
                _ => {
                    let mode = self.mode_for(self.spec.permissions);
                    // An agent without any modes asks as it sees fit. One that has some may be in one that never asks.
                    if mode.is_none() && (self.spec.permissions != Permissions::AskFirst || self.config.mode_now().is_some()) {
                        out.push(notice(NoticeLevel::Warning, format!("This agent doesn't have the chosen permissions; it works with its own{}.", self.config.mode_now().map_or(String::new(), |m| format!(" (\"{m}\")")))));
                    }
                    (mode, self.config.mode_now())
                }
            };
            let Some(want) = want.filter(|w| Some(w) != now.as_ref()) else { continue };
            let Some((method, p)) = self.config.change(what, &want) else { out.push(notice(NoticeLevel::Warning, format!("This agent doesn't offer \"{want}\"; it works with its own choice."))); continue };
            let id = format!("open-{what}");
            out.push(send(id.clone(), request(&id, method, self.session_params(p))));
            return;
        }
        self.ready = true;
        self.tell_settings(out);
        self.tell_ready(out);
        self.ask_limits(out);
    }

    fn tell_ready(&self, out: &mut Vec<Out>) {
        out.push(Out::Ready(if self.ready && self.prompts.is_empty() && !self.own_turn { Readiness::ForTurn } else { Readiness::No }));
    }

    fn permissions_now(&self) -> Option<Permissions> {
        let p = self.config.permissions_now();
        if self.is_grok && self.spec.permissions == Permissions::Auto && p == Some(Permissions::AskFirst) { Some(Permissions::Auto) } else { p }
    }

    fn tell_settings(&mut self, out: &mut Vec<Out>) {
        self.tell_abilities(out);
        if !self.ready { return; }
        let (model, effort, permissions) = (self.config.get("model").map(|s| s.current), self.config.get("thought_level").map(|s| s.current), self.permissions_now());
        if model.is_some() && model != self.told.0 { self.told.0 = model.clone(); out.extend(model.map(|m| Out::Event(EventBody::SettingChanged { setting: Setting::Model(m) }))); }
        if effort.is_some() && effort != self.told.1 { self.told.1 = effort.clone(); out.extend(effort.map(|e| Out::Event(EventBody::SettingChanged { setting: Setting::Effort(e) }))); }
        if permissions.is_some() && permissions != self.told.2 { self.told.2 = permissions; out.extend(permissions.map(|p| Out::Event(EventBody::SettingChanged { setting: Setting::Permissions(p) }))); }
    }

    fn tell_abilities(&mut self, out: &mut Vec<Out>) {
        let can = &self.init["agentCapabilities"];
        let mut a = Abilities {
            version: self.init["agentInfo"]["version"].as_str().or(self.init["_meta"]["agentVersion"].as_str()).map(Into::into),
            models: self.config.models(),
            permissions: [Permissions::AskFirst, Permissions::EditsOk, Permissions::Auto, Permissions::PlanOnly].into_iter().filter(|p| self.config.mode_for(*p).is_some() || self.is_grok && *p == Permissions::Auto).collect(),
            resume: can["loadSession"] == true || can["sessionCapabilities"]["resume"].is_object(),
            images: can["promptCapabilities"]["image"] == true,
            send_now: self.is_grok, ask_limits: self.is_grok, tells_background: self.is_grok, ..Abilities::default()
        };
        if self.is_grok { grok::enrich(&mut a, &self.models); }
        if a != self.abilities { self.abilities = a.clone(); out.push(Out::Abilities(Box::new(a))); }
    }

    /// The first sign that the agent works on the next message.
    fn begin(&mut self, out: &mut Vec<Out>) {
        if self.in_turn { return; }
        let Some(message) = self.prompts.front().map(|p| p.message) else { return };
        self.turn_starts(out);
        if let Some(message) = message { out.push(Out::Event(EventBody::MessageMoved { message, state: MessageState::TakenUp })); }
    }

    fn turn_starts(&mut self, out: &mut Vec<Out>) {
        self.close_block(out);
        (self.in_turn, self.waits, self.turn_end) = (true, None, None);
        out.push(Out::Event(EventBody::TurnStarted));
    }
    fn turn_ends(&mut self, end: TurnEnd, out: &mut Vec<Out>) {
        self.close_block(out);
        if end == TurnEnd::Finished { self.show_tools(out); } else {
            self.drop_asks(true, out);
            self.drop_tools(out);
            self.background.retain(|_, w| !w.helper);
        }
        let need = self.background_need();
        (self.in_turn, self.stopping, self.own_turn, self.waits, self.turn_end) = (false, false, false, need.clone(), Some(end.clone()));
        out.push(Out::Event(EventBody::TurnEnded { end, need }));
    }
    fn own_turn_over(&mut self, end: TurnEnd, out: &mut Vec<Out>) {
        if !self.own_turn { return; }
        self.over.extend(self.runs.take());
        self.turn_ends(if self.stopping { TurnEnd::Stopped } else { end }, out);
        self.tell_ready(out);
        self.ask_limits(out);
    }

    fn background_need(&self) -> Option<Need> { (!self.background.is_empty()).then(|| Need::Waiting(self.background.values().map(|w| w.what.as_str()).collect::<Vec<_>>().join(", "))) }
    /// Between two turns the end of the last one is said again when this changes what it waits for.
    fn background_changed(&mut self, out: &mut Vec<Out>) {
        let need = self.background_need();
        if !self.in_turn && need != self.waits && let Some(end) = self.turn_end.clone() { self.waits = need.clone(); out.push(Out::Event(EventBody::TurnEnded { end, need })); }
    }

    /// Grok tells its limits only when asked. It costs no tokens.
    fn ask_limits(&mut self, out: &mut Vec<Out>) {
        if !self.abilities.ask_limits { return; }
        self.limits_asked += 1;
        let id = format!("limits-own-{}", self.limits_asked);
        out.push(send(id.clone(), request(&id, grok::LIMITS, self.session_params(json!({})))));
    }

    fn close_block(&mut self, out: &mut Vec<Out>) {
        if let Some(b) = self.block.take().filter(|b| !b.text.is_empty()) {
            out.push(Out::Event(if b.thinking { EventBody::Thinking { block: b.id, text: b.text } } else { EventBody::Text { block: b.id, text: b.text } }));
        }
    }

    fn piece(&mut self, thinking: bool, u: &Value, out: &mut Vec<Out>) {
        self.begin(out);
        self.show_tools(out);
        let (piece, message) = (block_text(&u["content"]), u["messageId"].as_str().map(String::from));
        if piece.is_empty() { return; }
        if self.block.as_ref().is_some_and(|b| b.thinking != thinking || b.message != message) { self.close_block(out); }
        let blocks = &mut self.blocks;
        let b = self.block.get_or_insert_with(|| { *blocks += 1; Block { id: BlockId(format!("b{blocks}")), thinking, message, text: String::new() } });
        b.text += &piece;
        let block = b.id.clone();
        out.push(Out::Live(if thinking { Live::Thinking { block, piece } } else { Live::Text { block, piece } }));
    }

    /// Shows the tools the agent named but told nothing more about.
    fn show_tools(&mut self, out: &mut Vec<Out>) {
        for (id, t) in self.tools.iter_mut().filter(|(_, t)| !t.shown) { t.shown = true; out.push(Out::Event(t.started(ToolId(id.clone())))); }
    }

    fn tool(&mut self, u: &Value, asking: bool, out: &mut Vec<Out>) {
        let Some(id) = u["toolCallId"].as_str() else { return };
        if u["sessionUpdate"] == "tool_call_update" && self.ended.contains(id) { return; }
        self.ended.remove(id);
        self.begin(out);
        self.close_block(out);
        let t = self.tools.entry(id.into()).or_default();
        let before = t.output.clone();
        t.merge(u);
        if !t.shown && (asking || t.is_told(u)) { t.shown = true; out.push(Out::Event(t.started(ToolId(id.into())))); }
        if let done @ ("completed" | "failed") = u["status"].as_str().unwrap_or_default() {
            let t = self.tools.remove(id).unwrap_or_default();
            self.ended.insert(id.into());
            out.push(Out::Event(EventBody::ToolEnded { tool: ToolId(id.into()), ok: done == "completed", output: t.output, files: t.files }));
        } else if t.output != before {
            let piece = t.output.strip_prefix(&before).unwrap_or(&t.output).to_string();
            out.push(Out::Live(Live::Tool { tool: ToolId(id.into()), piece }));
        }
    }

    fn drop_tools(&mut self, out: &mut Vec<Out>) {
        self.show_tools(out);
        for (id, t) in std::mem::take(&mut self.tools) { self.ended.insert(id.clone()); out.push(Out::Event(EventBody::ToolEnded { tool: ToolId(id), ok: false, output: t.output, files: t.files })); }
    }

    fn cancelled(open: &Open) -> Value {
        result(&open.rpc, match open.kind { Kind::Permission => json!({ "outcome": { "outcome": "cancelled" } }), Kind::Form { key, .. } => json!({ key: "cancel" }), Kind::Grok => grok::answer(&Answer::Skipped) })
    }

    /// Nobody waits for these any more. The agent still gets its answer, which it must have; `tell` is off when it is gone itself.
    fn drop_asks(&mut self, tell: bool, out: &mut Vec<Out>) {
        for (id, open) in std::mem::take(&mut self.asks) {
            if tell { out.push(send(format!("answer-{id}"), Self::cancelled(&open))); }
            out.push(Out::Event(EventBody::AskGone { ask: id }));
        }
    }

    fn ask(&mut self, m: &Value, line: &str, out: &mut Vec<Out>) {
        let (rpc, p, method) = (&m["id"], &m["params"], m["method"].as_str().unwrap_or_default());
        // A helper's question is the user's too, but we hear nothing more of its tool, and it doesn't begin our turn.
        let ours = p["sessionId"].is_null() || self.is_ours(p);
        let (kind, tool, title, details, what) = match method {
            "session/request_permission" => {
                let call = &p["toolCall"];
                let id = text(&call["toolCallId"]);
                // Before the question becomes part of the tool: `details` tells the two apart.
                let known = self.tools.get(&id).filter(|_| ours);
                let title = call["title"].as_str().map_or_else(|| known.map(|t| t.title.clone()).unwrap_or_default(), Into::into);
                let details = details(known, call);
                if ours { self.tool(call, true, out); }
                (Kind::Permission, Some(id), title, details, AskWhat::Approval { options: choices(&p["options"]), deny_with_reason: false })
            }
            "elicitation/create" | grok::MCP_FORM if p["mode"] == "form" && (self.is_grok || method != grok::MCP_FORM) => {
                let (message, schema) = (text(&p["message"]), p["requestedSchema"].clone());
                let questions = questions(&message, &schema, &field_order(line));
                let from = p["serverName"].as_str().map_or(String::new(), |s| format!("Asked by the MCP server \"{s}\"."));
                (Kind::Form { schema, key: if method == grok::MCP_FORM { "outcome" } else { "action" } }, p["toolCallId"].as_str().map(Into::into), message, from, AskWhat::Questions { questions })
            }
            _ => match grok::ask(method, p).filter(|_| self.is_grok) {
                Some((title, details, what)) => (Kind::Grok, p["toolCallId"].as_str().map(Into::into), title, details, what),
                None => {
                    let no = json!({ "jsonrpc": "2.0", "id": rpc, "error": { "code": -32601, "message": "Method not found" } });
                    let id = self.once(format!("refuse-{rpc}"));
                    out.push(send(id, no));
                    if method == grok::MCP_FORM && self.is_grok { out.push(notice(NoticeLevel::Warning, format!("An MCP server asked for something that can only be done in Grok's own program: {}", text(&p["message"])))); }
                    return out.push(Out::Event(EventBody::Unknown { line: line.into() }));
                }
            },
        };
        if ours { self.begin(out); self.close_block(out); }
        // The run is in it, so a late answer can't land on a question of another run.
        let id = AskId(self.once(format!("{}:{rpc}", self.spec.run)));
        let open = Open { rpc: rpc.clone(), tool: tool.clone(), what: what.clone(), kind };
        if self.stopping { return out.push(send(format!("answer-{id}"), Self::cancelled(&open))); }
        self.asks.insert(id.clone(), open);
        out.push(Out::Event(EventBody::Asked { ask: Ask { id, tool: tool.filter(|t| ours && self.tools.contains_key(t)).map(ToolId), title, details, what } }));
    }

    fn turn_over(&mut self, rpc: &str, r: Result<&Value, &Value>, out: &mut Vec<Out>) {
        let Some(at) = self.prompts.iter().position(|p| p.rpc == rpc) else { return };
        if at > 0 || self.own_turn {
            // Taken out of the agent's own line, while something else is worked on. Not read, unless the agent says it ended well.
            let Some(message) = self.prompts.remove(at).and_then(|p| p.message) else { return };
            self.over.insert(message.to_string());
            let read = r.is_ok_and(|r| r["stopReason"] == "end_turn");
            if let Err(e) = r { out.push(notice(NoticeLevel::Warning, format!("The agent didn't take the message: {}", error_text(e)))); }
            if !read { *self.dropped.entry(message).or_default() += 1; }
            return out.push(Out::Event(EventBody::MessageMoved { message, state: if read { MessageState::Answered } else { MessageState::Unclear } }));
        }
        self.begin(out);
        self.close_block(out);
        let end = match r {
            Ok(r) => match r["stopReason"].as_str() {
                Some("end_turn") => TurnEnd::Finished,
                Some("cancelled") => TurnEnd::Stopped,
                other => TurnEnd::Failed { reason: match other { Some("max_tokens") => "The answer got too long.".into(), Some("max_turn_requests") => "The turn took too many steps.".into(), Some("refusal") => "The agent refuses to go on.".into(), o => format!("The agent ended the turn: {}", o.unwrap_or("no reason given")) }, why: FailWhy::Other },
            },
            Err(_) if self.stopping => TurnEnd::Stopped,
            Err(e) => {
                let reason = error_text(e);
                let low = reason.to_lowercase();
                let why = if e["code"] == -32000 { FailWhy::SignIn } else if ["usage limit", "rate limit", "quota", "429"].iter().any(|w| low.contains(w)) { FailWhy::Limit } else { FailWhy::Other };
                TurnEnd::Failed { reason, why }
            }
        };
        if let Ok(r) = r { self.tell_tokens(r, out); }
        self.turn_ends(end, out);
        if let Some(message) = self.prompts.pop_front().and_then(|p| p.message) { self.over.insert(message.to_string()); out.push(Out::Event(EventBody::MessageMoved { message, state: MessageState::Answered })); }
        self.tell_ready(out);
        self.ask_limits(out);
    }

    fn tell_tokens(&mut self, r: &Value, out: &mut Vec<Out>) {
        let (usage, meta) = (if r["usage"].is_object() { &r["usage"] } else { &r["_meta"]["usage"] }, &r["_meta"]);
        let model = meta["modelId"].as_str().map(String::from).or_else(|| self.config.get("model").map(|s| s.current));
        let mut all: Vec<_> = match usage["modelUsage"].as_object().filter(|m| m.len() > 1) {
            Some(each) => each.iter().map(|(m, u)| tokens(u, Some(m.clone()))).collect(),
            None if usage.is_object() => vec![tokens(usage, model.clone())],
            None => vec![],
        };
        // A stopped turn of Grok says 0 here, which means "not known".
        if self.is_grok && let (Some(used), Some(size)) = (meta["totalTokens"].as_u64().filter(|n| *n > 0), grok::context_size(&self.models, model.as_deref())) { self.context = Some((used, size)); }
        if let Some((used, size)) = self.context.take() {
            let at = all.iter().position(|t| t.model == model).unwrap_or_else(|| { all.push(Tokens { model, ..Tokens::default() }); all.len() - 1 });
            (all[at].context, all[at].context_size) = (Some(used), Some(size));
        }
        out.extend(all.into_iter().map(|tokens| Out::Event(EventBody::TokensUsed { tokens })));
    }

    fn on_answer(&mut self, m: &Value, line: &str, out: &mut Vec<Out>) {
        let rpc = m["id"].to_string();
        let Some(asked) = self.waiting.remove(&rpc) else { return out.push(Out::Event(EventBody::Unknown { line: line.into() })) };
        let r = if m["error"].is_object() { Err(&m["error"]) } else { Ok(&m["result"]) };
        match (asked, r) {
            (Asked::Prompt, r) => self.turn_over(&rpc, r, out),
            (Asked::Init, Ok(r)) => {
                (self.init, self.is_grok) = (r.clone(), grok::is_grok(r));
                if r["protocolVersion"] != 1 { return self.cannot_start(&format!("This agent speaks version {} of ACP, and we only version 1.", r["protocolVersion"]), FailWhy::Other, out); }
                self.tell_abilities(out);
                if !self.is_grok { return self.open_session(out); }
                match grok::saved_login(r) {
                    Some(m) => out.push(send("open-sign-in", request("open-sign-in", "authenticate", json!({ "methodId": m, "_meta": { "headless": true } })))),
                    None => self.sign_in(out),
                }
            }
            (Asked::SignIn, Ok(_)) => self.open_session(out),
            (Asked::SignIn, Err(e)) if e["code"] == -32000 => self.sign_in(out),
            (Asked::SignIn, Err(e)) => self.cannot_start(&format!("The agent couldn't sign in: {}. If this stays, sign in again in the agent's own program.", error_text(e)), FailWhy::Other, out),
            (Asked::Session { replay }, Ok(r)) => {
                self.replaying = false;
                if let Some(s) = r["sessionId"].as_str() { self.session = Some(s.into()); }
                let Some(session) = self.session.clone() else { return self.cannot_start("The agent didn't name the chat.", FailWhy::Other, out) };
                out.push(Out::Event(EventBody::SessionKnown { session: SessionId(session), agent_version: self.abilities.version.clone() }));
                if replay && self.is_grok { out.push(Out::HistoryDone); }
                self.config.take(r);
                self.models = r["models"].clone();
                self.tell_abilities(out);
                self.setup = ["model", "thought_level", "mode"].into();
                self.next_setup(out);
            }
            (Asked::Set { setup, mode }, r) => {
                match r {
                    Ok(r) => { if let Some(m) = mode { self.config.mode_changed(&m); } self.config.take(r); }
                    Err(e) => out.push(notice(NoticeLevel::Warning, format!("The agent didn't take the setting: {}", error_text(e)))),
                }
                self.tell_settings(out);
                if setup { self.next_setup(out); }
            }
            // Not asked by the user, so trouble with it is no news for the chat.
            (Asked::Limits, r) if rpc.starts_with("\"limits-own-") => if let Some(limits) = r.ok().and_then(grok::limits).filter(|l| *l != self.limits) { self.limits = limits.clone(); out.push(Out::Event(EventBody::LimitsSeen { limits })); },
            (Asked::Limits, r) => out.push(match r.map(grok::limits) {
                Ok(Some(limits)) => Out::Event(EventBody::LimitsSeen { limits }),
                Ok(None) => notice(NoticeLevel::Warning, "The agent told nothing about its limits that we can read."),
                Err(e) => notice(NoticeLevel::Warning, format!("The agent didn't tell its limits: {}", error_text(e))),
            }),
            (Asked::Init | Asked::Session { .. }, Err(e)) => {
                self.replaying = false;
                if e["code"] == -32000 { self.sign_in(out) } else { self.cannot_start(&format!("The agent couldn't open the chat: {}", error_text(e)), FailWhy::Other, out) }
            }
        }
    }

    fn on_update(&mut self, p: &Value, line: &str, out: &mut Vec<Out>) {
        let u = &p["update"];
        let what = u["sessionUpdate"].as_str().unwrap_or_default();
        // A helper with a session of its own: its text and settings aren't the chat's. Grok asks about its tools in our session, though, and those
        // are shown then: only here it is told what became of them.
        if !self.is_ours(p) { if what == "tool_call_update" && u["toolCallId"].as_str().is_some_and(|t| self.tools.contains_key(t)) { self.tool(u, false, out); } return; }
        if what == "config_option_update" { self.config.take(u); return self.tell_settings(out); }
        if self.replaying || p["_meta"]["isReplay"] == true {
            // Our history has all of this. Only Grok's replay names our messages.
            if self.is_grok && what == "user_message_chunk" && let Some(id) = u["_meta"]["messageId"].as_str().and_then(|s| s.parse().ok()) { out.push(Out::HistoryHas(id)); }
            return;
        }
        match what {
            "agent_message_chunk" => self.piece(false, u, out),
            "agent_thought_chunk" => self.piece(true, u, out),
            "tool_call" | "tool_call_update" => self.tool(u, false, out),
            "current_mode_update" => { self.config.mode_changed(u["currentModeId"].as_str().unwrap_or_default()); self.tell_settings(out); }
            "usage_update" => if let (Some(used), Some(size)) = (u["used"].as_u64(), u["size"].as_u64()) { self.context = Some((used, size)); },
            "session_info_update" => if let Some(t) = u["title"].as_str().filter(|t| self.told.3.as_deref() != Some(*t)) {
                self.told.3 = Some(t.into());
                out.push(Out::Event(EventBody::TitleChanged { title: t.into(), by: TitleBy::Agent }));
            },
            "user_message_chunk" | "plan" | "available_commands_update" => {}
            _ => out.push(Out::Event(EventBody::Unknown { line: line.into() })),
        }
    }

    fn on_in(&mut self, line: &str, out: &mut Vec<Out>) {
        if line.trim().is_empty() { return; }
        let m: Value = serde_json::from_str(line).unwrap_or_default();
        let (Some(method), p) = (m["method"].as_str(), &m["params"]) else {
            return if m["id"].is_null() { out.push(Out::Event(EventBody::Unknown { line: line.into() })) } else { self.on_answer(&m, line, out) };
        };
        // Outside a turn no end comes to close a text: anything but more of it does.
        if !self.in_turn && !p["update"]["sessionUpdate"].as_str().is_some_and(|u| u.ends_with("_chunk")) { self.close_block(out); }
        if !m["id"].is_null() { return self.ask(&m, line, out); }
        match method {
            "session/update" => self.on_update(p, line, out),
            "$/cancel_request" => {
                let gone: Vec<_> = self.asks.iter().filter(|(_, o)| o.rpc == p["requestId"]).map(|(id, _)| id.clone()).collect();
                for id in gone { if let Some(open) = self.asks.remove(&id) { out.push(send(format!("answer-{id}"), Self::cancelled(&open))); out.push(Out::Event(EventBody::AskGone { ask: id })); } }
            }
            _ if self.is_grok || method.starts_with("_x.ai/") => {
                let update = p["update"]["sessionUpdate"].as_str().unwrap_or_default();
                // It has a line of its own, and says when a message's turn has come.
                if method == "_x.ai/queue/changed" { self.works_on(p, out); }
                if update == "turn_completed" && !self.replaying && self.is_ours(p) && !p["update"]["prompt_id"].as_str().is_some_and(|id| self.over.contains(id) || self.is_waiting(id)) {
                    self.over.extend(p["update"]["prompt_id"].as_str().map(Into::into));
                    let late = self.unsaid > 0;
                    self.unsaid -= u32::from(late);
                    if self.own_turn && !late { self.close_block(out); }
                    if self.own_turn { self.tell_tokens(&p["update"], out); }
                    if !late { self.own_turn_over(match p["update"]["stop_reason"].as_str() { Some("end_turn") | None => TurnEnd::Finished, Some("cancelled") => TurnEnd::Stopped, Some(o) => TurnEnd::Failed { reason: format!("The agent ended the turn: {o}"), why: FailWhy::Other } }, out); }
                }
                if !self.replaying && self.is_ours(p) && let Some((id, work)) = grok::background(&p["update"]) {
                    match work { Some((what, helper)) => { self.background.insert(id, Work { what, helper }); } None => { self.background.remove(&id); } }
                    self.background_changed(out);
                }
                if update == "interaction_resolved" && let Some(tool) = p["update"]["tool_call_id"].as_str().filter(|t| !t.is_empty()) {
                    // Answered by us: gone from the list already. Else it was settled without us.
                    let gone: Vec<_> = self.asks.iter().filter(|(_, o)| o.tool.as_deref() == Some(tool)).map(|(id, _)| id.clone()).collect();
                    for ask in gone { self.asks.remove(&ask); out.push(Out::Event(EventBody::AskGone { ask })); }
                }
                if !grok::is_noise(method, update) { out.push(Out::Event(EventBody::Unknown { line: line.into() })); }
            }
            _ => out.push(Out::Event(EventBody::Unknown { line: line.into() })),
        }
    }

    fn is_waiting(&self, id: &str) -> bool { id.parse().is_ok_and(|m| self.prompts.iter().any(|q| q.message == Some(m))) }

    /// Grok says what it works on now, a message of ours or something of its own, or that it has nothing left.
    fn works_on(&mut self, p: &Value, out: &mut Vec<Out>) {
        let running = p["runningPromptId"].as_str();
        let message: Option<MessageId> = running.and_then(|s| s.parse().ok());
        // First, because one that goes again was over before.
        if message.is_some() && self.prompts.front().is_some_and(|f| f.message == message) {
            self.unsaid += u32::from(self.own_turn);
            self.own_turn_over(TurnEnd::Stopped, out);
            return self.begin(out);
        }
        if running.is_some_and(|r| self.over.contains(r)) { return; }
        if !self.is_ours(p) || !self.ready || self.replaying { return; }
        if running.is_none() { self.unsaid += u32::from(self.own_turn); return self.own_turn_over(TurnEnd::Finished, out); }
        if self.in_turn || running.is_some_and(|r| self.is_waiting(r)) { return; }
        self.turn_starts(out);
        self.runs = running.map(Into::into);
        self.own_turn = true;
        self.tell_ready(out);
    }

    /// A line of ours, now that it is in the log.
    fn on_out(&mut self, line: &str, out: &mut Vec<Out>) {
        let m: Value = serde_json::from_str(line).unwrap_or_default();
        let (rpc, p) = (m["id"].to_string(), &m["params"]);
        let asked = match m["method"].as_str() {
            Some("initialize") => Asked::Init,
            Some("authenticate") => Asked::SignIn,
            Some(s @ ("session/new" | "session/load" | "session/resume")) => {
                self.session = p["sessionId"].as_str().map(Into::into);
                self.replaying = s == "session/load";
                Asked::Session { replay: self.replaying }
            }
            Some("session/set_config_option" | "session/set_mode") => {
                Asked::Set { setup: rpc.starts_with("\"open-"), mode: p["modeId"].as_str().map(Into::into) }
            }
            Some("session/prompt") => {
                // The id of the request is the message's; `_meta` is for a line another program wrote, as in the recordings.
                let message = m["id"].as_str().and_then(|s| s.strip_prefix("message-")).map(|s| s.split('#').next().unwrap_or(s)).or(p["_meta"]["promptId"].as_str()).and_then(|s| s.parse().ok());
                if !self.in_turn { self.close_block(out); }
                self.prompts.push_back(Prompt { rpc: rpc.clone(), message });
                self.tell_ready(out);
                Asked::Prompt
            }
            Some(grok::LIMITS) => Asked::Limits,
            Some("session/cancel") => {
                self.stopping = !self.prompts.is_empty() || self.own_turn;
                return self.drop_asks(true, out);
            }
            Some(_) => return,
            None => {
                let Some(id) = self.asks.iter().find(|(_, o)| o.rpc == m["id"]).map(|(id, _)| id.clone()) else { return };
                let Some(open) = self.asks.remove(&id) else { return };
                let r = &m["result"];
                let answer = match (&open.kind, &open.what) {
                    (Kind::Permission, _) => r["outcome"]["optionId"].as_str().map(|o| Answer::Choice { id: o.into(), reason: None }),
                    (Kind::Form { key, .. }, AskWhat::Questions { questions }) if r[*key] == "accept" => Some(read_answers(questions, &r["content"])),
                    (Kind::Grok, AskWhat::Questions { questions }) if r["outcome"] == "accepted" => Some(read_answers(questions, &r["answers"])),
                    (Kind::Grok, AskWhat::Approval { .. }) => r["outcome"].as_str().map(|o| Answer::Choice { id: o.into(), reason: r["feedback"].as_str().map(Into::into) }),
                    _ => None,
                };
                return out.push(Out::Event(EventBody::AskAnswered { ask: id, answer: answer.unwrap_or(Answer::Skipped) }));
            }
        };
        self.waiting.insert(rpc, asked);
    }

    fn over(&mut self, out: &mut Vec<Out>) {
        self.close_block(out);
        self.drop_asks(false, out);
        self.drop_tools(out);
        if self.in_turn { out.push(Out::Event(EventBody::TurnEnded { end: TurnEnd::CutOff, need: None })); }
        if !self.ready && let Some(e) = self.last_error.take() { out.push(notice(NoticeLevel::Error, e)); }
        (self.in_turn, self.stopping, self.ready, self.own_turn, self.waits, self.turn_end) = (false, false, false, false, None, None);
        self.unsaid = 0;
        self.background.clear();
        self.prompts.clear();
        self.tell_ready(out);
    }
}

impl Plugin for Acp {
    fn launch(&self) -> Launch { self.spec.agent.clone() }

    fn opening(&self) -> Vec<SendLine> {
        // No files and no terminal: the agent does that itself, so it never waits for an engine that is away.
        let p = json!({ "protocolVersion": 1, "clientCapabilities": { "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false, "elicitation": { "form": {} } }, "clientInfo": { "name": "loafinity", "version": env!("CARGO_PKG_VERSION") } });
        vec![SendLine { id: "open-start".into(), line: request("open-start", "initialize", p).to_string() }]
    }

    fn compose(&self, what: &ToAgent) -> Result<Vec<SendLine>, Refused> {
        let not_now = |s: &str| Refused::NotNow(s.into());
        if !self.ready && !matches!(what, ToAgent::Answer { .. }) { return Err(not_now("the agent isn't ready yet")); }
        let (id, line) = match what {
            ToAgent::Message { message, text, images, paths, now } => {
                if *now && !self.abilities.send_now || !images.is_empty() && !self.abilities.images { return Err(Refused::CannotDo); }
                if !now && (!self.prompts.is_empty() || self.own_turn) { return Err(not_now("the agent is working")); }
                let mut blocks = vec![];
                // Some model services refuse an empty text.
                if !text.is_empty() || images.is_empty() && paths.is_empty() { blocks.push(json!({ "type": "text", "text": text })); }
                blocks.extend(images.iter().map(|i| json!({ "type": "image", "mimeType": i.mime, "data": i.base64 })));
                blocks.extend(paths.iter().map(|p| json!({ "type": "resource_link", "uri": file_uri(p), "name": p.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(p) })));
                // One that came back unread may go again, with an id of its own so the keeper passes it on.
                let id = match self.dropped.get(message) { None => format!("message-{message}"), Some(n) => format!("message-{message}#{}", n + 1) };
                (id.clone(), request(&id, "session/prompt", self.prompt(*message, blocks, *now)))
            }
            ToAgent::Answer { ask, answer } => {
                let open = self.asks.get(ask).ok_or_else(|| Refused::NoSuchAsk(ask.clone()))?;
                match (&open.what, answer) {
                    (_, Answer::Skipped) | (AskWhat::Questions { .. }, Answer::Questions { .. }) => {}
                    (AskWhat::Approval { options, .. }, Answer::Choice { id, .. }) if options.iter().any(|o| o.id == *id) => {}
                    _ => return Err(Refused::CannotDo),
                }
                let line = match (&open.kind, answer) {
                    (_, Answer::Skipped) => Self::cancelled(open),
                    (Kind::Permission, Answer::Choice { id, .. }) => result(&open.rpc, json!({ "outcome": { "outcome": "selected", "optionId": id } })),
                    (Kind::Form { schema, key }, Answer::Questions { answers }) => result(&open.rpc, json!({ *key: "accept", "content": fill_in(schema, answers).map_err(Refused::NotNow)? })),
                    _ => result(&open.rpc, grok::answer(answer)),
                };
                // The same id as "cancelled" after a stop: whichever is first counts, and the keeper drops the other.
                (format!("answer-{ask}"), line)
            }
            ToAgent::Stop { command } => {
                if self.prompts.is_empty() && self.asks.is_empty() && !self.own_turn { return Err(not_now("nothing is running")); }
                // The open questions are answered as "cancelled" once this line is in the log: see `on_out`.
                (format!("stop-{command}"), json!({ "jsonrpc": "2.0", "method": "session/cancel", "params": self.session_params(json!({})) }))
            }
            ToAgent::Set { command, setting } => {
                let change = match setting {
                    Setting::Model(m) => self.config.change("model", m),
                    Setting::Effort(e) => self.config.change("thought_level", e),
                    // Grok takes "auto" only when a session is opened, so also leaving it means a new start.
                    Setting::Permissions(p) if self.is_grok && (*p == Permissions::Auto) != (self.spec.permissions == Permissions::Auto) => return Err(not_now("the agent must be started again for this")),
                    Setting::Permissions(p) => self.mode_for(*p).and_then(|m| self.config.change("mode", &m)),
                    Setting::Folders(_) => None,
                };
                let (method, p) = change.ok_or(Refused::CannotDo)?;
                let id = format!("set-{command}");
                (id.clone(), request(&id, method, self.session_params(p)))
            }
            ToAgent::AskLimits { command } => {
                if !self.abilities.ask_limits { return Err(Refused::CannotDo); }
                let id = format!("limits-{command}");
                (id.clone(), request(&id, grok::LIMITS, self.session_params(json!({}))))
            }
        };
        Ok(vec![SendLine { id: LineId(id), line: line.to_string() }])
    }

    fn on_record(&mut self, _at: Millis, said: &Said) -> Vec<Out> {
        let mut out = vec![];
        match said {
            Said::Started { .. } => {}
            Said::In { line, cut: true } => {
                out.push(notice(NoticeLevel::Warning, "The agent sent more than fits in one line; a part is missing here."));
                out.push(Out::Event(EventBody::Unknown { line: line.chars().take(4000).collect() }));
            }
            Said::In { line, .. } => self.on_in(line, &mut out),
            Said::Out { line, .. } => self.on_out(line, &mut out),
            Said::Err { line } => if !line.trim().is_empty() { self.last_error = Some(line.clone()); },
            Said::Ended { .. } | Said::CouldNotStart { .. } => self.over(&mut out),
        }
        out
    }

    fn on_lost(&mut self) -> Vec<Out> { let mut out = vec![]; self.over(&mut out); out }
    fn history(&self) -> HistoryWay { if self.is_grok { HistoryWay::WhenResuming } else { HistoryWay::None } }
    fn arrived(&self, _: &str, _: MessageId) -> Arrived { Arrived::CannotTell }
}

fn file_uri(path: &str) -> String {
    let path = path.replace('\\', "/");
    // `\\?\` only says that Windows may take the path as it is.
    let path = match path.strip_prefix("//?/") { Some(p) => p.strip_prefix("UNC/").map_or_else(|| p.into(), |share| format!("//{share}")), None => path };
    // A share's server is the host of the address.
    let mut uri = String::from(if path.starts_with("//") { "file:" } else if path.starts_with('/') { "file://" } else { "file:///" });
    for b in path.bytes() { if b.is_ascii_alphanumeric() || b"/:.-_~".contains(&b) { uri.push(b as char) } else { uri += &format!("%{b:02X}") } }
    uri
}
