//! The two real plug-ins talk to the fake agent, so that it can't drift away from what they read. The same story in both dialects
//! must give the same kinds of events.

mod common;
use common::*;
use loaf_core::{event::*, ids::*, keeper::Said, plugin::*};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Plays the keeper and the engine: writes down each line both ways, and passes it on.
struct Chat { a: Agent, p: Box<dyn Plugin>, events: Vec<EventBody>, in_history: Vec<MessageId>, ready: bool, abilities: Option<Abilities> }

impl Chat {
    fn start(dir: &Path, claude: bool, script: &Value, resume: Option<SessionId>) -> Self {
        let work = dir.join("work");
        let spec = RunSpec {
            run: RunId::new(), agent: Launch { program: "fake".into(), cwd: work, ..Launch::default() }, resume, new_session: "33333333-3333-4333-8333-333333333333".into(),
            folders: vec![], model: None, effort: None, permissions: Permissions::AskFirst, note: None, home: dir.join("home"),
        };
        let p: Box<dyn Plugin> = if claude { Box::new(loaf_agent_claude::Claude::new(spec)) } else { Box::new(loaf_agent_acp::Acp::new(spec)) };
        let args = p.launch().args;
        let mut c = Self { a: Agent::start(dir, if claude { "claude" } else { "acp" }, script, &args.iter().map(String::as_str).collect::<Vec<_>>()), p, events: vec![], in_history: vec![], ready: false, abilities: None };
        for l in c.p.opening() { c.pass(l); }
        c.until("ready", |c| c.ready);
        c
    }
    fn hear(&mut self, said: &Said) {
        for o in self.p.on_record(1_800_000_000_000, said) {
            match o {
                Out::Event(e) => self.events.push(e),
                Out::Send(l) => self.pass(l),
                Out::Ready(r) => self.ready = r != Readiness::No,
                Out::HistoryHas(m) => self.in_history.push(m),
                Out::Abilities(a) => self.abilities = Some(*a),
                Out::Live(_) | Out::HistoryDone => {}
            }
        }
    }
    fn pass(&mut self, l: SendLine) {
        self.hear(&Said::Out { id: l.id, line: l.line.clone() });
        self.a.send(serde_json::from_str(&l.line).unwrap());
    }
    #[track_caller]
    fn until(&mut self, what: &str, fits: impl Fn(&Self) -> bool) {
        while !fits(self) {
            match self.a.next() { Some(v) => self.hear(&Said::In { line: v.to_string(), cut: false }), None => panic!("it ended before {what}: {:#?}", self.events) }
        }
    }
    fn tell(&mut self, what: ToAgent) { for l in self.p.compose(&what).unwrap() { self.pass(l); } }
    fn message(&mut self, text: &str) -> MessageId {
        let message = MessageId::new();
        self.tell(ToAgent::Message { message, text: text.into(), images: vec![], paths: vec![], now: false });
        message
    }
    #[track_caller]
    fn asked(&mut self) -> Ask {
        let from = self.events.len();
        self.until("an approval", |c| c.events[from..].iter().any(|e| matches!(e, EventBody::Asked { .. })));
        self.events.iter().rev().find_map(|e| match e { EventBody::Asked { ask } => Some(ask.clone()), _ => None }).unwrap()
    }
    fn choose(&mut self, ask: &Ask, kind: ChoiceKind) {
        let AskWhat::Approval { options, .. } = &ask.what else { panic!("{ask:?}") };
        let id = options.iter().find(|o| o.what == kind).unwrap().id.clone();
        self.tell(ToAgent::Answer { ask: ask.id.clone(), answer: Answer::Choice { id, reason: None } });
    }
    /// Until the turn has ended, and nothing more comes that belongs to it.
    #[track_caller]
    fn ended(&mut self) -> Vec<EventBody> {
        self.until("the end of the turn", |c| c.events.iter().any(|e| matches!(e, EventBody::TurnEnded { .. })) && c.events.iter().any(|e| matches!(e, EventBody::MessageMoved { state: MessageState::Answered, .. })));
        std::mem::take(&mut self.events)
    }
    fn session(&self) -> SessionId { self.events.iter().find_map(|e| match e { EventBody::SessionKnown { session, .. } => Some(session.clone()), _ => None }).expect("the chat has a name") }
}

/// The kinds of a story, without what only one agent tells.
fn kinds(events: &[EventBody]) -> Vec<String> {
    events.iter().filter(|e| !matches!(e, EventBody::LimitsSeen { .. } | EventBody::SessionKnown { .. } | EventBody::SettingChanged { .. } | EventBody::TitleChanged { .. })).map(|e| serde_json::to_value(e).unwrap()["kind"].as_str().unwrap().to_owned()).collect()
}
fn file(p: PathBuf) -> String { std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display())) }

fn story(claude: bool, grok: bool) -> (Vec<String>, Tokens) {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let mut tool = bash();
    tool["while_asked"] = json!([{ "crash": {} }]);
    let script = json!({ "grok": grok, "turns": [{ "when": "make", "do": [{ "think": "Let me see" }, { "tool": tool }, { "text": "done" }] }] });
    let mut a = Chat::start(dir, claude, &script, None);
    if grok { assert!(a.abilities.as_ref().unwrap().ask_limits, "it is taken for Grok"); }
    let first = a.message("make it");
    a.asked();
    let session = a.session();
    a.hear(&Said::Ended { code: Some(0), asked: false });
    assert!(a.events.iter().any(|e| matches!(e, EventBody::AskGone { .. })) && a.events.iter().any(|e| matches!(e, EventBody::TurnEnded { end: TurnEnd::CutOff, .. })));
    a.a.end();

    let mut b = Chat::start(dir, claude, &script, Some(session.clone()));
    // Did it arrive? Each agent its own way.
    match b.p.history() {
        HistoryWay::File { under, name } => {
            let path = loaf_fake_agent::claude_history_file(&dir.join("home"), &dir.join("work"), &session.0);
            assert!(path.starts_with(under) && path.ends_with(name));
            assert_eq!((b.p.arrived(&file(path.clone()), first), b.p.arrived(&file(path), MessageId::new())), (Arrived::Yes, Arrived::No));
        }
        HistoryWay::WhenResuming => assert_eq!(b.in_history, [first]),
        HistoryWay::None => assert!(!claude && !grok),
    }
    b.events.clear();
    b.message("make it now");
    let q = b.asked();
    b.choose(&q, ChoiceKind::AllowOnce);
    let events = b.ended();
    assert!(!events.iter().any(|e| matches!(e, EventBody::Unknown { .. } | EventBody::Notice { .. })), "{events:#?}");
    assert!(events.iter().any(|e| matches!(e, EventBody::ToolEnded { ok: true, output, .. } if output.contains("made it"))));
    let tokens = events.iter().find_map(|e| match e { EventBody::TokensUsed { tokens } => Some(tokens.clone()), _ => None }).expect("tokens");
    (kinds(&events), tokens)
}

#[test]
fn the_same_story_gives_the_same_events() {
    let (claude, k) = story(true, false);
    for grok in [true, false] {
        let (acp, t) = story(false, grok);
        let sorted = |v: &[String]| { let mut v = v.to_vec(); v.sort(); v };
        assert_eq!(sorted(&acp), sorted(&claude), "\nACP (grok: {grok}): {acp:#?}\nClaude: {claude:#?}");
        assert_eq!((t.input, t.output, t.cache_read, t.cache_write, t.context), (k.input, k.output, k.cache_read, k.cache_write, k.context), "grok: {grok}");
    }
    assert_eq!((k.input, k.output), (Some(2000), Some(50)));
}
