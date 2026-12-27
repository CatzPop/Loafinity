#![allow(dead_code)]
use loaf_agent_acp::Acp;
use loaf_core::{event::*, ids::*, keeper::Said, plugin::*};
use serde_json::{Value, json};

pub fn spec() -> RunSpec {
    let id = "11111111-1111-4111-8111-111111111111";
    RunSpec {
        run: id.parse().unwrap(), agent: Launch { program: "agent".into(), cwd: r"C:\work\demo".into(), ..Launch::default() }, resume: None, new_session: id.into(), folders: vec![],
        model: None, effort: None, permissions: Permissions::AskFirst, note: None, home: r"C:\home".into(),
    }
}
pub fn plugin() -> Acp { Acp::new(spec()) }
pub fn recording(name: &str) -> Vec<Said> {
    std::fs::read_to_string(format!("{}/tests/recordings/{name}.jsonl", env!("CARGO_MANIFEST_DIR"))).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}
pub fn play(p: &mut Acp, said: &[Said]) -> Vec<Out> { said.iter().flat_map(|s| p.on_record(0, s)).collect() }
pub fn events(outs: &[Out]) -> Vec<&EventBody> { outs.iter().filter_map(|o| if let Out::Event(e) = o { Some(e) } else { None }).collect() }
pub fn sent(outs: &[Out]) -> Vec<&SendLine> { outs.iter().filter_map(|o| if let Out::Send(l) = o { Some(l) } else { None }).collect() }
pub fn abilities(outs: &[Out]) -> &Abilities { outs.iter().rev().find_map(|o| if let Out::Abilities(a) = o { Some(a) } else { None }).unwrap() }
pub fn sent_message(said: &[Said]) -> MessageId {
    said.iter().find_map(|s| if let Said::Out { line, .. } = s { serde_json::from_str::<Value>(line).unwrap()["params"]["_meta"]["promptId"].as_str()?.parse().ok() } else { None }).unwrap()
}
pub fn kinds(events: &[&EventBody]) -> Vec<String> {
    events.iter().map(|e| {
        let v = serde_json::to_value(e).unwrap();
        match v["kind"].as_str().unwrap() {
            "message_moved" => v["state"].as_str().unwrap().into(),
            "setting_changed" => format!("setting:{}", v["setting"]["what"].as_str().unwrap()),
            "turn_ended" => format!("turn_ended:{}", v["end"]["how"].as_str().unwrap()),
            k => k.to_string(),
        }
    }).collect()
}

/// Plays the engine and keeper: every line the plug-in sends is in the log at once.
pub struct Chat { pub p: Acp, pub log: Vec<Said>, pub outs: Vec<Out> }
impl Chat {
    pub fn new(spec: RunSpec) -> Self {
        let mut c = Self { p: Acp::new(spec), log: vec![], outs: vec![] };
        for l in c.p.opening() { c.out(l); }
        c
    }
    pub fn record(&mut self, s: Said) -> Vec<Out> {
        self.log.push(s.clone());
        let mut new = self.p.on_record(0, &s);
        for o in new.clone() { if let Out::Send(l) = o { new.extend(self.out(l)); } }
        self.outs.extend(new.clone());
        new
    }
    fn out(&mut self, l: SendLine) -> Vec<Out> { self.log.push(Said::Out { id: l.id.clone(), line: l.line.clone() }); let new = self.p.on_record(0, &Said::Out { id: l.id, line: l.line }); self.outs.extend(new.clone()); new }
    pub fn say(&mut self, v: Value) -> Vec<Out> { self.record(Said::In { line: v.to_string(), cut: false }) }
    pub fn update(&mut self, u: Value) -> Vec<Out> { self.say(json!({ "method": "session/update", "params": { "sessionId": "s1", "update": u } })) }
    pub fn tell(&mut self, what: &ToAgent) -> Vec<Out> { let l = self.p.compose(what).unwrap(); l.into_iter().flat_map(|l| self.record(Said::Out { id: l.id, line: l.line })).collect() }
    /// The last line we sent, as JSON.
    pub fn last(&self) -> Value { self.log.iter().rev().find_map(|s| if let Said::Out { line, .. } = s { serde_json::from_str(line).ok() } else { None }).unwrap() }
    pub fn reply(&mut self, r: Value) -> Vec<Out> { let id = self.last()["id"].clone(); self.say(json!({ "id": id, "result": r })) }
}
