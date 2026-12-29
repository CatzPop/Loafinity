//! Which agents there are. A new one is started once and asked what it can do: without a message, so it costs no tokens.
//!
//! It is held by a keeper like any other, so nothing it starts is left behind. It works in an empty folder of ours: it is no project of the
//! user, and nothing in it can set anything up. The log of that keeper is all there is of it, so an engine that finds one at its start ends it.

use crate::{commands::{STOPPING, failed, name}, heart::{Heart, Msg, mark_chats, now}, link::{self, Says, Start}, public, runs::plugin_for};
use loaf_core::{command::*, event::*, ids::*, keeper::*, plugin::*};
use loaf_keeper::Program;
use std::{collections::HashSet, io, path::{Path, PathBuf}, time::Duration};
use tokio::{sync::{mpsc::channel, watch}, time::timeout};

const END_WITHIN_MS: u64 = 2000;
/// The known agents that were put in the list once. One the user has removed doesn't come back.
const GIVEN: &str = "given_agents";

/// What a new agent said. `note`: what the user still has to do.
pub(crate) struct Told { abilities: Abilities, note: Option<String> }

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

    /// An agent that is there may be changed, but one that can't be read isn't written over, and a running chat keeps its way of talking: after a
    /// restart its log is read with that.
    fn may_save(&self, setup: &AgentSetup) -> Result<(), Problem> {
        let old = self.store.agent(&setup.id)?;
        if old.is_some_and(|o| o.setup.talk != setup.talk) && self.runs_a_chat(&setup.id)? { return Err(failed("a chat with this agent is running, so the way of talking with it can't change; close the chat first")); }
        Ok(())
    }

    /// The answer comes when the agent has told what it can do.
    pub(crate) fn add_agent(&mut self, id: CommandId, mut setup: AgentSetup) -> Result<(), Problem> {
        setup.name = name(&setup.name)?;
        let short = &setup.id.0;
        if short.is_empty() || short.chars().count() > 64 || !short.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) { return Err(failed("the short name of an agent can have letters, numbers, \"-\", \"_\" and \".\"")); }
        self.may_save(&setup)?;
        self.ask(id, setup, true);
        Ok(())
    }

    /// The same for one that is there, for example to know its models before its first chat.
    pub(crate) fn ask_agent(&mut self, id: CommandId, agent: &AgentId) -> Result<(), Problem> {
        let setup = self.store.agent(agent)?.ok_or_else(|| Problem::NotThere { what: "agent".into() })?.setup;
        self.ask(id, setup, false);
        Ok(())
    }

    fn ask(&mut self, id: CommandId, setup: AgentSetup, new: bool) {
        let (folder, keeper, tx, run, stop) = (self.asked_in(), self.keeper.clone(), self.tx.clone(), RunId::new(), self.stop_asking.subscribe());
        self.asked.insert(run, Asked { name: setup.name.clone(), left: false });
        tokio::spawn(async move {
            let told = match timeout(setup.tells_within(), ask(&folder, run, keeper, &setup, stop)).await {
                Ok(told) => told,
                Err(_) => Err(too_late(&setup)),
            };
            tx.send(Msg::Asked { id, setup: Box::new(setup), told, new }).await.ok();
            let over = end(&folder, run).await;
            tx.send(Msg::AskOver(run, over)).await.ok();
        });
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

    /// All of them, because the engine is to end with everything it runs. `ask_over` tells of each.
    pub(crate) fn stop_asked(&mut self) {
        self.stop_asking.send_replace(true);
        for (run, name) in self.asked.iter().filter(|(_, a)| a.left).map(|(run, a)| (*run, a.name.clone())).collect::<Vec<_>>() { self.end_asked(run, name); }
    }

    pub(crate) fn agent_asked(&mut self, id: CommandId, setup: AgentSetup, told: Result<Told, String>) {
        // Things may have changed meanwhile.
        let told = told.map_err(|why| Problem::Failed { text: format!("the agent wasn't saved: {why}") }).and_then(|t| self.may_save(&setup).map(|()| t));
        let Told { abilities, note } = match told { Ok(t) => t, Err(e) => return self.finish(id, Err(e)) };
        let abilities = match self.store.agent(&setup.id) { Ok(Some(a)) if a.setup == setup => abilities.after(&a.abilities), _ => abilities };
        let reply = Reply::AgentAdded { agent: setup.id.clone(), note };
        let saved = self.store.write(|w| { w.save_agent(&setup)?; w.set_abilities(&setup.id, &abilities)?; w.command_done(id, now(), &Ok(reply.clone()))?; mark_chats(w, &setup.id) });
        match saved { Ok(marked) => for c in marked { self.line_changed(c); }, Err(e) => return self.finish(id, Err(e.into())) }
        self.found.insert(setup.id.clone(), true);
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
        self.found.insert(setup.id.clone(), true);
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

    /// Also one that can't be read. Without it, nobody would know how to read the log of a running chat after a restart.
    pub(crate) fn remove_agent(&mut self, id: CommandId, agent: &AgentId) -> Result<Reply, Problem> {
        if self.runs_a_chat(agent)? { return Err(failed("a chat with this agent is running; close the chat first")); }
        self.done(id, |w| w.remove_agent(agent))?;
        self.found.remove(agent);
        self.tell_all(&FromEngine::AgentRemoved { agent: agent.clone() });
        Ok(Reply::Ok)
    }
}

fn too_late(setup: &AgentSetup) -> String {
    let (within, program) = (setup.tells_within().as_secs(), setup.program.display());
    if setup.may_download() { format!("it didn't say what it can do within {} minutes; maybe {program} was still downloading it. Run its start command once in a terminal, end it when it is there, and try again", within / 60) }
    else { format!("it didn't say what it can do within {within} seconds; is this the command that starts it for other programs?") }
}

fn log_of(folder: &Path, run: RunId) -> PathBuf { folder.join(format!("{run}.log")) }
fn pipe_of(run: RunId) -> String { format!("loaf-keeper-{run}") }

/// Starts it and goes on until it is ready for a message, or `stop` says true.
async fn ask(folder: &Path, run: RunId, program: Result<Program, String>, setup: &AgentSetup, mut stop: watch::Receiver<bool>) -> Result<Told, String> {
    let cwd = folder.join("empty");
    loaf_keeper::make_folder(&cwd).map_err(|e| format!("{} can't be made: {e}", cwd.display()))?;
    let spec = RunSpec {
        run, agent: setup.launch(cwd), resume: None, new_session: SessionId(uuid::Uuid::new_v4().to_string()), folders: vec![], model: None, effort: None, permissions: Permissions::default(), note: None,
        home: dirs::home_dir().ok_or("the system names no folder of the user")?,
    };
    let mut plugin = plugin_for(setup.talk, spec);
    let log = log_of(folder, run);
    let start = Start { program, file: log.with_extension("spec"), spec: KeeperSpec { run, chat: ChatId::new(), launch: plugin.launch(), log, pipe: pipe_of(run) }, fresh: true };
    let (tx, mut rx) = channel(256);
    tokio::spawn(link::follow(start, 1, 0, Duration::ZERO, tx));
    let (mut to, mut abilities, mut ready, mut last_error) = (None, None, false, None);
    loop {
        // Not before its keeper is reached: one that is just being started would be missed by `end`, and run on.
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
                _ => {}
            }
        }
        match record.what {
            Said::Err { line } if !line.trim().is_empty() => last_error = Some(line),
            Said::CouldNotStart { reason } => return Err(reason),
            Said::Ended { code, .. } => return Err(format!("it ended at once{}{}", code.map_or(String::new(), |c| format!(" (code {c})")), last_error.map_or(String::new(), |l| format!(": {l}")))),
            _ => {}
        }
        if ready && let Some(abilities) = abilities.take() { return Ok(Told { abilities, note: None }); }
    }
    Err("the program that holds it is gone".into())
}

/// Ends an agent that was asked, and leaves nothing of it. What can't be ended now (`false`) is ended at the next start of the engine.
async fn end(folder: &Path, run: RunId) -> bool {
    let log = log_of(folder, run);
    // Without it a late keeper can't start any more.
    std::fs::remove_file(log.with_extension("spec")).ok();
    let over = match loaf_pipe::connect(&pipe_of(run), Duration::from_millis(200)).await {
        Err(e) => e.kind() == io::ErrorKind::NotFound,
        Ok((mut r, mut w)) => {
            for m in [ToKeeper::Hello { protocol: loaf_core::keeper::PROTOCOL }, ToKeeper::End { wait_ms: END_WITHIN_MS }, ToKeeper::ReadFrom { pos: 1 }] { w.send(&m).await.ok(); }
            timeout(Duration::from_secs(20), async {
                loop {
                    match r.next::<FromKeeper>().await {
                        Ok(Some(FromKeeper::Record { record: Record { what: Said::Ended { .. } | Said::CouldNotStart { .. }, .. } })) => return true,
                        Ok(Some(_)) | Err(loaf_pipe::ReadError::NotUnderstood { .. }) => {}
                        Ok(None) | Err(_) => return false,
                    }
                }
            }).await.unwrap_or(false)
        }
    };
    if !over { tracing::warn!(%run, "an agent that was asked what it can do may still run"); return false; }
    for f in [log.with_extension("failed"), log] { std::fs::remove_file(f).ok(); }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_that_takes_too_long_is_not_blamed_on_the_command() {
        let why = |program: &str| too_late(&AgentSetup { id: "x".into(), name: "X".into(), talk: Talk::Acp, program: program.into(), args: vec![], env: Env::default() });
        assert!(why("npx").contains("within 5 minutes; maybe npx was still downloading"), "{}", why("npx"));
        assert!(why("claude").contains("within 45 seconds; is this the command"), "{}", why("claude"));
    }
}
