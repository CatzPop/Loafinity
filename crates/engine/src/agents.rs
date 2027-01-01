//! Which agents there are. A new one is started once and asked what it can do: without a message, so it costs no tokens.
//!
//! It is held by a keeper like any other, so nothing it starts is left behind. It works in an empty folder of ours: it is no project of the
//! user, and nothing in it can set anything up. The log of that keeper is all there is of it, so an engine that finds one at its start ends it.

use crate::{commands::{STOPPING, failed, name}, heart::{Heart, Msg, mark_chats, now}, link::{self, Says, Start}, public, runs::plugin_for};
use loaf_core::{command::*, event::*, ids::*, keeper::*, plugin::*};
use loaf_keeper::Program;
use std::{collections::{BTreeMap, HashSet}, io, path::{Path, PathBuf}, time::{Duration, Instant}};
use tokio::{sync::{mpsc::{Receiver, Sender, channel}, watch}, task::JoinHandle, time::{sleep, timeout}};

const END_WITHIN_MS: u64 = 2000;
/// The known agents that were put in the list once. One the user has removed doesn't come back.
const GIVEN: &str = "given_agents";
/// How those that were removed talked. Their chats stay, and can go on only like that.
const REMOVED: &str = "removed_agents";
/// Those we know that were removed, as they were. Without the values of their variables, which may be keys.
const GONE: &str = "gone_agents";
/// So long after it read its `spec` a keeper may take until it listens.
const LATE: Duration = Duration::from_secs(5);
/// So long it is tried to end an agent that was asked. Shorter than all chats get to stop.
const END_TRIES: Duration = Duration::from_secs(20);

/// So long its program gets to say whether the user is signed in. A screen waits a little longer for the answer.
const SIGN_IN_WITHIN: Duration = Duration::from_secs(45);

/// What a new agent said. `note`: what the user still has to do.
pub(crate) struct Told { abilities: Abilities, note: Option<String> }

/// What an agent is asked for.
pub(crate) enum For { /** To be saved. `change`: one of this name may be there; `was`: one was, when it began, and of that one are the values of these variables. */ Add { change: bool, was: Option<Vec<String>> }, /** It is there, and maybe can do something else by now. */ News }

/// An agent that is asked. `left`: it couldn't be ended, and nobody tries any more.
pub(crate) struct Asked { pub name: String, left: bool }

/// How to start those we know, once they are installed. Everybody signs in to them in their own program.
fn known() -> [AgentSetup; 2] {
    let agent = |id: &str, name: &str, talk, args: &[&str]| AgentSetup { id: id.into(), name: name.into(), talk, program: id.into(), args: args.iter().map(|a| a.to_string()).collect(), env: Env::default() };
    [agent("claude", "Claude Code", Talk::Claude, &[]), agent("grok", "Grok Build", Talk::Acp, &["--no-auto-update", "agent", "--no-leader", "stdio"])]
}

impl Heart {
    /// Where new agents are asked.
    pub(crate) fn asked_in(&self) -> PathBuf { self.folder.with_file_name("ask") }

    /// They are not started for it: what they can do is known from their first chat on.
    pub(crate) fn give_known_agents(&mut self) -> loaf_store::Result<()> {
        let mut given: Vec<AgentId> = self.store.setting(GIVEN)?.unwrap_or_default();
        let new: Vec<_> = known().into_iter().filter(|a| !given.contains(&a.id)).collect();
        if new.is_empty() { return Ok(()); }
        given.extend(new.iter().map(|a| a.id.clone()));
        self.store.write(|w| {
            // One that is there stays as it is, also when it can't be read.
            for a in &new { if matches!(w.agent(&a.id), Ok(None)) { w.save_agent(a)?; } }
            w.set_setting(GIVEN, &given)
        })
    }

    fn runs_a_chat(&self, agent: &AgentId) -> Result<bool, Problem> { Ok(self.store.chats()?.iter().any(|c| c.running && c.agent == *agent)) }

    /// An agent that is there is changed only when that is wanted, and one that can't be read isn't written over. Its chats keep its way of talking: the
    /// log of a running one is read with that after a restart, and another one can't open a chat again. `true`: there is one.
    fn may_save(&self, setup: &AgentSetup, change: bool) -> Result<bool, Problem> {
        let old = self.store.agent(&setup.id)?.map(|a| a.setup.talk);
        if old.is_some() && !change { return Err(failed(&format!("there is an agent {} already", setup.id))); }
        let talked = match old { Some(t) => Some(t), None => self.removed()?.remove(&setup.id) };
        if talked.is_some_and(|t| t != setup.talk) {
            if self.runs_a_chat(&setup.id)? { return Err(failed("a chat with this agent is running, so the way of talking with it can't change; close the chat first")); }
            for c in self.store.chats()?.iter().filter(|c| c.agent == setup.id) {
                if self.store.chat(c.id)?.is_some_and(|c| c.session.is_some()) { return Err(failed("this agent has chats that can go on only in its old way of talking; add it under another name")); }
            }
        }
        Ok(old.is_some())
    }
    /// See [`Picture::removed`]. One that is there and can't be read wasn't removed, and isn't in it.
    pub(crate) fn gone(&self) -> Vec<AgentLine> {
        let (mut saved, talks) = match (self.store.setting::<BTreeMap<AgentId, serde_json::Value>>(GONE), self.removed()) {
            (Ok(saved), Ok(talks)) => (saved.unwrap_or_default(), talks),
            (Err(e), _) | (_, Err(e)) => { tracing::error!("the agents that were removed can't be read: {e}"); return vec![]; }
        };
        known().into_iter().filter(|k| matches!(self.store.agent(&k.id), Ok(None))).filter_map(|k| match saved.remove(&k.id).and_then(|v| serde_json::from_value::<AgentLine>(v).inspect_err(|e| tracing::error!("how {} was set up can't be read: {e}", k.id)).ok()) {
            Some(was) => Some(was),
            // Removed by an engine that didn't keep more, and with a way of talking it can't come back with.
            None if talks.get(&k.id).is_some_and(|t| *t != k.talk) => None,
            None => Some(AgentLine { id: k.id, name: k.name, talk: k.talk, program: k.program, args: k.args, env_names: vec![], found: None, signed_in: None, tested: false, abilities: Abilities::default(), limits: vec![] }),
        }).collect()
    }
    fn removed(&self) -> loaf_store::Result<BTreeMap<AgentId, Talk>> { Ok(self.store.setting(REMOVED)?.unwrap_or_default()) }

    /// The answer comes when the agent has told what it can do.
    pub(crate) fn add_agent(&mut self, id: CommandId, mut setup: AgentSetup, change: bool, mut keep: Vec<String>) -> Result<(), Problem> {
        setup.name = name(&setup.name)?;
        let short = &setup.id.0;
        if short.is_empty() || short.chars().count() > 64 || !short.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) { return Err(failed("the short name of an agent can have letters, numbers, \"-\", \"_\" and \".\"")); }
        let there = self.may_save(&setup, change)?;
        keep.sort();
        keep.dedup();
        if !keep.is_empty() {
            let mut old = self.store.agent(&setup.id)?.map(|a| a.setup.env).unwrap_or_default();
            // Not told back: what is behind the `=` may be a key.
            if keep.iter().any(|n| n.contains('=')) { return Err(failed("a variable that keeps its value is named without a \"=\" and a value")); }
            let given: Vec<String> = setup.env.0.keys().cloned().collect();
            for n in &keep {
                if given.iter().any(|g| same_variable(g, n)) { return Err(failed(&format!("{n} can't both keep its value and get another one"))); }
                let (n, value) = old.0.remove_entry(n).ok_or_else(|| failed(&format!("the agent has no variable {n} whose value it could keep")))?;
                setup.env.0.insert(n, value);
            }
        }
        let was = there.then_some(keep);
        self.ask(id, setup, For::Add { change, was });
        Ok(())
    }

    /// The same for one that is there, for example to know its models before its first chat.
    pub(crate) fn ask_agent(&mut self, id: CommandId, agent: &AgentId) -> Result<(), Problem> {
        let setup = self.store.agent(agent)?.ok_or_else(|| Problem::NotThere { what: "agent".into() })?.setup;
        self.ask(id, setup, For::News);
        Ok(())
    }

    fn ask(&mut self, id: CommandId, setup: AgentSetup, what: For) {
        let (folder, keeper, tx, run, stop) = (self.asked_in(), self.keeper.clone(), self.tx.clone(), RunId::new(), self.stop_asking.subscribe());
        self.asked.insert(run, Asked { name: setup.name.clone(), left: false });
        tokio::spawn(async move {
            let mut line = None;
            let told = match timeout(setup.tells_within(), ask(&folder, run, keeper, &setup, stop, &mut line)).await {
                Ok(told) => told,
                Err(_) => Err(too_late(&setup)),
            };
            tx.send(Msg::Asked { id, setup: Box::new(setup), told, what }).await.ok();
            clean_up(&folder, run, line, &tx).await;
        });
    }

    /// Whether the user is signed in, as the agent's own program says: the one a chat would start, with its environment. Without the arguments of its chats.
    pub(crate) fn ask_sign_in(&mut self, id: CommandId, agent: &AgentId) -> Result<(), Problem> {
        let setup = self.store.agent(agent)?.ok_or_else(|| Problem::NotThere { what: "agent".into() })?.setup;
        if !setup.tells_sign_in() { return Err(Problem::CannotDo); }
        // Until it has answered once its help is read first: an old one that doesn't know the words could take them for a message, and that costs tokens.
        let words: &[&[&str]] = if self.signed.contains_key(agent) { &[&["auth", "status"]] } else { &[&["--help"], &["auth", "status"]] };
        let runs: Vec<_> = words.iter().map(|w| (RunId::new(), *w)).collect();
        for (run, _) in &runs { self.asked.insert(*run, Asked { name: setup.name.clone(), left: false }); }
        let (folder, keeper, tx, stop) = (self.asked_in(), self.keeper.clone(), self.tx.clone(), self.stop_asking.subscribe());
        tokio::spawn(async move {
            let until = Instant::now() + SIGN_IN_WITHIN;
            let (mut says, mut goes_on) = (None, true);
            for (run, words) in runs {
                if !goes_on { tx.send(Msg::AskOver(run, true)).await.ok(); continue; }
                let mut line = None;
                let left = until.saturating_duration_since(Instant::now());
                let said = timeout(left, all_it_says(&folder, run, keeper.clone(), &setup, words, left, stop.clone(), &mut line)).await.unwrap_or_else(|_| Err("it takes too long".into()));
                let (folder, tx) = (folder.clone(), tx.clone());
                tokio::spawn(async move { clean_up(&folder, run, line, &tx).await; });
                match said {
                    Ok(help) if words == ["--help"] => goes_on = help.lines().any(|l| l.split_whitespace().next() == Some("auth")),
                    Ok(said) => says = says_signed_in(&said),
                    Err(why) => { tracing::warn!("{} doesn't say whether the user is signed in: {why}", setup.name); goes_on = false; }
                }
            }
            tx.send(Msg::SignIn { id, setup: Box::new(setup), says }).await.ok();
        });
        Ok(())
    }

    /// Only kept as long as the engine runs, so not saved with the command either: a screen may ask every few seconds.
    pub(crate) fn sign_in_asked(&mut self, id: CommandId, setup: &AgentSetup, says: Option<bool>) {
        match self.store.agent(&setup.id) {
            Ok(Some(a)) if same_account(&a.setup, setup) => {}
            Ok(_) => return self.answer(id, Err(failed("the agent was changed or removed meanwhile"))),
            Err(e) => return self.answer(id, Err(e.into())),
        }
        let was = match says { Some(s) => self.signed.insert(setup.id.clone(), s), None => self.signed.remove(&setup.id) };
        if was != says { self.agent_changed(&setup.id); }
        self.answer(id, Ok(Reply::Ok));
    }

    fn end_asked(&mut self, run: RunId, name: String) {
        let (folder, tx) = (self.asked_in(), self.tx.clone());
        self.asked.insert(run, Asked { name, left: false });
        tokio::spawn(async move { let over = end(&folder, run).await; tx.send(Msg::AskOver(run, over)).await.ok(); });
    }

    pub(crate) fn ask_over(&mut self, run: RunId, over: bool) { if over { self.asked.remove(&run); } else if let Some(a) = self.asked.get_mut(&run) { a.left = true; } }

    /// The engine before this one died while it asked these.
    pub(crate) fn end_left_over(&mut self) {
        // By their names: nothing else in the folder is ours.
        let runs: HashSet<RunId> = std::fs::read_dir(self.asked_in()).into_iter().flatten().flatten().filter_map(|f| f.path().file_stem()?.to_str()?.parse().ok()).collect();
        for run in runs { self.end_asked(run, "an agent that was asked what it can do".into()); }
    }

    /// Whether one is still being asked or ended.
    pub(crate) fn any_asked(&self) -> bool { self.asked.values().any(|a| !a.left) }

    /// All of them, because the engine is to end with everything it runs. `ask_over` tells of each.
    pub(crate) fn stop_asked(&mut self) {
        self.stop_asking.send_replace(true);
        for (run, name) in self.asked.iter().filter(|(_, a)| a.left).map(|(run, a)| (*run, a.name.clone())).collect::<Vec<_>>() { self.end_asked(run, name); }
    }

    pub(crate) fn agent_asked(&mut self, id: CommandId, setup: AgentSetup, (change, was): (bool, Option<Vec<String>>), told: Result<Told, String>) {
        // One that is put back as it was comes back also when it doesn't answer: it may have been in the list without its program, too.
        let back = if change { None } else { self.gone().into_iter().find(|g| is_as_it_was(g, &setup)) };
        let runs = told.is_ok();
        let told = match told { Err(why) if back.is_some() && why != STOPPING => Ok(Told { abilities: Abilities::default(), note: Some(why) }), t => t };
        // Things may have changed meanwhile.
        let told = told.map_err(|why| Problem::Failed { text: format!("the agent wasn't saved: {why}") }).and_then(|t| {
            let there = self.may_save(&setup, change)?;
            let Some(keep) = was else { return Ok(t) };
            if !there { return Err(failed("the agent was removed meanwhile")); }
            // Else an old key would be written over a new one, unseen.
            let now = if keep.is_empty() { None } else { self.store.agent(&setup.id)?.map(|a| a.setup.env) };
            if let Some(n) = keep.iter().find(|n| now.as_ref().and_then(|e| e.0.get(*n)) != setup.env.0.get(*n)) { return Err(failed(&format!("the value of {n} was changed meanwhile; try again"))); }
            Ok(t)
        });
        let Told { abilities, note } = match told { Ok(t) => t, Err(e) => return self.finish(id, Err(e)) };
        let old = self.store.agent(&setup.id);
        let same = matches!(&old, Ok(Some(a)) if same_account(&a.setup, &setup));
        let abilities = match old {
            Ok(Some(a)) if note.is_some() && same_program(&a.setup, &setup) => without_sign_in(abilities, a.abilities),
            Ok(Some(a)) if a.setup == setup => abilities.after(&a.abilities),
            _ => match &back { Some(b) if note.is_some() => without_sign_in(abilities, b.abilities.clone()), Some(b) => abilities.after(&b.abilities), None => abilities },
        };
        let reply = Reply::AgentAdded { agent: setup.id.clone(), note };
        let saved = self.store.write(|w| { w.save_agent(&setup)?; w.set_abilities(&setup.id, &abilities)?; if back.is_some_and(|b| b.tested) { w.set_tested(&setup.id, true)?; } w.command_done(id, now(), &Ok(reply.clone()))?; mark_chats(w, &setup.id) });
        match saved { Ok(marked) => for c in marked { self.line_changed(c); }, Err(e) => return self.finish(id, Err(e.into())) }
        if !same { self.signed.remove(&setup.id); }
        if runs { self.is_found(&setup.id); } else { self.look_for_agents(); }
        self.agent_changed(&setup.id);
        self.answer(id, Ok(reply));
    }

    /// Only what it can do is saved, and only when it told: one that wants a sign-in first keeps what is known of it.
    pub(crate) fn agent_asked_again(&mut self, id: CommandId, setup: &AgentSetup, told: Result<Told, String>) {
        let abilities = match told { Ok(Told { note: None, abilities }) => abilities, Ok(Told { note: Some(why), .. }) | Err(why) => return self.finish(id, Err(Problem::Failed { text: why })) };
        let abilities = match self.store.agent(&setup.id) {
            Ok(Some(a)) if a.setup == *setup => abilities.after(&a.abilities),
            Ok(_) => return self.finish(id, Err(failed("the agent was changed or removed meanwhile"))),
            Err(e) => return self.finish(id, Err(e.into())),
        };
        match self.done(id, |w| { w.set_abilities(&setup.id, &abilities)?; mark_chats(w, &setup.id) }) { Ok(marked) => for c in marked { self.line_changed(c); }, Err(e) => return self.finish(id, Err(e)) }
        self.is_found(&setup.id);
        self.agent_changed(&setup.id);
        self.answer(id, Ok(Reply::Ok));
    }

    /// Beside the heart: the internet can be slow.
    pub(crate) fn public_agents(&self, screen: u64, id: CommandId) {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let list = tokio::task::spawn_blocking(public::fetch).await.unwrap_or_else(|e| Err(e.to_string()));
            tx.send(Msg::Public { screen, id, list }).await.ok();
        });
    }

    pub(crate) fn set_tested(&mut self, id: CommandId, agent: &AgentId, tested: bool) -> Result<Reply, Problem> {
        self.done(id, |w| w.set_tested(agent, tested))?;
        self.agent_changed(agent);
        Ok(Reply::Ok)
    }

    /// Also one that can't be read. Without it, nobody would know how to read the log of a running chat after a restart.
    pub(crate) fn remove_agent(&mut self, id: CommandId, agent: &AgentId) -> Result<Reply, Problem> {
        if self.runs_a_chat(agent)? { return Err(failed("a chat with this agent is running; close the chat first")); }
        let mut removed = self.removed()?;
        if let Ok(Some(a)) = self.store.agent(agent) { removed.insert(agent.clone(), a.setup.talk); }
        let was = self.agents()?.into_iter().find(|a| a.id == *agent).map(|a| AgentLine { found: None, signed_in: None, limits: vec![], ..a });
        let gone = match &was {
            // What can't be read isn't written over. The others stay as they are, also when only another engine understands them.
            Some(a) if known().iter().any(|k| k.id == *agent) => match (self.store.setting::<BTreeMap<AgentId, serde_json::Value>>(GONE), serde_json::to_value(a)) {
                (Ok(gone), Ok(a)) => { let mut gone = gone.unwrap_or_default(); gone.insert(agent.clone(), a); Some(gone) }
                (gone, _) => { tracing::error!("how {agent} was set up isn't kept: {:?}", gone.err()); None }
            },
            _ => None,
        };
        self.done(id, |w| { w.remove_agent(agent)?; if let Some(g) = &gone { w.set_setting(GONE, g)?; } w.set_setting(REMOVED, &removed) })?;
        self.found.remove(agent);
        self.signed.remove(agent);
        self.news.insert(agent.clone());
        let was = was.or_else(|| self.gone().into_iter().find(|g| g.id == *agent)).map(Box::new);
        self.tell_all(&FromEngine::AgentRemoved { agent: agent.clone(), was });
        Ok(Reply::Ok)
    }
}

/// Windows takes `Path` and `PATH` for the same.
fn same_variable(a: &str, b: &str) -> bool { if cfg!(windows) { a.eq_ignore_ascii_case(b) } else { a == b } }

/// With its arguments: of `npx` or `node` those say which agent it is.
fn same_program(a: &AgentSetup, b: &AgentSetup) -> bool { a.talk == b.talk && a.program == b.program && a.args == b.args }

/// Whether what its program said of the sign-in holds for both.
fn same_account(a: &AgentSetup, b: &AgentSetup) -> bool { a.talk == b.talk && a.program == b.program && a.env == b.env }

/// Maybe under another name, and with other values.
fn is_as_it_was(was: &AgentLine, a: &AgentSetup) -> bool { was.id == a.id && was.talk == a.talk && was.program == a.program && was.args == a.args && was.env_names.iter().eq(a.env.0.keys()) }

/// What an agent tells before the user has signed in, with what only an open chat shows as it was known before.
fn without_sign_in(new: Abilities, old: Abilities) -> Abilities {
    if new == Abilities::default() { return old; }
    if old == Abilities::default() { return new; }
    // Grok tells of one way of working by itself, so its list isn't empty and still isn't all.
    Abilities { models: old.models, permissions: old.permissions, in_plan: if new.in_plan.is_empty() { old.in_plan } else { new.in_plan }, by_key: new.by_key.or(old.by_key), version: new.version.or(old.version), ..new }
}

fn too_late(setup: &AgentSetup) -> String {
    let (within, program) = (setup.tells_within().as_secs(), setup.program.display());
    if setup.may_download() { format!("it didn't say what it can do within {} minutes; maybe {program} was still downloading it. Run its start command once in a terminal, end it when it is there, and try again", within / 60) }
    else { format!("it didn't say what it can do within {within} seconds; is this the command that starts it for other programs?") }
}

fn log_of(folder: &Path, run: RunId) -> PathBuf { folder.join(format!("{run}.log")) }
fn pipe_of(run: RunId) -> String { format!("loaf-keeper-{run}") }

/// Where they work.
fn empty(folder: &Path) -> Result<PathBuf, String> {
    let cwd = folder.join("empty");
    loaf_keeper::make_folder(&cwd).map_err(|e| format!("{} can't be made: {e}", cwd.display()))?;
    Ok(cwd)
}
/// Starts a keeper with this, and gives what it says.
fn hold(folder: &Path, run: RunId, program: Result<Program, String>, launch: Launch, line: &mut Option<JoinHandle<()>>) -> Receiver<Msg> {
    let log = log_of(folder, run);
    let start = Start { program, file: log.with_extension("spec"), spec: KeeperSpec { run, chat: ChatId::new(), launch, log, pipe: pipe_of(run) }, fresh: true };
    let (tx, rx) = channel(256);
    *line = Some(tokio::spawn(link::follow(start, 1, 0, Duration::ZERO, tx)));
    rx
}
async fn clean_up(folder: &Path, run: RunId, line: Option<JoinHandle<()>>, tx: &Sender<Msg>) {
    // Until its keeper was reached, or can't come any more: one that is just being started would be missed by `end`, and run on.
    if let Some(l) = line { l.await.ok(); }
    let over = end(folder, run).await;
    tx.send(Msg::AskOver(run, over)).await.ok();
}

/// Starts the agent's program with these words instead of its own, and gives all it prints until it ends. What else that says, such as the user's address,
/// stands nowhere but in the log of this run, and goes with it. How it ends says nothing: Claude ends with an error for somebody who isn't signed in.
#[expect(clippy::too_many_arguments, reason = "each is another thing")]
async fn all_it_says(folder: &Path, run: RunId, program: Result<Program, String>, setup: &AgentSetup, words: &[&str], within: Duration, mut stop: watch::Receiver<bool>, line: &mut Option<JoinHandle<()>>) -> Result<String, String> {
    if *stop.borrow() { return Err(STOPPING.into()); }
    let launch = Launch { args: words.iter().map(|w| w.to_string()).collect(), ..setup.launch(empty(folder)?) };
    let mut rx = hold(folder, run, program, launch, line);
    let (mut to, mut all) = (None, String::new());
    loop {
        let m = tokio::select! { m = rx.recv() => m, _ = stop.wait_for(|s| *s), if to.is_some() => return Err(STOPPING.into()) };
        match m {
            Some(Msg::Keeper { says: Says::Up(t), .. }) => {
                // Nothing is written to it. And it is over at some time, also when this engine is gone.
                t.send(ToKeeper::End { wait_ms: within.as_millis() as u64 }).ok();
                to = Some(t);
            }
            Some(Msg::Keeper { says: Says::Said(FromKeeper::Record { record }), .. }) => match record.what {
                Said::In { line, .. } => { all.push_str(&line); all.push('\n'); }
                Said::CouldNotStart { reason } => return Err(reason),
                Said::Ended { .. } => return Ok(all),
                _ => {}
            },
            Some(Msg::Keeper { says: Says::Gone(Some(why)), .. }) => return Err(why),
            None | Some(Msg::Keeper { says: Says::Down | Says::Gone(None), .. }) => return Err("the program that holds it is gone".into()),
            Some(_) => {}
        }
    }
}
/// Something else may stand before it.
fn says_signed_in(said: &str) -> Option<bool> { serde_json::Deserializer::from_str(&said[said.find('{')?..]).into_iter::<serde_json::Value>().next()?.ok()?.get("loggedIn")?.as_bool() }

/// Starts it and goes on until it is ready for a message, or `stop` says true. `line`: gets the one to its keeper.
async fn ask(folder: &Path, run: RunId, program: Result<Program, String>, setup: &AgentSetup, mut stop: watch::Receiver<bool>, line: &mut Option<JoinHandle<()>>) -> Result<Told, String> {
    let cwd = empty(folder)?;
    let spec = RunSpec {
        run, agent: setup.launch(cwd), resume: None, new_session: SessionId(uuid::Uuid::new_v4().to_string()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None,
        home: dirs::home_dir().ok_or("the system names no folder of the user")?,
    };
    let mut plugin = plugin_for(setup.talk, spec);
    let mut rx = hold(folder, run, program, plugin.launch(), line);
    let (mut to, mut abilities, mut ready, mut last_error, mut warned) = (None, None, false, None, None);
    loop {
        // Not before its keeper is reached: then it can be ended at once.
        let m = tokio::select! { m = rx.recv() => m, _ = stop.wait_for(|s| *s), if to.is_some() => return Err(STOPPING.into()) };
        let Some(m) = m else { break };
        let Msg::Keeper { says, .. } = m else { continue };
        let record = match says {
            Says::Up(t) => { to = Some(t); continue }
            Says::Said(FromKeeper::Record { record }) => record,
            Says::Said(_) => continue,
            Says::Gone(Some(why)) => return Err(why),
            Says::Down | Says::Gone(None) => return Err("the program that holds it is gone".into()),
        };
        let lines = if matches!(record.what, Said::Started { .. }) { plugin.opening() } else { vec![] };
        let mut out: Vec<Out> = lines.into_iter().map(Out::Send).collect();
        out.extend(plugin.on_record(record.at, &record.what));
        for o in out {
            match o {
                Out::Send(l) => if let Some(to) = &to { to.send(ToKeeper::Deliver { id: l.id, line: l.line }).ok(); },
                Out::Abilities(a) => abilities = Some(*a),
                Out::Ready(r) => ready = r != Readiness::No,
                Out::Event(EventBody::TurnEnded { end: TurnEnd::Failed { reason, why: FailWhy::SignIn }, .. }) => return Ok(Told { abilities: abilities.unwrap_or_default(), note: Some(reason) }),
                Out::Event(EventBody::TurnEnded { end: TurnEnd::Failed { reason, .. }, .. }) => return Err(reason),
                Out::Event(EventBody::Notice { level: NoticeLevel::Warning | NoticeLevel::Error, text }) => warned = Some(text),
                _ => {}
            }
        }
        match record.what {
            Said::Err { line } if !line.trim().is_empty() => last_error = Some(line),
            Said::CouldNotStart { reason } => return Err(reason),
            Said::Ended { code, .. } => return Err(format!("it ended at once{}{}", code.map_or(String::new(), |c| format!(" (code {c})")), last_error.map_or(String::new(), |l| format!(": {l}")))),
            _ => {}
        }
        if ready {
            return match abilities {
                Some(abilities) => Ok(Told { abilities, note: None }),
                // In ACP it need not tell anything: it opened a chat, so it works.
                None if setup.talk == Talk::Acp => Ok(Told { abilities: Abilities::default(), note: None }),
                None => Err(warned.unwrap_or_else(|| "it didn't say what it can do".into())),
            };
        }
    }
    Err("the program that holds it is gone".into())
}

/// Ends an agent that was asked, and leaves nothing of it. What can't be ended now (`false`) is ended at the next start of the engine.
async fn end(folder: &Path, run: RunId) -> bool {
    let log = log_of(folder, run);
    // Without it a late keeper can't start any more.
    std::fs::remove_file(log.with_extension("spec")).ok();
    let (late, give_up) = (Instant::now() + LATE, Instant::now() + END_TRIES);
    let over = loop {
        // It listens before it makes its log, so one that has a log and doesn't listen is gone. In this order, as in `link`.
        let was_there = log.exists() || log.with_extension("failed").exists();
        match loaf_pipe::connect(&pipe_of(run), Duration::from_millis(200)).await {
            // Else it may have read its `spec` a moment ago.
            Err(e) if e.kind() == io::ErrorKind::NotFound => if was_there || Instant::now() >= late { break true },
            Ok((r, w)) => if timeout(give_up.saturating_duration_since(Instant::now()), tell_to_end(r, w)).await == Ok(true) { break true },
            // It is there, and on a busy PC it may need a while to let the next one in.
            Err(_) => {}
        }
        if Instant::now() >= give_up { break false }
        sleep(Duration::from_millis(50)).await;
    };
    if !over { tracing::warn!(%run, "an agent that was asked what it can do may still run"); return false; }
    for f in [log.with_extension("failed"), log] { std::fs::remove_file(f).ok(); }
    true
}

/// `false`: the keeper hung up before its agent had ended.
async fn tell_to_end(mut r: loaf_pipe::Reader, mut w: loaf_pipe::Writer) -> bool {
    for m in [ToKeeper::Hello { protocol: loaf_core::keeper::PROTOCOL }, ToKeeper::End { wait_ms: END_WITHIN_MS }, ToKeeper::ReadFrom { pos: 1 }] { w.send(&m).await.ok(); }
    loop {
        match r.next::<FromKeeper>().await {
            Ok(Some(FromKeeper::Record { record: Record { what: Said::Ended { .. } | Said::CouldNotStart { .. }, .. } })) => return true,
            Ok(Some(_)) | Err(loaf_pipe::ReadError::NotUnderstood { .. }) => {}
            Ok(None) | Err(_) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Options;
    use loaf_store::Store;

    fn setup(program: &str) -> AgentSetup { AgentSetup { id: "x".into(), name: "X".into(), talk: Talk::Acp, program: program.into(), args: vec![], env: Env::default() } }

    /// It has read its `spec` and is about to listen.
    #[tokio::test]
    async fn an_agent_whose_keeper_comes_late_is_ended_too() {
        let (dir, run) = (tempfile::tempdir().unwrap(), RunId::new());
        let log = log_of(dir.path(), run);
        let keeper = tokio::spawn(async move {
            sleep(Duration::from_millis(500)).await;
            let mut l = loaf_pipe::Listener::bind(&pipe_of(run)).unwrap();
            std::fs::write(log, "").unwrap();
            let (mut r, mut w) = timeout(Duration::from_secs(20), l.accept()).await.expect("nobody came").unwrap();
            while !matches!(r.next::<ToKeeper>().await.unwrap().unwrap(), ToKeeper::End { .. }) {}
            w.send(&FromKeeper::Record { record: Record { pos: 1, at: 1, what: Said::Ended { code: Some(0), asked: true } } }).await.unwrap();
            // Until it was read.
            while let Ok(Some(_)) = r.next::<ToKeeper>().await {}
        });
        assert!(end(dir.path(), run).await);
        keeper.await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// On a busy PC a keeper may need a while to let the next one in, or hang up on one that was slow to say hello.
    #[tokio::test]
    async fn an_agent_whose_keeper_is_slow_to_let_in_is_ended_too() {
        let (dir, run) = (tempfile::tempdir().unwrap(), RunId::new());
        let mut l = loaf_pipe::Listener::bind(&pipe_of(run)).unwrap();
        std::fs::write(log_of(dir.path(), run), "").unwrap();
        // This one has the only place, until the keeper looks.
        let _other = loaf_pipe::connect(&pipe_of(run), Duration::ZERO).await.unwrap();
        let keeper = tokio::spawn(async move {
            sleep(Duration::from_secs(1)).await;
            drop((l.accept().await.unwrap(), l.accept().await.unwrap()));
            let (mut r, mut w) = timeout(Duration::from_secs(20), l.accept()).await.expect("it was given up").unwrap();
            while !matches!(r.next::<ToKeeper>().await.unwrap().unwrap(), ToKeeper::End { .. }) {}
            w.send(&FromKeeper::Record { record: Record { pos: 1, at: 1, what: Said::Ended { code: Some(0), asked: true } } }).await.unwrap();
            while let Ok(Some(_)) = r.next::<ToKeeper>().await {}
        });
        assert!(end(dir.path(), run).await);
        keeper.await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// The line to a keeper ends when nobody listens any more, also when its agent says nothing.
    #[tokio::test]
    async fn a_line_that_nobody_hears_ends() {
        let (dir, run) = (tempfile::tempdir().unwrap(), RunId::new());
        let mut l = loaf_pipe::Listener::bind(&pipe_of(run)).unwrap();
        let spec = KeeperSpec { run, chat: ChatId::new(), launch: Launch::default(), log: log_of(dir.path(), run), pipe: pipe_of(run) };
        let (tx, mut rx) = channel(1);
        let line = tokio::spawn(link::follow(Start { program: Err("none".into()), file: dir.path().join("x.spec"), spec, fresh: true }, 1, 0, Duration::ZERO, tx));
        let _keeper = l.accept().await.unwrap();
        assert!(matches!(rx.recv().await, Some(Msg::Keeper { says: Says::Up(_), .. })));
        drop(rx);
        timeout(Duration::from_secs(20), line).await.expect("it goes on").unwrap();
    }

    #[tokio::test]
    async fn what_happened_while_an_agent_was_asked_or_looked_for_counts() {
        let dir = tempfile::tempdir().unwrap();
        let options = Options { data: dir.path().into(), pipe: String::new(), keeper: PathBuf::new(), idle: Duration::ZERO, keep_logs: Duration::ZERO, stop_within: Duration::ZERO, memory: 0, version: "1".into() };
        let mut h = Heart::new(Store::open(dir.path().join("history.db")).unwrap(), channel(1).0, &options, Err("none".into()));
        let told = || Ok(Told { abilities: Abilities::default(), note: None });
        let there = |h: &Heart| h.store.agent(&"x".into()).unwrap().is_some();
        // A look that began before it was added finds what was true then.
        h.look_for_agents();
        h.agent_asked(CommandId::new(), setup("x"), (false, None), told());
        assert!(there(&h));
        h.programs_found([("x".into(), false)].into());
        assert_eq!(h.found.get(&"x".into()), Some(&true));
        // The next one counts.
        h.look_for_agents();
        h.programs_found([("x".into(), false)].into());
        assert_eq!(h.found.get(&"x".into()), Some(&false));
        // Its key was changed on another screen while it was asked with the old one: the new one stays.
        let with = |key: &str| AgentSetup { env: Env([("KEY".to_string(), key.to_string())].into()), ..setup("x") };
        let key = |h: &Heart| h.store.agent(&"x".into()).unwrap().unwrap().setup.env.0["KEY"].clone();
        let keep = || Some(vec!["KEY".to_string()]);
        h.agent_asked(CommandId::new(), with("new"), (true, Some(vec![])), told());
        h.agent_asked(CommandId::new(), AgentSetup { name: "Y".into(), ..with("old") }, (true, keep()), told());
        assert_eq!((key(&h).as_str(), h.store.agent(&"x".into()).unwrap().unwrap().setup.name.as_str()), ("new", "X"));
        h.agent_asked(CommandId::new(), AgentSetup { name: "Y".into(), ..with("new") }, (true, keep()), told());
        assert_eq!((key(&h).as_str(), h.store.agent(&"x".into()).unwrap().unwrap().setup.name.as_str()), ("new", "Y"));
        // Removed while it was asked for a change: it doesn't come back.
        h.remove_agent(CommandId::new(), &"x".into()).unwrap();
        h.agent_asked(CommandId::new(), setup("x"), (true, Some(vec![])), told());
        assert!(!there(&h));
    }

    #[tokio::test]
    async fn one_we_know_comes_back_also_when_it_does_not_answer() {
        let dir = tempfile::tempdir().unwrap();
        let options = Options { data: dir.path().into(), pipe: String::new(), keeper: PathBuf::new(), idle: Duration::ZERO, keep_logs: Duration::ZERO, stop_within: Duration::ZERO, memory: 0, version: "1".into() };
        let mut h = Heart::new(Store::open(dir.path().join("history.db")).unwrap(), channel(1).0, &options, Err("none".into()));
        let [claude, grok] = known();
        let add = |h: &mut Heart, s: &AgentSetup, change, why: &str| { h.agent_asked(CommandId::new(), s.clone(), (change, None), Err(why.into())); h.store.agent(&s.id).unwrap().map(|a| a.setup) };
        let gone = |h: &Heart| h.gone().into_iter().map(|a| (a.id.0, a.name, a.env_names)).collect::<Vec<_>>();
        assert_eq!(add(&mut h, &claude, false, STOPPING), None);
        assert_eq!(add(&mut h, &claude, true, "no program"), None);
        assert_eq!(add(&mut h, &AgentSetup { args: vec!["more".into()], ..claude.clone() }, false, "no program"), None, "not as we know it");
        let named = AgentSetup { name: "Mine".into(), ..claude };
        for a in [named, grok] { assert_eq!(add(&mut h, &a, false, "no program").as_ref(), Some(&a)); assert_eq!(h.found.get(&a.id), None, "nobody knows yet whether it is there"); }
        assert_eq!(gone(&h), []);

        // Set up in the user's own way, and tried. All of it is known again but the key.
        let own = AgentSetup { program: "tools/claude".into(), env: Env([("KEY".to_string(), "very secret".to_string())].into()), ..known()[0].clone() };
        let abilities = Abilities { models: vec![Model { id: "m".into(), ..Model::default() }], ..Abilities::default() };
        h.agent_asked(CommandId::new(), own.clone(), (true, None), Ok(Told { abilities: abilities.clone(), note: None }));
        h.set_tested(CommandId::new(), &own.id, true).unwrap();
        h.remove_agent(CommandId::new(), &own.id).unwrap();
        assert_eq!(gone(&h), [("claude".to_string(), "Claude Code".to_string(), vec!["KEY".to_string()])]);
        assert!(!h.store.setting::<serde_json::Value>(GONE).unwrap().unwrap().to_string().contains("very secret"));
        assert_eq!(add(&mut h, &own, false, "no program").as_ref(), Some(&own));
        let a = h.store.agent(&own.id).unwrap().unwrap();
        assert_eq!((a.tested, a.abilities), (true, abilities));

        // Removed by an engine before this one, which kept only how it talked.
        h.remove_agent(CommandId::new(), &own.id).unwrap();
        for (talk, offered) in [(Talk::Claude, 1), (Talk::Acp, 0)] {
            h.store.write(|w| { w.set_setting(GONE, &BTreeMap::<AgentId, AgentLine>::new())?; w.set_setting(REMOVED, &BTreeMap::from([(own.id.clone(), talk)])) }).unwrap();
            assert_eq!(gone(&h).len(), offered, "{talk:?}");
        }
        // One that only another engine understands hides no other one, and stays as it is.
        let strange = serde_json::json!({ "talk": "new" });
        h.store.write(|w| { w.set_setting(GONE, &BTreeMap::from([("claude", &strange)]))?; w.set_setting(REMOVED, &BTreeMap::<AgentId, Talk>::new()) }).unwrap();
        h.remove_agent(CommandId::new(), &"grok".into()).unwrap();
        assert_eq!(gone(&h).into_iter().map(|g| g.0).collect::<Vec<_>>(), ["claude", "grok"]);
        assert_eq!(h.store.setting::<BTreeMap<String, serde_json::Value>>(GONE).unwrap().unwrap()["claude"], strange);
    }

    /// The look that runs began before it was there.
    #[tokio::test]
    async fn one_that_was_saved_without_an_answer_is_looked_for() {
        let dir = tempfile::tempdir().unwrap();
        let options = Options { data: dir.path().into(), pipe: String::new(), keeper: PathBuf::new(), idle: Duration::ZERO, keep_logs: Duration::ZERO, stop_within: Duration::ZERO, memory: 0, version: "1".into() };
        let mut h = Heart::new(Store::open(dir.path().join("history.db")).unwrap(), channel(1).0, &options, Err("none".into()));
        h.agent_asked(CommandId::new(), setup("x"), (false, None), Ok(Told { abilities: Abilities::default(), note: None }));
        h.look_for_agents();
        h.agent_asked(CommandId::new(), known()[1].clone(), (false, None), Err("no program".into()));
        h.programs_found([("x".into(), true)].into());
        assert!(h.looking, "nobody looks for it");
        h.programs_found([("x".into(), true), ("grok".into(), false)].into());
        assert_eq!((h.looking, h.found.get(&"grok".into())), (false, Some(&false)));
    }

    #[tokio::test]
    async fn what_was_said_of_the_sign_in_goes_with_the_account() {
        let dir = tempfile::tempdir().unwrap();
        let options = Options { data: dir.path().into(), pipe: String::new(), keeper: PathBuf::new(), idle: Duration::ZERO, keep_logs: Duration::ZERO, stop_within: Duration::ZERO, memory: 0, version: "1".into() };
        let mut h = Heart::new(Store::open(dir.path().join("history.db")).unwrap(), channel(1).0, &options, Err("none".into()));
        let claude = |key: &str| AgentSetup { talk: Talk::Claude, env: Env([("KEY".to_string(), key.to_string())].into()), ..setup("claude") };
        let add = |h: &mut Heart, s: AgentSetup| h.agent_asked(CommandId::new(), s, (true, None), Ok(Told { abilities: Abilities::default(), note: None }));
        let says = |h: &Heart| h.agents().unwrap()[0].signed_in;
        add(&mut h, claude("a"));
        assert_eq!(says(&h), None);
        h.sign_in_asked(CommandId::new(), &claude("a"), Some(false));
        assert_eq!(says(&h), Some(false));
        add(&mut h, AgentSetup { name: "Y".into(), args: vec!["more".into()], ..claude("a") });
        assert_eq!(says(&h), Some(false));
        add(&mut h, claude("b"));
        assert_eq!(says(&h), None);
        // It was asked before the change.
        h.sign_in_asked(CommandId::new(), &claude("a"), Some(true));
        assert_eq!(says(&h), None);
        h.sign_in_asked(CommandId::new(), &claude("b"), Some(true));
        h.sign_in_asked(CommandId::new(), &claude("b"), None);
        assert_eq!(says(&h), None, "it doesn't say any more");
        assert!(matches!(h.ask_sign_in(CommandId::new(), &"y".into()), Err(Problem::NotThere { .. })));
        add(&mut h, setup("claude"));
        assert_eq!(h.ask_sign_in(CommandId::new(), &"x".into()), Err(Problem::CannotDo), "another way of talking");
    }

    #[test]
    fn claude_says_whether_the_user_is_signed_in() {
        assert_eq!(["Hi\n{\"loggedIn\": true,\n\"email\": \"a@b.example\"}\n", "{\"loggedIn\":false}", "{}", "unknown command", "{ no"].map(says_signed_in), [Some(true), Some(false), None, None, None]);
    }

    #[test]
    fn what_an_agent_tells_before_a_sign_in_counts_but_not_for_what_only_an_open_chat_shows() {
        let old = Abilities { version: Some("1".into()), models: vec![Model { id: "m".into(), ..Model::default() }], permissions: vec![Permissions::AskFirst, Permissions::Auto], in_plan: vec!["m".into()], by_key: Some(true), ..Abilities::default() };
        let told = Abilities { version: Some("2".into()), permissions: vec![Permissions::Auto], resume: true, images: true, ..Abilities::default() };
        // Nothing was known, as of one that is in the list from the start.
        assert_eq!(without_sign_in(told.clone(), Abilities::default()), told);
        assert_eq!(without_sign_in(Abilities::default(), old.clone()), old);
        assert_eq!(without_sign_in(told, old.clone()), Abilities { version: Some("2".into()), resume: true, images: true, ..old });
    }

    #[test]
    fn what_is_known_of_a_program_is_not_told_of_another() {
        let more = |program: &str| AgentSetup { args: vec!["more".into()], ..setup(program) };
        let key = AgentSetup { env: Env([("KEY".to_string(), "made-up".to_string())].into()), ..more("node") };
        assert!(same_program(&more("node"), &key));
        assert!(!same_program(&setup("x"), &setup("y")) && !same_program(&setup("node"), &more("node")));
        assert!(!same_program(&setup("x"), &AgentSetup { talk: Talk::Claude, ..setup("x") }));
    }

    #[test]
    fn a_download_that_takes_too_long_is_not_blamed_on_the_command() {
        let why = |program: &str| too_late(&setup(program));
        assert!(why("npx").contains("within 5 minutes; maybe npx was still downloading"), "{}", why("npx"));
        assert!(why("claude").contains("within 45 seconds; is this the command"), "{}", why("claude"));
    }
}
