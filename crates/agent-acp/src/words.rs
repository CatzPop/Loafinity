//! ACP's shapes turned into the common ones, and back. Keeps no state.

use loaf_core::{event::*, ids::*, plugin::Model};
use serde::{Deserialize, Deserializer, de::{IgnoredAny, MapAccess, Visitor}};
use serde_json::{Map, Value, json};
use std::fmt;

pub fn text(v: &Value) -> String { v.as_str().unwrap_or_default().into() }
/// What an agent says about an error.
pub fn error_text(e: &Value) -> String { [text(&e["message"]), pretty(&e["data"])].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(": ") }
pub fn pretty(v: &Value) -> String {
    match v { Value::Null => String::new(), Value::String(s) => s.clone(), _ => serde_json::to_string_pretty(v).unwrap_or_default() }
}
fn list(v: &Value) -> impl Iterator<Item = &Value> { v.as_array().into_iter().flatten() }

/// The text of a content block; something that isn't text is named, not dropped.
pub fn block_text(c: &Value) -> String {
    match c["type"].as_str() {
        Some("text") => text(&c["text"]),
        Some("resource_link") => text(&c["uri"]),
        Some("resource") => c["resource"]["text"].as_str().map_or_else(|| format!("[{}]", text(&c["resource"]["uri"])), Into::into),
        Some(other) => format!("[{other}]"),
        None => String::new(),
    }
}

/// A tool as far as the agent has told about it. ACP tells it in pieces.
#[derive(Default)]
pub struct Tool { pub name: String, pub title: String, pub kind: ToolKind, pub input: Value, pub output: String, pub files: Vec<FileChange>, pub shown: bool, has_kind: bool }

impl Tool {
    /// Takes in a `tool_call`, a `tool_call_update` or the tool of an approval.
    pub fn merge(&mut self, u: &Value) {
        let own = &u["_meta"]["x.ai/tool"];
        for name in [&u["name"], &own["name"]] { if let Some(n) = name.as_str() { self.name = n.into(); break; } }
        if let Some(t) = u["title"].as_str() { self.title = t.into(); }
        if let Some(k) = u["kind"].as_str() {
            self.has_kind = true;
            self.kind = match k { "read" => ToolKind::Read, "edit" | "delete" | "move" => ToolKind::Edit, "search" => ToolKind::Search, "execute" => ToolKind::Command, "fetch" => ToolKind::Web, _ => ToolKind::Other };
        }
        // Grok calls its helpers "other".
        if own["name"] == "spawn_subagent" { (self.kind, self.has_kind) = (ToolKind::Agent, true); }
        // Once shown it stays as it was first told in full: later pieces repeat it with less.
        if !u["rawInput"].is_null() && !self.shown { self.input = u["rawInput"].clone(); }
        let diffs: Vec<_> = list(&u["content"]).filter(|c| c["type"] == "diff").map(|c| FileChange { path: text(&c["path"]), diff: Some(diff(c["oldText"].as_str(), c["newText"].as_str().unwrap_or_default())) }).collect();
        if !diffs.is_empty() { self.files = diffs; }
        if self.kind == ToolKind::Edit && self.files.is_empty() {
            self.files = list(&u["locations"]).filter_map(|l| l["path"].as_str()).map(|p| FileChange { path: p.into(), diff: None }).collect();
        }
        // Before it runs, the content is a description and not yet output.
        if matches!(u["status"].as_str(), Some("in_progress" | "completed" | "failed")) {
            let said: Vec<_> = list(&u["content"]).filter(|c| c["type"] == "content").map(|c| block_text(&c["content"])).collect();
            if !said.is_empty() { self.output = said.join("\n"); }
            if self.output.is_empty() && !u["rawOutput"].is_null() {
                self.output = ["output_for_prompt", "output"].iter().find_map(|k| u["rawOutput"][*k].as_str()).map_or_else(|| pretty(&u["rawOutput"]), Into::into);
            }
        }
    }

    /// Enough is known to show it.
    pub fn is_told(&self, u: &Value) -> bool {
        self.has_kind && has_input(&self.input) || matches!(u["status"].as_str(), Some("in_progress" | "completed" | "failed"))
    }

    pub fn started(&self, tool: ToolId) -> EventBody {
        let name = if self.name.is_empty() { &self.title } else { &self.name };
        EventBody::ToolStarted { tool, name: name.clone(), what: self.kind, title: self.title.clone(), input: self.input.clone() }
    }
}

fn has_input(input: &Value) -> bool { match input { Value::Null => false, Value::Object(o) => !o.is_empty(), _ => true } }

/// What is asked permission for, whole. `call` is the tool as the question tells it: that is what will run, so what was `known` before
/// only fills in what is missing there.
pub fn details(known: Option<&Tool>, call: &Value) -> String {
    let mut t = Tool { kind: known.map(|k| k.kind).unwrap_or_default(), ..Tool::default() };
    t.merge(call);
    let own_input = has_input(&t.input);
    if let Some(k) = known.filter(|_| !own_input) { t.input = k.input.clone(); }
    let own_diff = t.files.iter().any(|f| f.diff.is_some());
    if let Some(k) = known.filter(|k| !own_diff && !k.files.is_empty()) { t.files = k.files.clone(); }
    let mut parts: Vec<_> = t.files.iter().map(|f| format!("{}\n{}", f.path, f.diff.as_deref().unwrap_or_default())).collect();
    if !t.input["command"].is_null() { parts.push(command(&t.input)); }
    // A diff says it all, unless it is an older one than the input.
    else if t.files.iter().all(|f| f.diff.is_none()) || own_input && !own_diff && known.is_some_and(|k| k.input != t.input) {
        parts.extend(list(&call["content"]).filter(|c| c["type"] == "content").map(|c| block_text(&c["content"])));
        parts.push(pretty(&t.input));
    }
    parts.retain(|p| !p.trim().is_empty());
    parts.join("\n")
}

/// The command, and below it everything else that comes with it, such as another folder.
fn command(input: &Value) -> String {
    let word = |x: &Value| x.as_str().map_or_else(|| x.to_string(), Into::into);
    let mut lines = vec![input["command"].as_array().map_or_else(|| word(&input["command"]), |c| c.iter().map(word).collect::<Vec<_>>().join(" "))];
    // What Grok puts with every command and says nothing about what runs.
    let idle = |k: &str, v: &Value| matches!(k, "command" | "description" | "variant") || v.is_null() || k == "is_background" && *v == false;
    lines.extend(input.as_object().into_iter().flatten().filter(|(k, v)| !idle(k, v)).map(|(k, v)| format!("{k}: {}", word(v))));
    lines.join("\n")
}

/// The changed middle part, line by line.
fn diff(old: Option<&str>, new: &str) -> String {
    let (old, new): (Vec<_>, Vec<_>) = (old.unwrap_or_default().lines().collect(), new.lines().collect());
    let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[same..].iter().rev().zip(new[same..].iter().rev()).take_while(|(a, b)| a == b).count();
    let mut out = format!("@@ -{0},{1} +{0},{2} @@", same + 1, old.len() - tail - same, new.len() - tail - same);
    for l in &old[same..old.len() - tail] { out += &format!("\n-{l}"); }
    for l in &new[same..new.len() - tail] { out += &format!("\n+{l}"); }
    out
}

pub fn choices(options: &Value) -> Vec<Choice> {
    list(options).map(|o| {
        // A kind we don't know counts as the widest "yes", so nobody takes it for a "no" or for a small "yes".
        let what = match o["kind"].as_str() { Some("allow_once") => ChoiceKind::AllowOnce, Some("reject_once") => ChoiceKind::DenyOnce, Some("reject_always") => ChoiceKind::DenyAlways, _ => ChoiceKind::AllowAlways };
        Choice { id: text(&o["optionId"]), what, label: text(&o["name"]) }
    }).collect()
}

/// The settings of a session: `configOptions`, or the older `modes`.
#[derive(Clone, Default)]
pub struct Config { options: Value, modes: Value }

/// A setting with its values: (value, name, description).
pub struct Selector { pub id: String, pub current: String, pub values: Vec<(String, String, String)> }

impl Config {
    pub fn take(&mut self, v: &Value) {
        if v["configOptions"].is_array() { self.options = v["configOptions"].clone(); }
        if v["modes"].is_object() { self.modes = v["modes"].clone(); }
    }
    pub fn mode_changed(&mut self, mode: &str) { if self.modes.is_object() { self.modes["currentModeId"] = json!(mode); } }

    pub fn get(&self, category: &str) -> Option<Selector> {
        let o = list(&self.options).find(|o| o["category"] == category && o["type"] == "select")?;
        let one = |x: &Value| (text(&x["value"]), text(&x["name"]), text(&x["description"]));
        let values = list(&o["options"]).flat_map(|x| if x["options"].is_array() { list(&x["options"]).map(one).collect() } else { vec![one(x)] }).collect();
        Some(Selector { id: text(&o["id"]), current: text(&o["currentValue"]), values })
    }

    pub fn models(&self) -> Vec<Model> {
        let efforts = self.get("thought_level");
        let Some(models) = self.get("model") else { return vec![] };
        models.values.into_iter().map(|(id, name, about)| {
            // The agent tells the effort levels only of the model in use.
            let efforts = efforts.iter().filter(|_| id == models.current).flat_map(|e| e.values.iter().map(|v| v.0.clone())).collect();
            Model { id, real: None, name, about, efforts, costs_extra: false }
        }).collect()
    }

    /// The agent's own mode for one of our four words, only where the names leave no doubt.
    pub fn mode_for(&self, p: Permissions) -> Option<String> { self.mode_ids().into_iter().find(|m| meaning(m) == Some(p)) }
    pub fn permissions_now(&self) -> Option<Permissions> { meaning(&self.mode_now()?) }
    pub fn mode_now(&self) -> Option<String> { self.get("mode").map(|m| m.current).or_else(|| self.modes["currentModeId"].as_str().map(Into::into)) }
    fn mode_ids(&self) -> Vec<String> {
        self.get("mode").map_or_else(|| list(&self.modes["availableModes"]).map(|m| text(&m["id"])).collect(), |m| m.values.into_iter().map(|v| v.0).collect())
    }

    /// The method and what goes into it, besides the session.
    pub fn change(&self, category: &str, value: &str) -> Option<(&'static str, Value)> {
        match self.get(category) {
            Some(s) => s.values.iter().any(|v| v.0 == value).then(|| ("session/set_config_option", json!({ "configId": s.id, "value": value }))),
            None => (category == "mode" && self.mode_ids().iter().any(|m| m == value)).then(|| ("session/set_mode", json!({ "modeId": value }))),
        }
    }
}

fn meaning(mode: &str) -> Option<Permissions> {
    match mode.to_lowercase().replace(['-', '_'], "").as_str() { "default" => Some(Permissions::AskFirst), "acceptedits" | "autoedit" => Some(Permissions::EditsOk), "auto" => Some(Permissions::Auto), "plan" => Some(Permissions::PlanOnly), _ => None }
}

/// The names of a form's fields as the agent wrote them down: a [`Value`] sorts them.
pub fn field_order(line: &str) -> Vec<String> {
    #[derive(Default)]
    struct Names(Vec<String>);
    impl<'de> Deserialize<'de> for Names {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct Read;
            impl<'de> Visitor<'de> for Read {
                type Value = Names;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str("the fields of a form") }
                fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Names, A::Error> {
                    let mut names = vec![];
                    while let Some((name, _)) = m.next_entry::<String, IgnoredAny>()? { names.push(name); }
                    Ok(Names(names))
                }
            }
            d.deserialize_map(Read)
        }
    }
    #[derive(Deserialize)]
    struct Schema { properties: Names }
    #[derive(Deserialize)]
    struct Params { #[serde(rename = "requestedSchema")] schema: Schema }
    #[derive(Deserialize)]
    struct Line { params: Params }
    serde_json::from_str::<Line>(line).map(|l| l.params.schema.properties.0).unwrap_or_default()
}

/// A form (`elicitation/create`) as questions: one for each field, in this order.
pub fn questions(message: &str, schema: &Value, order: &[String]) -> Vec<Question> {
    let Some(fields) = schema["properties"].as_object() else { return vec![] };
    let mut sorted: Vec<_> = fields.iter().collect();
    sorted.sort_by_key(|(id, _)| order.iter().position(|o| o == *id));
    sorted.into_iter().map(|(id, f)| {
        let several = f["type"] == "array";
        let from = if several { &f["items"] } else { f };
        let mut options: Vec<_> = list(&from["enum"]).map(|v| QuestionOption { id: text(v), label: text(v), about: String::new() }).collect();
        options.extend(list(&from["oneOf"]).chain(list(&from["anyOf"])).map(|v| QuestionOption { id: text(&v["const"]), label: v["title"].as_str().map_or_else(|| text(&v["const"]), Into::into), about: text(&v["description"]) }));
        if f["type"] == "boolean" { options = [("true", "Yes"), ("false", "No")].map(|(id, l)| QuestionOption { id: id.into(), label: l.into(), about: String::new() }).into(); }
        let text = [&f["title"], &f["description"]].iter().find_map(|t| t.as_str()).unwrap_or(if fields.len() == 1 { message } else { id }).to_string();
        Question { id: id.clone(), text, own_text: options.is_empty(), options, several }
    }).collect()
}

/// The form filled in. `Err`: what is wrong with the answer.
pub fn fill_in(schema: &Value, answers: &[QuestionAnswer]) -> Result<Value, String> {
    let mut content = Map::new();
    for a in answers {
        let f = &schema["properties"][&a.question];
        let one = a.options.first().or(a.text.as_ref());
        let value = match (f["type"].as_str(), one) {
            (Some("array"), _) => json!(a.options),
            (_, None) => continue,
            (Some("boolean"), Some(s)) => json!(s == "true"),
            (Some("integer"), Some(s)) => json!(s.trim().parse::<i64>().map_err(|_| format!("\"{s}\" is not a whole number"))?),
            (Some("number"), Some(s)) => json!(s.trim().parse::<f64>().map_err(|_| format!("\"{s}\" is not a number"))?),
            (_, Some(s)) => json!(s),
        };
        content.insert(a.question.clone(), value);
    }
    if let Some(missing) = list(&schema["required"]).filter_map(Value::as_str).find(|k| !content.contains_key(*k)) { return Err(format!("\"{missing}\" needs an answer")); }
    Ok(Value::Object(content))
}

/// The answer to a question, read back from the line it was sent in.
pub fn read_answers(questions: &[Question], content: &Value) -> Answer {
    let word = |v: &Value| v.as_str().map_or_else(|| v.to_string(), Into::into);
    Answer::Questions { answers: questions.iter().filter(|q| !content[&q.id].is_null()).map(|q| {
        let given: Vec<String> = match &content[&q.id] { Value::Array(l) => l.iter().map(word).collect(), v => vec![word(v)] };
        let (options, own): (Vec<_>, Vec<_>) = given.into_iter().partition(|g| q.options.iter().any(|o| o.id == *g));
        QuestionAnswer { question: q.id.clone(), options, text: own.into_iter().next() }
    }).collect() }
}

/// What a turn used, in ACP's draft names or in Grok's, which differ in two words.
pub fn tokens(u: &Value, model: Option<String>) -> Tokens {
    let n = |k: &str| u[k].as_u64();
    Tokens { model, input: n("inputTokens"), output: n("outputTokens"), cache_read: n("cachedReadTokens"), cache_write: n("cachedWriteTokens").or(n("cacheCreationTokens")), thinking: n("thoughtTokens").or(n("reasoningTokens")), context: None, context_size: None }
}
