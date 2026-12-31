mod common;
use common::*;
use loaf_core::{command::*, event::*, ids::*, plugin::*, status::ChatState};
use loaf_store::*;
use serde_json::json;
use std::path::Path;

fn store() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join("new folder").join(FILE)).unwrap();
    (dir, s)
}
fn again(dir: &tempfile::TempDir, s: Store) -> Store { drop(s); Store::open(dir.path().join("new folder").join(FILE)).unwrap() }
fn ask(id: &str) -> EventBody {
    let options = vec![Choice { id: "once".into(), what: ChoiceKind::AllowOnce, label: "Yes".into() }];
    EventBody::Asked { ask: Ask { id: id.into(), tool: None, title: "Run a command".into(), details: "echo hello".into(), what: AskWhat::Approval { options, deny_with_reason: true } } }
}
fn yes() -> Answer { Answer::Choice { id: "once".into(), reason: None } }

#[test]
fn every_event_comes_back_as_it_was_also_the_big_ones() {
    let (dir, mut s) = store();
    let (c, m) = (chat(&mut s), MessageId::new());
    let r = run(&mut s, c);
    let big = "a line of output, änd more\n".repeat(20_000);
    let bodies = vec![
        EventBody::RunStarted { run: r, resumed: false },
        EventBody::MessageAdded { message: m, text: "hi \0 \"there\"".into(), attachments: vec![Attachment::Path { path: r"C:\p\a b.rs".into() }] },
        EventBody::ToolStarted { tool: "t".into(), name: "Write".into(), what: ToolKind::Edit, title: "x".into(), input: json!({ "content": big }) },
        EventBody::ToolEnded { tool: "t".into(), ok: true, output: big.clone(), files: vec![FileChange { path: "a.rs".into(), diff: Some(big.clone()) }] },
        EventBody::Unknown { line: "{\"type\":\"new\"}".into() },
    ];
    let mut saved = s.write(|w| w.add_records(r, vec![record(1, bodies[..2].to_vec()), record(5, bodies[2..].to_vec())])).unwrap();
    saved.extend(s.write(|w| w.add_events(c, 9000, vec![EventBody::Closed])).unwrap());
    let s = again(&dir, s);
    assert_eq!(all(&s, c), saved);
    assert_eq!(saved.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
    assert_eq!(saved.iter().map(|e| e.origin.map(|o| (o.pos, o.part))).collect::<Vec<_>>(), [Some((1, 0)), Some((1, 1)), Some((5, 0)), Some((5, 1)), Some((5, 2)), None]);
    assert_eq!(saved.iter().map(|e| e.body.clone()).take(5).collect::<Vec<_>>(), bodies);
    let size = std::fs::metadata(s.file()).unwrap().len();
    assert!(size < 400_000, "2 MB of the same line should be small when compressed, not {size}");
}

#[test]
fn a_log_played_again_adds_only_what_is_new() {
    let (dir, mut s) = store();
    let c = chat(&mut s);
    let r = run(&mut s, c);
    let log = |to: u64| (1..=to).map(|p| record(p, vec![text(format!("{p}a")), text(format!("{p}b"))])).collect::<Vec<_>>();
    assert_eq!(s.write(|w| w.add_records(r, log(3))).unwrap().len(), 6);
    let mut s = again(&dir, s);
    assert_eq!(s.run(r).unwrap().unwrap().read_pos, 3);
    // A newer plug-in makes more events of an old line: it still goes by position.
    let mut replay = log(5);
    replay[1].events.push(text("extra"));
    assert_eq!(s.write(|w| w.add_records(r, replay)).unwrap().len(), 4);
    assert!(s.write(|w| w.add_records(r, log(5))).unwrap().is_empty());
    assert_eq!(texts(&s, c), ["1a", "1b", "2a", "2b", "3a", "3b", "4a", "4b", "5a", "5b"]);
    // Only a position, no events.
    assert!(s.write(|w| w.add_records(r, vec![record(8, vec![])])).unwrap().is_empty());
    assert_eq!(s.run(r).unwrap().unwrap().read_pos, 8);
    assert!(matches!(s.write(|w| w.add_records(RunId::new(), log(1))), Err(Error::NotThere("run"))));
}

#[test]
fn all_or_nothing() {
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    let failed: Result<()> = s.write(|w| { w.add_events(c, 1, vec![text("lost")])?; w.rename_area(AreaId::new(), "x") });
    assert!(matches!(failed, Err(Error::NotThere("area"))));
    assert_eq!(all(&s, c), []);
    // An error that isn't passed on undoes everything too.
    let same = RunId::new();
    let swallowed = s.write(|w| {
        w.add_events(c, 1, vec![text("lost")])?;
        for _ in 0..2 { let _ = w.add_run(c, &spec(same), Path::new("l"), "p", 1); }
        let _ = w.add_events(c, 1, vec![text("also lost")]);
        Ok(())
    });
    assert!(swallowed.is_err());
    assert_eq!((all(&s, c), s.run(same).unwrap()), (vec![], None));
    s.write(|w| w.add_events(c, 1, vec![text("kept")])).unwrap();
    assert_eq!(texts(&s, c), ["kept"]);
}

#[test]
fn reading_on_and_scrolling_back() {
    let (_dir, mut s) = store();
    let (a, b) = (chat(&mut s), chat(&mut s));
    assert_eq!(s.last_pos().unwrap(), 0);
    for i in 1..=10 { s.write(|w| { w.add_events(a, i, vec![text(format!("a{i}"))])?; w.add_events(b, i, vec![text(format!("b{i}"))]) }).unwrap(); }
    let seqs = |(e, more): (Vec<Event>, bool)| (e.iter().map(|e| e.seq).collect::<Vec<_>>(), more);
    assert_eq!(seqs(s.history(a, None, 3).unwrap()), (vec![8, 9, 10], true));
    assert_eq!(seqs(s.history(a, Some(4), 3).unwrap()), (vec![1, 2, 3], false));
    assert_eq!(seqs(s.events_after(b, After::Seq(8), 9).unwrap()), (vec![9, 10], false));
    assert_eq!(seqs(s.events_after(b, After::Seq(0), 4).unwrap()), (vec![1, 2, 3, 4], true));
    assert_eq!(seqs(s.events_after(b, After::Pos(16), 9).unwrap()), (vec![9, 10], false));
    assert_eq!(s.last_pos().unwrap(), 20);
    // A position is never given out twice, or a screen would think it had seen the new event.
    s.write(|w| { w.delete_chat(a)?; w.delete_chat(b) }).unwrap();
    assert_eq!(s.last_pos().unwrap(), 20);
    let c = chat(&mut s);
    assert_eq!(s.write(|w| w.add_events(c, 1, vec![text("c")])).unwrap()[0].pos, 21);
}

#[test]
fn the_uses_of_one_tool_also_the_big_ones() {
    let (_dir, mut s) = store();
    let (a, b) = (chat(&mut s), chat(&mut s));
    let used = |name: &str, input| EventBody::ToolStarted { tool: "t".into(), name: name.into(), what: ToolKind::Other, title: "x".into(), input };
    let big = json!({ "prompt": "do it again\n".repeat(20_000) });
    s.write(|w| {
        w.add_events(a, 1, vec![used("Plan", json!({ "n": 1 })), used("Plans", json!({})), used("Other", json!({ "name": "Plan" })), text("\"name\":\"Plan\""), text("x".repeat(20_000))])?;
        w.add_events(b, 2, vec![used("Plan", json!({}))])?;
        w.add_events(a, 3, vec![used("Plan", big.clone()), used("Other", big.clone())])
    }).unwrap();
    assert_eq!(s.uses_of(a, "Plan").unwrap(), [(1, json!({ "n": 1 })), (3, big)]);
    assert_eq!(s.uses_of(a, "Pla").unwrap(), []);
}

#[test]
fn a_page_ends_early_before_it_gets_too_big_to_send() {
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    for _ in 0..5 { s.write(|w| w.add_events(c, 1, vec![text("x".repeat(9 << 20))])).unwrap(); }
    let (mut seq, mut seen) = (0, 0);
    loop {
        let (events, more) = s.events_after(c, After::Seq(seq), 100).unwrap();
        assert_eq!(events.len(), 1, "two are 18 MB");
        (seq, seen) = (events.last().unwrap().seq, seen + events.len());
        if !more { break; }
    }
    assert_eq!(seen, 5);
}

#[test]
fn the_line_of_a_chat_follows_its_events() {
    let (dir, mut s) = store();
    let c = chat(&mut s);
    let r = run(&mut s, c);
    let title = |t: &str, by| EventBody::TitleChanged { title: t.into(), by };
    let used = |i, o, context| EventBody::TokensUsed { tokens: Tokens { model: Some("m2".into()), input: Some(i), output: Some(o), context: Some(context), ..Default::default() } };
    s.write(|w| w.add_events(c, 5000, vec![
        EventBody::SettingChanged { setting: Setting::Model("m1".into()) }, EventBody::SettingChanged { setting: Setting::Permissions(Permissions::EditsOk) }, EventBody::SettingChanged { setting: Setting::Folders(vec![r"C:\q".into()]) },
        title("mine", TitleBy::User), title("the agent's", TitleBy::Agent), title("first", TitleBy::FirstMessage),
        EventBody::RunStarted { run: r, resumed: false }, EventBody::SessionKnown { session: "s9".into(), agent_version: Some("1.2".into()) }, EventBody::SessionKnown { session: "s9".into(), agent_version: None },
        EventBody::TurnStarted, used(100, 5, 105), used(50, 1, 60), ask("a1"), ask("a2"), EventBody::AskAnswered { ask: "a1".into(), answer: yes() },
    ])).unwrap();
    let mut s2 = again(&dir, s);
    let got = s2.chat(c).unwrap().unwrap();
    let l = &got.line;
    assert_eq!((l.title.as_str(), l.model.as_deref(), l.permissions, l.state, l.running), ("mine", Some("m1"), Permissions::EditsOk, ChatState::YourTurn, true));
    assert_eq!(l.asks.iter().map(|a| a.id.0.as_str()).collect::<Vec<_>>(), ["a2"]);
    assert_eq!((l.tokens.input, l.tokens.output, l.tokens.cache_read, l.tokens.context, l.changed, l.made), (Some(150), Some(6), None, Some(60), 5000, 1000));
    assert_eq!((got.session, got.agent_version), (Some("s9".into()), Some("1.2".into())));
    // An agent that is ended on purpose leaves its chat in its place in the list; one that dies is news.
    let at = |s: &mut Store, at, end| { s.write(|w| w.add_events(c, at, vec![EventBody::RunEnded { run: r, end }])).unwrap(); s.chat(c).unwrap().unwrap().line.changed };
    assert_eq!((at(&mut s2, 6000, RunEnd::Asked), at(&mut s2, 7000, RunEnd::Died { code: None })), (5000, 7000));
    s = s2;
    // The agent dies: nothing waits for the user any more, and the run is over.
    s.write(|w| w.add_records(r, vec![record(9, vec![EventBody::RunEnded { run: r, end: RunEnd::Died { code: Some(1) } }])])).unwrap();
    let l = s.chat(c).unwrap().unwrap().line;
    assert_eq!((l.state, l.asks.len(), l.running), (ChatState::Stopped, 0, false));
    assert!(s.open_runs().unwrap().is_empty() && s.runs(c).unwrap()[0].ended);
    assert_eq!(s.ask(c, &"a2".into()).unwrap().unwrap().state, AskState::Gone);
    assert_eq!(s.chats().unwrap(), [l]);
}

#[test]
fn what_the_agent_needs_is_in_the_line_until_it_goes_on() {
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    let r = run(&mut s, c);
    let mut need = |e: EventBody| { s.write(|w| w.add_events(c, 1, vec![e])).unwrap(); s.chat(c).unwrap().unwrap().line.need };
    let ended = |n| EventBody::TurnEnded { end: TurnEnd::Finished, need: Some(n) };
    let reply = Need::Reply("which one".into());
    assert_eq!(need(ended(reply.clone())), Some(reply.clone()));
    // An idle agent ended by us changes nothing for the user.
    assert_eq!(need(EventBody::RunEnded { run: r, end: RunEnd::Asked }), Some(reply));
    assert_eq!(need(EventBody::TurnStarted), None);
    assert!(need(ended(Need::Waiting("a build".into()))).is_some());
    assert_eq!(need(EventBody::RunEnded { run: r, end: RunEnd::Lost }), None);
}

#[test]
fn a_question_is_answered_once() {
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    s.write(|w| w.add_events(c, 1, vec![EventBody::TurnStarted, ask("a")])).unwrap();
    let mut give = |a: Answer| s.write(|w| w.give_answer(c, &"a".into(), &a)).unwrap();
    assert_eq!(give(yes()), AskState::Open);
    assert_eq!(give(Answer::Skipped), AskState::Given);
    assert_eq!(s.answers_given().unwrap(), [(c, "a".into(), yes())]);
    s.write(|w| w.add_events(c, 1, vec![EventBody::AskAnswered { ask: "a".into(), answer: yes() }, EventBody::AskGone { ask: "a".into() }])).unwrap();
    assert!(s.answers_given().unwrap().is_empty());
    let got = s.ask(c, &"a".into()).unwrap().unwrap();
    assert_eq!((got.state, got.answer), (AskState::Answered, Some(yes())));
    assert!(matches!(s.write(|w| w.give_answer(c, &"b".into(), &yes())), Err(Error::NotThere("question"))));
}

#[test]
fn messages_and_how_far_they_got() {
    let (dir, mut s) = store();
    let c = chat(&mut s);
    let (a, b) = (MessageId::new(), MessageId::new());
    s.write(|w| { w.add_events(c, 7, vec![message(a, "one"), message(b, "two")])?; w.set_when(b, When::After) }).unwrap();
    s.write(|w| w.add_events(c, 8, vec![EventBody::MessageMoved { message: a, state: MessageState::Sent }])).unwrap();
    let s = again(&dir, s);
    let waiting = s.messages(MessageState::Waiting).unwrap();
    assert_eq!(waiting, [SavedMessage { id: b, chat: c, seq: 2, at: 7, text: "two".into(), attachments: vec![], state: MessageState::Waiting, when: When::After }]);
    assert_eq!(s.message(a).unwrap().unwrap().state, MessageState::Sent);
    assert_eq!(s.message(MessageId::new()).unwrap(), None);
}

#[test]
fn a_command_done_twice_gives_the_same_answer() {
    let (dir, mut s) = store();
    let (one, two) = (CommandId::new(), CommandId::new());
    let c = s.write(|w| { let c = chat_in(w, r"C:\work\demo", "fake")?; w.command_done(one, 5, &Ok(Reply::Started { chat: c, message: None }))?; w.command_done(two, 50, &Err(Problem::CannotDo))?; Ok(c) }).unwrap();
    let mut s = again(&dir, s);
    assert_eq!(s.command_answer(one).unwrap(), Some(Ok(Reply::Started { chat: c, message: None })));
    s.write(|w| w.tidy(20)).unwrap();
    assert_eq!((s.command_answer(one).unwrap(), s.command_answer(two).unwrap()), (None, Some(Err(Problem::CannotDo))));
}

#[test]
fn one_folder_is_one_project_however_it_is_written() {
    let (_dir, mut s) = store();
    let mut same = |a: &str, b: &str| s.write(|w| Ok(w.project_for(Path::new(a))?.id == w.project_for(Path::new(b))?.id)).unwrap();
    assert!(!same(DEMO, OTHER));
    #[cfg(windows)]
    assert!(same(r"C:\Work\Demo", "c:/work/demo/"));
    #[cfg(unix)]
    {
        assert!(same("/Work/Demo", "/Work//./Demo/") && same("/", "//"));
        // Two folders, and a name with a `\` in it.
        assert!(!same("/Work/Demo", "/work/demo") && !same("/Work/Demo", r"/Work\Demo"));
    }
    // A Mac's disk mostly doesn't tell capitals apart, but it can: then a trusted folder must not vouch for the other one.
    #[cfg(target_os = "macos")]
    {
        let dir = tempfile::tempdir().unwrap();
        let [big, small] = ["Work", "work"].map(|n| dir.path().join(n));
        std::fs::create_dir(&big).unwrap();
        let two = std::fs::create_dir(&small).is_ok();
        println!("this disk tells capitals apart: {two}");
        assert_eq!(same(big.to_str().unwrap(), small.to_str().unwrap()), !two);
        let [one, other] = ["Caf\u{e9}", "Cafe\u{301}"].map(|n| dir.path().join(n));
        std::fs::create_dir(&one).unwrap();
        assert!(same(one.to_str().unwrap(), other.to_str().unwrap()));
    }
}

#[test]
fn projects_and_areas() {
    let (_dir, mut s) = store();
    let (p, q) = s.write(|w| Ok((w.project_for(Path::new(DEMO))?, w.project_for(Path::new(OTHER))?))).unwrap();
    assert_eq!((p.name.as_str(), p.trusted), ("Demo", false));
    s.write(|w| { w.trust(p.id, true)?; w.rename_project(p.id, "My demo") }).unwrap();
    assert_eq!(s.projects().unwrap(), [Project { trusted: true, name: "My demo".into(), ..p.clone() }, q.clone()]);

    let c = s.write(|w| chat_in(w, DEMO, "fake")).unwrap();
    let (top, mid, low) = s.write(|w| { let top = w.add_area(p.id, "top", None)?; let mid = w.add_area(p.id, "mid", Some(top.id))?; let low = w.add_area(p.id, "low", Some(mid.id))?; w.file_chat(c, Some(mid.id))?; Ok((top, mid, low)) }).unwrap();
    s.write(|w| { w.remove_area(mid.id)?; w.rename_area(low.id, "lower") }).unwrap();
    assert_eq!(s.areas().unwrap(), [top.clone(), Area { parent: Some(top.id), name: "lower".into(), ..low.clone() }]);
    assert_eq!(s.chat(c).unwrap().unwrap().line.area, Some(top.id));
    s.write(|w| w.remove_area(top.id)).unwrap();
    assert_eq!((s.chat(c).unwrap().unwrap().line.area, s.areas().unwrap()[0].parent), (None, None));
    // An area of another project is not for this chat, and not for its areas.
    let far = s.write(|w| w.add_area(q.id, "far", None)).unwrap();
    assert!(matches!(s.write(|w| w.file_chat(c, Some(far.id))), Err(Error::Refused(_))));
    assert!(matches!(s.write(|w| w.add_area(p.id, "x", Some(far.id))), Err(Error::Refused(_))));
    assert!(matches!(s.write(|w| w.file_chat(c, Some(mid.id))), Err(Error::NotThere("area"))));
}

#[test]
fn agents_tokens_and_limits() {
    let (_dir, mut s) = store();
    let env = Env([("API_KEY".to_string(), "made-up".to_string())].into());
    let setup = AgentSetup { id: "fake".into(), name: "Fake".into(), talk: Talk::Acp, program: "fake.exe".into(), args: vec!["--acp".into()], env };
    let abilities = Abilities { resume: true, version: Some("1".into()), ..Default::default() };
    s.write(|w| { w.save_agent(&setup)?; w.set_abilities(&setup.id, &abilities)?; w.set_tested(&setup.id, true) }).unwrap();
    // Another name keeps what is known about it.
    let setup = AgentSetup { name: "Faker".into(), ..setup };
    s.write(|w| w.save_agent(&setup)).unwrap();

    let (a, b) = s.write(|w| Ok((chat_in(w, r"C:\work\demo", "fake")?, chat_in(w, r"C:\work\demo", "other")?))).unwrap();
    let used = |i| EventBody::TokensUsed { tokens: Tokens { input: Some(i), output: Some(1), ..Default::default() } };
    let limit = |p, window: &str| EventBody::LimitsSeen { limits: vec![Limit { window: window.into(), used_percent: p, resets_at: Some(99) }] };
    s.write(|w| { w.add_events(a, 20, vec![used(10), used(5), limit(50.0, "week"), limit(3.0, "five_hour")])?; w.add_events(a, 10, vec![limit(40.0, "week")])?; w.add_events(b, 1, vec![used(100)]) }).unwrap();
    let limits = vec![Limit { window: "five_hour".into(), used_percent: 3.0, resets_at: Some(99) }, Limit { window: "week".into(), used_percent: 50.0, resets_at: Some(99) }];
    assert_eq!(s.agents().unwrap(), [SavedAgent { setup: setup.clone(), tested: true, abilities, limits: limits.clone() }]);
    // Another start command is another program: nobody has tried that.
    s.write(|w| w.save_agent(&AgentSetup { args: vec![], ..setup.clone() })).unwrap();
    assert!(!s.agents().unwrap()[0].tested);

    let sum = |i, o| Tokens { input: Some(i), output: Some(o), ..Default::default() };
    let by = vec![AgentUsage { agent: "fake".into(), tokens: sum(15, 2), limits: limits.clone() }, AgentUsage { agent: "other".into(), tokens: sum(100, 1), limits: vec![] }];
    assert_eq!(s.usage(None).unwrap(), (sum(115, 3), by.clone()));
    assert_eq!(s.usage(Some(a)).unwrap(), (sum(15, 2), vec![by[0].clone()]));
    // A number JSON can't hold must not spoil the history.
    let c = s.write(|w| chat_in(w, r"C:\work\demo", "fake")).unwrap();
    s.write(|w| w.add_events(c, 30, vec![limit(f64::INFINITY, "week")])).unwrap();
    assert_eq!(all(&s, c)[0].body, EventBody::LimitsSeen { limits: vec![] });
    assert_eq!(s.limits(&setup.id).unwrap(), limits);
    // What was used was used.
    s.write(|w| w.delete_chat(a)).unwrap();
    assert_eq!(s.usage(None).unwrap(), (sum(115, 3), by));
    s.write(|w| w.remove_agent(&setup.id)).unwrap();
    assert!(s.agents().unwrap().is_empty() && s.chat(b).unwrap().is_some());
}

#[test]
fn pictures_live_as_long_as_a_chat_uses_them() {
    let (_dir, mut s) = store();
    let (a, b) = (chat(&mut s), chat(&mut s));
    let image = ImageData { mime: "image/png".into(), base64: "iVBORw0KGgo=".into() };
    let [one, shared, unused] = s.write(|w| Ok([w.add_image(&image, 5)?, w.add_image(&image, 5)?, w.add_image(&image, 5)?])).unwrap();
    assert!(one.ends_with(".png") && one != shared);
    let with = |names: &[&String]| EventBody::MessageAdded { message: MessageId::new(), text: String::new(), attachments: names.iter().map(|n| Attachment::Image { name: n.to_string(), mime: "image/png".into() }).collect() };
    s.write(|w| { w.add_events(a, 6, vec![with(&[&one, &shared])])?; w.add_events(b, 6, vec![with(&[&shared, &"gone.png".to_string()])]) }).unwrap();
    s.write(|w| w.tidy(100)).unwrap();
    assert_eq!((s.image(&one).unwrap(), s.image(&unused).unwrap()), (Some(image.clone()), None));
    s.write(|w| w.delete_chat(a)).unwrap();
    assert_eq!((s.image(&one).unwrap(), s.image(&shared).unwrap()), (None, Some(image)));
}

/// A message that isn't sent yet is kept by the engine as a setting of the screen.
#[test]
fn pictures_of_a_kept_draft_are_not_tidied_away() {
    let (_dir, mut s) = store();
    let image = ImageData { mime: "image/png".into(), base64: "iVBORw0KGgo=".into() };
    let [kept, unused] = s.write(|w| Ok([w.add_image(&image, 5)?, w.add_image(&image, 5)?])).unwrap();
    let draft = serde_json::json!({ "draft 1": { "text": "look", "with": [{ "what": Attachment::Image { name: kept.clone(), mime: "image/png".into() }, "shown": "a.png" }] } });
    s.write(|w| { w.set_setting("screen:window", &draft)?; w.tidy(100) }).unwrap();
    assert_eq!((s.image(&kept).unwrap(), s.image(&unused).unwrap()), (Some(image), None));
    s.write(|w| { w.set_setting("screen:window", &serde_json::json!({}))?; w.tidy(100) }).unwrap();
    assert_eq!(s.image(&kept).unwrap(), None, "the draft is gone");
}

#[test]
fn a_deleted_chat_is_gone_everywhere() {
    let (_dir, mut s) = store();
    let (a, b) = (chat(&mut s), chat(&mut s));
    let r = run(&mut s, a);
    s.write(|w| { w.add_records(r, vec![record(1, vec![text("a secret plan"), ask("q"), message(MessageId::new(), "x")])])?; w.add_events(b, 1, vec![text("a secret too")]) }).unwrap();
    s.write(|w| w.delete_chat(a)).unwrap();
    assert_eq!((s.chat(a).unwrap(), all(&s, a), s.run(r).unwrap(), s.ask(a, &"q".into()).unwrap()), (None, vec![], None, None));
    assert!(s.messages(MessageState::Waiting).unwrap().is_empty());
    assert_eq!(s.search("secret", None, 9).unwrap().iter().map(|h| h.chat).collect::<Vec<_>>(), [b]);
    assert!(matches!(s.write(|w| w.delete_chat(a)), Err(Error::NotThere("chat"))));
    assert!(matches!(s.write(|w| w.add_events(a, 1, vec![text("late")])), Err(Error::NotThere("chat"))));
}

#[test]
fn searching() {
    let (_dir, mut s) = store();
    let (a, b) = (chat(&mut s), chat(&mut s));
    let questions = AskWhat::Questions { questions: vec![Question { id: "1".into(), text: "Which colour for the header?".into(), options: vec![], several: false, own_text: true }] };
    s.write(|w| {
        w.add_events(a, 1, vec![message(MessageId::new(), "Please fix the read_pos bug in Café.rs"), text("Fixed: the position was read twice."), EventBody::Thinking { block: "b".into(), text: "hidden thought".into() }])?;
        w.add_events(b, 2, vec![text("Nothing to fix here (yet)"), EventBody::Asked { ask: Ask { id: "q".into(), tool: None, title: "A question".into(), details: String::new(), what: questions } }])
    }).unwrap();
    let find = |t: &str, chat| s.search(t, chat, 10).unwrap().iter().map(|h| (h.chat, h.seq)).collect::<Vec<_>>();
    assert_eq!(find("fix", None), [(b, 1), (a, 2), (a, 1)]);
    assert_eq!(find("fix", Some(a)), [(a, 2), (a, 1)]);
    assert_eq!(find("FIX posit", None), [(a, 2)]);
    assert_eq!(find("read_pos", None), [(a, 1)]);
    assert_eq!(find("cafe.rs", None), [(a, 1)]);
    assert_eq!(find("which colour", None), [(b, 2)]);
    assert_eq!(find("hidden", None), []);
    // Nothing a user types is a command to the search.
    for odd in ["", "  ", "\"", "(yet)", "AND", "said:x", "a* OR", "-fix", "^fix", "NEAR(a b)", "{x}", "\0", "fix\0", "'", "日本", "²"] { s.search(odd, None, 10).unwrap_or_else(|e| panic!("{odd:?}: {e}")); }
    assert_eq!(find("(yet)", None), [(b, 1)]);
    // Not found by the id of its chat.
    assert_eq!(find(&a.0.simple().to_string(), None), []);
    assert_eq!(s.search("twice", None, 10).unwrap()[0].text, "Fixed: the position was read twice.");
    assert_eq!(s.search("fix", None, 1).unwrap().len(), 1);
    // A single letter means only itself, also with a sign behind it.
    s.write(|w| w.add_events(a, 3, vec![text("written in C# then"), text("a change of colour")])).unwrap();
    for one in ["C#", "c"] { assert_eq!(s.search(one, None, 10).unwrap().iter().map(|h| (h.chat, h.seq)).collect::<Vec<_>>(), [(a, 4)], "{one}"); }
}

#[test]
fn settings() {
    let (dir, mut s) = store();
    assert_eq!(s.setting::<u32>("size").unwrap(), None);
    s.write(|w| { w.set_setting("size", &1)?; w.set_setting("size", &2) }).unwrap();
    assert_eq!(again(&dir, s).setting::<u32>("size").unwrap(), Some(2));
}

#[test]
fn a_removed_project_is_back_with_whatever_goes_on_in_it() {
    let (_dir, mut s) = store();
    let (c, run) = (chat(&mut s), RunId::new());
    let project = s.projects().unwrap()[0].id;
    let mut back = |e: Vec<EventBody>| {
        s.write(|w| w.set_removed(project, true)).unwrap();
        s.write(|w| w.add_events(c, 1, e)).unwrap();
        !s.projects().unwrap()[0].removed
    };
    assert!(back(vec![message(MessageId::new(), "hi")]) && back(vec![EventBody::RunStarted { run, resumed: true }]), "the user goes on");
    // By itself, while its project is out of the list.
    assert!(back(vec![EventBody::TurnStarted]) && back(vec![ask("a")]));
    assert!(!back(vec![EventBody::AskGone { ask: "a".into() }, EventBody::TurnEnded { end: TurnEnd::Finished, need: None }]));
    assert!(!back(vec![EventBody::RunEnded { run, end: RunEnd::Asked }, EventBody::Closed]));
    assert!(back(vec![EventBody::Reopened]));
}

#[test]
fn a_pause_knows_whether_the_turn_still_has_to_be_stopped() {
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    fn after(s: &mut Store, c: ChatId, e: Vec<EventBody>) -> (bool, bool, bool) { s.write(|w| w.add_events(c, 1, e)).unwrap(); let c = s.chat(c).unwrap().unwrap(); (c.line.paused, c.cut, c.to_stop) }
    after(&mut s, c, vec![EventBody::TurnStarted]);
    s.write(|w| w.pause(c, true)).unwrap();
    assert_eq!(after(&mut s, c, vec![text("still going")]), (true, true, true));
    assert_eq!(after(&mut s, c, vec![EventBody::TurnEnded { end: TurnEnd::Stopped, need: None }]), (true, true, false));
    assert_eq!(after(&mut s, c, vec![EventBody::TurnStarted]), (true, true, false), "one it begins by itself is left alone");
    s.write(|w| { w.pause(c, true)?; w.keep_turn(c, w.chat(c)?.unwrap().stop.unwrap()) }).unwrap();
    assert_eq!(after(&mut s, c, vec![text("on")]), (true, true, false), "an earlier turn was stopped for it");
    s.write(|w| { w.unpause(c)?; w.pause(c, true)?; w.keep_turn(c, w.chat(c)?.unwrap().stop.unwrap()) }).unwrap();
    assert_eq!(after(&mut s, c, vec![text("on")]), (true, false, false));
    // Taken up, and its turn is about to begin.
    let m = MessageId::new();
    after(&mut s, c, vec![EventBody::TurnEnded { end: TurnEnd::Finished, need: None }, message(m, "hi"), EventBody::MessageMoved { message: m, state: MessageState::Sent }]);
    s.write(|w| w.pause(c, true)).unwrap();
    assert_eq!(after(&mut s, c, vec![EventBody::MessageMoved { message: m, state: MessageState::TakenUp }]), (true, true, true));
    assert_eq!(after(&mut s, c, vec![message(MessageId::new(), "hi")]), (false, false, false));
}

/// Whose stop it is, and until when.
#[test]
fn a_stop_is_kept_until_the_turn_it_was_meant_for_is_over() {
    let ended = |need: Option<&str>| EventBody::TurnEnded { end: TurnEnd::Stopped, need: need.map(|n| Need::Waiting(n.into())) };
    let moved = |message, state| EventBody::MessageMoved { message, state };
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    let (user, m, other) = (CommandId::new(), MessageId::new(), MessageId::new());
    fn how(s: &Store, c: ChatId) -> (Option<CommandId>, bool, bool) { let c = s.chat(c).unwrap().unwrap(); (c.stop, c.line.paused, c.to_stop) }
    let mut after = |e: Vec<EventBody>, f: &dyn Fn(&loaf_store::Writer) -> loaf_store::Result<()>| { s.write(|w| { w.add_events(c, 1, e)?; f(w) }).unwrap(); how(&s, c) };
    let nothing = |_: &loaf_store::Writer| Ok(());
    // A message on its way, while the last end is told again and another one is dropped.
    assert_eq!(after(vec![EventBody::TurnStarted, ended(Some("a build")), message(m, "hi"), message(other, "ho"), moved(m, MessageState::Sent), moved(other, MessageState::Sent)], &|w| w.stop(c, user)), (Some(user), false, false));
    assert_eq!(after(vec![ended(None)], &nothing).0, Some(user));
    assert_eq!(after(vec![moved(m, MessageState::TakenUp), EventBody::TurnStarted, moved(other, MessageState::Unclear)], &nothing).0, Some(user), "its turn still goes on");
    // A pause holds messages, and the stop stays the user's. Also when that pause is over.
    assert_eq!(after(vec![], &|w| w.pause(c, false)), (Some(user), true, false));
    assert_eq!(after(vec![], &|w| w.unpause(c)), (Some(user), false, false));
    // The next turn begins in the same step.
    assert_eq!(after(vec![ended(None), EventBody::TurnStarted], &nothing).0, None);
    // That of a pause. It isn't given twice, and goes with the pause.
    let first = after(vec![], &|w| w.pause(c, true));
    assert!(first.0.is_some() && first.1 && first.2);
    assert_eq!(after(vec![], &|w| w.pause(c, true)), first);
    assert_eq!(after(vec![], &|w| w.unpause(c)), (None, false, false));
    let next = after(vec![], &|w| w.pause(c, true));
    assert!(next.0.is_some() && next.0 != first.0);
    assert_eq!(after(vec![], &|w| w.keep_turn(c, first.0.unwrap())), next, "another stop is meant for it");
    assert_eq!(after(vec![ended(None), EventBody::TurnStarted], &nothing), (None, true, false), "the turn it begins by itself isn't to be stopped");
    after(vec![], &|w| w.pause(c, true));
    assert_eq!(after(vec![message(MessageId::new(), "go on")], &nothing), (None, false, false));
    // The user stops a turn that is being stopped for a pause.
    after(vec![], &|w| w.pause(c, true));
    assert_eq!(after(vec![], &|w| w.stop(c, user)), (Some(user), true, false));
    assert_eq!(after(vec![EventBody::RunEnded { run: RunId::new(), end: RunEnd::Lost }], &nothing).0, None);
}

/// One turn was stopped for the pause, the agent began the next one by itself, and the user stops that.
#[test]
fn the_users_stop_is_the_last_word_in_a_paused_chat() {
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    s.write(|w| { w.add_events(c, 1, vec![EventBody::TurnStarted])?; w.pause(c, true)?; w.add_events(c, 1, vec![EventBody::TurnEnded { end: TurnEnd::Stopped, need: None }, EventBody::TurnStarted])?; w.stop(c, CommandId::new()) }).unwrap();
    let now = s.chat(c).unwrap().unwrap();
    assert_eq!((now.line.paused, now.cut, now.to_stop), (true, false, false));
}

#[test]
fn the_end_of_an_agent_is_new_only_when_something_ended_with_it() {
    let (died, asked) = (|| EventBody::RunEnded { run: RunId::new(), end: RunEnd::Died { code: None } }, || EventBody::RunEnded { run: RunId::new(), end: RunEnd::Asked });
    let stopped = || EventBody::TurnEnded { end: TurnEnd::Stopped, need: None };
    let no_start = EventBody::RunEnded { run: RunId::new(), end: RunEnd::CouldNotStart { reason: "gone".into() } };
    for (new, end) in [(false, vec![died()]), (false, vec![asked()]), (false, vec![EventBody::TurnStarted, stopped(), died()]), (true, vec![message(MessageId::new(), "hi"), died()]), (true, vec![no_start]), (false, vec![EventBody::TurnStarted, EventBody::TurnEnded { end: TurnEnd::CutOff, need: None }, asked(), EventBody::Closed])] {
        let (_dir, mut s) = store();
        let c = chat(&mut s);
        s.write(|w| w.add_events(c, 1, vec![EventBody::TurnStarted, stopped()])).unwrap();
        s.write(|w| w.add_events(c, 1, end.clone())).unwrap();
        assert_eq!(s.chat(c).unwrap().unwrap().line.unseen, new, "{end:?}");
    }
    // A question from the background is lost with it, unseen.
    let (_dir, mut s) = store();
    let c = chat(&mut s);
    s.write(|w| w.add_events(c, 1, vec![ask("a")])).unwrap();
    s.write(|w| w.add_events(c, 1, vec![EventBody::AskGone { ask: "a".into() }, EventBody::ToolEnded { tool: "t".into(), ok: false, output: String::new(), files: vec![] }, died()])).unwrap();
    assert!(s.chat(c).unwrap().unwrap().line.unseen);
}
