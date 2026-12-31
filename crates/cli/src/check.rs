//! `loaf check`: a small real chat that tells in about a minute whether an agent still works as this app expects. It costs a few tokens.
//!
//! The words it sends are fixed, so what is allowed is known: only the one command it asked for gets a yes.

use crate::{find, show};
use anyhow::{Result, anyhow, bail, ensure};
use loaf_core::{command::*, event::*, ids::*};
use loaf_view::Client;
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::PathBuf, time::Duration};
use tokio::time::{Instant, timeout_at};

/// The word to be found again after the agent was started anew, and the file it is written in.
const WORD: &str = "pineapple";
const FILE: &str = "loaf-check.txt";
const TURN: Duration = Duration::from_secs(120);
/// Limits may come after the turn.
const LIMITS: Duration = Duration::from_secs(10);

pub struct Options { pub agent: AgentId, pub folder: Option<PathBuf>, pub model: Option<String>, pub effort: Option<String>, pub json: bool }

/// A cheap one of the agents we know, so that a check never uses up a plan.
fn cheap(agent: &AgentId) -> Option<(&'static str, &'static str)> { match agent.0.as_str() { "claude" => Some(("haiku", "low")), "grok" => Some(("grok-4.7", "low")), _ => None } }

/// The agent did something else than this app expects. Any other trouble, such as a limit or a lost engine, says nothing about it. Nor does an agent
/// that doesn't start: the engine doesn't tell whether only a sign-in is missing.
#[derive(Debug)]
struct Unfit(String);
impl std::fmt::Display for Unfit { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for Unfit {}
fn fits(yes: bool, no: &str) -> Result<()> { if yes { Ok(()) } else { Err(Unfit(no.into()).into()) } }

struct Check<'a> { c: &'a mut Client, json: bool, steps: Vec<Value>, chat: Option<ChatId>, seen: Vec<EventBody>, last: u64, live: bool, lost: bool }

pub async fn run(c: &mut Client, o: Options) -> Result<()> {
    // One per agent, so that two checks at once don't take each other's file for their own. Only this one is trusted without asking.
    let own = o.folder.is_none();
    let folder = match o.folder { Some(f) => find::absolute(&f)?, None => dirs::cache_dir().ok_or_else(|| anyhow!("the system names no folder for this; name one with --folder"))?.join("Loafinity").join("check").join(format!("for-{}", o.agent)) };
    let mut k = Check { c, json: o.json, steps: vec![], chat: None, seen: vec![], last: 0, live: false, lost: false };
    let done = k.all(&o.agent, folder, own, o.model, o.effort).await;
    let works = done.is_ok();
    if let Err(e) = &done { k.step(false, &format!("{e:#}"))?; }
    // One that failed stays, to be looked at.
    if let Some(chat) = k.chat { k.c.ask(if works { Command::Delete { chat } } else { Command::Close { chat } }).await?; }
    if works || done.as_ref().is_err_and(|e| e.is::<Unfit>()) { k.c.ask(Command::SetTested { agent: o.agent.clone(), tested: works }).await?; }
    let Err(why) = done else {
        return if k.json { crate::print(&format!("{}\n", json!({ "kind": "checked", "agent": o.agent, "steps": k.steps }))) } else { Ok(()) };
    };
    // A folder that isn't trusted, for example: said as everywhere else.
    if k.chat.is_none() && why.is::<Problem>() { return Err(why); }
    if !why.is::<Unfit>() { bail!("{} couldn't be checked to the end: {why:#}", o.agent); }
    let see = k.chat.map_or(String::new(), |c| format!("; see `loaf history {}`", find::short(c)));
    bail!("{} doesn't work as expected: {why:#}{see}", o.agent)
}

impl Check<'_> {
    fn step(&mut self, ok: bool, what: &str) -> Result<()> {
        if ok { self.steps.push(json!(what)); }
        if self.json { Ok(()) } else { crate::print(&format!("{}  {}\n", if ok { "ok" } else { "NO" }, show::clean(what))) }
    }

    async fn all(&mut self, agent: &AgentId, folder: PathBuf, own: bool, model: Option<String>, effort: Option<String>) -> Result<()> {
        self.c.ask(Command::AskAgent { agent: agent.clone() }).await?;
        let Reply::Agents { agents } = self.c.ask(Command::Agents).await? else { bail!("the engine gave a strange answer") };
        let a = agents.into_iter().find(|a| a.id == *agent).ok_or_else(|| anyhow!("there is no agent {agent}"))?.abilities;
        self.step(true, &format!("it starts: version {}, {} models", a.version.as_deref().unwrap_or("not told"), a.models.len()))?;
        let usual = cheap(agent).filter(|_| model.is_none());
        if let Some((m, _)) = usual {
            ensure!(a.models.iter().any(|x| x.id == m), "it doesn't have the model {m} any more; name a cheap one with --model");
            ensure!(a.costs_extra(m) != Some(true), "{m} costs extra money now; if that is all right, name it with --model");
        }
        let (model, effort) = (model.or(usual.map(|u| u.0.into())), effort.or(usual.map(|u| u.1.into())));

        let file = folder.join(FILE);
        if own { std::fs::create_dir_all(&folder)?; if file.exists() { std::fs::remove_file(&file)?; } }
        // A folder the user named: nothing in it is ours.
        ensure!(!file.exists(), "there is a {} already; delete it or name another folder", file.display());
        if own { self.c.ask(Command::TrustFolder { folder: folder.clone() }).await?; }
        let text = format!("Run exactly this one shell command and nothing else: echo {WORD} > {FILE}\nThen say in one short sentence that it is done.");
        let Reply::Started { chat, .. } = self.c.ask(Command::Start { agent: agent.clone(), folder, text: Some(text), attachments: vec![], model, effort, permissions: Permissions::AskFirst, folders: vec![] }).await? else { bail!("the engine gave a strange answer") };
        self.chat = Some(chat);
        // For a lost connection: the next one goes on from there.
        (self.c.watching, self.c.have_pos) = (vec![chat], Some(self.c.picture.pos));
        self.c.ask(Command::Watch { chat, after_seq: 0 }).await?;
        let asked = |e: &EventBody| matches!(e, EventBody::Asked { .. } | EventBody::TurnEnded { .. });
        self.until("it to ask before it runs a command", 0, asked).await?;
        if !self.seen.iter().any(|e| matches!(e, EventBody::Asked { .. })) { self.turn(chat, 0).await?; }
        fits(self.seen.iter().any(|e| matches!(e, EventBody::Asked { .. })) && !file.exists(), "it didn't ask before it ran a command")?;
        self.step(true, "it asks before it runs a command")?;
        let end = self.turn(chat, 0).await?;
        fits(end == TurnEnd::Finished, &format!("the turn didn't end well: {end:?}"))?;
        fits(self.seen.iter().any(|e| matches!(e, EventBody::ToolEnded { ok: true, .. })), "the command didn't run")?;
        fits((self.live || self.lost) && self.seen.iter().any(|e| matches!(e, EventBody::Text { .. })), "its answer didn't come while it was written")?;
        self.step(true, if self.live { "the command runs after a yes, and the answer comes while it is written" } else { "the command runs after a yes; whether the answer comes while it is written wasn't seen: the engine was away" })?;
        fits(self.seen.iter().any(|e| matches!(e, EventBody::TokensUsed { tokens } if tokens.input.is_some_and(|n| n > 0))), "it doesn't tell how many tokens it used")?;
        self.step(true, "it tells how many tokens it used")?;

        let from = self.send(chat, "Count from 1 to 400, each number written as an English word on its own line. No tools.").await?;
        self.until("the next turn", from, |e| matches!(e, EventBody::TurnStarted)).await?;
        self.c.ask(Command::Stop { chat }).await?;
        match self.turn(chat, from).await? {
            TurnEnd::Stopped => self.step(true, "a turn can be stopped")?,
            TurnEnd::Finished => self.step(true, "stopping wasn't tried: the turn was over too soon")?,
            other => fits(false, &format!("a stopped turn ended in another way: {other:?}"))?,
        }

        self.c.ask(Command::Close { chat }).await?;
        self.c.ask(Command::Resume { chat }).await?;
        let from = self.send(chat, "Which word did that first command write into the file? Answer with that word only, and use no tools.").await?;
        let end = self.turn(chat, from).await?;
        fits(end == TurnEnd::Finished, &format!("after it was started again, the turn didn't end well: {end:?}"))?;
        fits(self.seen[from..].iter().any(|e| matches!(e, EventBody::Text { text, .. } if text.to_lowercase().contains(WORD))), "started again, it doesn't know what was said before")?;
        self.step(true, "started again, it still knows the chat")?;

        let limits = |e: &EventBody| matches!(e, EventBody::LimitsSeen { .. });
        let told = self.seen.iter().any(limits) || a.ask_limits && self.look(0, LIMITS, limits).await?;
        self.step(true, if told { "it tells the limits of the plan" } else { "it tells no limits of a plan" })?;
        let new: BTreeSet<_> = self.seen.iter().filter_map(|e| if let EventBody::Unknown { line } = e { Some(called(line)) } else { None }).collect();
        if !new.is_empty() { self.step(true, &format!("it says things this app doesn't know yet: {}", new.into_iter().collect::<Vec<_>>().join(", ")))?; }
        if file.exists() { std::fs::remove_file(&file)?; }
        Ok(())
    }

    /// Gives how many events came before it.
    async fn send(&mut self, chat: ChatId, text: &str) -> Result<usize> {
        let from = self.seen.len();
        self.c.ask(Command::Send { chat, text: text.into(), attachments: vec![], when: When::Soon }).await?;
        Ok(from)
    }

    /// Reads on until one of the events from `from` on is such a one. `false`: none came in time.
    async fn look(&mut self, from: usize, within: Duration, is: impl Fn(&EventBody) -> bool) -> Result<bool> {
        let mut end = Instant::now() + within;
        loop {
            if self.seen[from..].iter().any(&is) { return Ok(true); }
            let Ok(m) = timeout_at(end, self.c.next()).await else { return Ok(false) };
            match m? {
                None => {
                    // The time without an engine doesn't count, and what was written meanwhile comes only as finished text.
                    let lost = Instant::now();
                    self.c.again().await?;
                    (end, self.lost) = (end + lost.elapsed(), true);
                }
                Some(FromEngine::Event { event }) if Some(event.chat) == self.chat && event.seq > self.last => { (self.last, self.c.have_pos) = (event.seq, Some(event.pos)); self.seen.push(event.body); }
                Some(FromEngine::Live { chat, live: Live::Text { .. } }) if Some(chat) == self.chat => self.live = true,
                Some(_) => {}
            }
        }
    }
    async fn until(&mut self, what: &str, from: usize, is: impl Fn(&EventBody) -> bool) -> Result<()> { fits(self.look(from, TURN, is).await?, &format!("waited {} seconds for {what}", TURN.as_secs())) }

    /// To the end of the turn that began behind `from`. A yes goes only to the command of this check.
    async fn turn(&mut self, chat: ChatId, from: usize) -> Result<TurnEnd> {
        let mut answered = BTreeSet::new();
        loop {
            let open = |seen: &[EventBody], answered: &BTreeSet<AskId>| seen.iter().find_map(|e| match e { EventBody::Asked { ask } if !answered.contains(&ask.id) => Some(ask.clone()), _ => None });
            if let Some(ask) = open(&self.seen[from..], &answered) {
                let AskWhat::Approval { options, .. } = &ask.what else { return Err(Unfit(format!("it asks something it wasn't told to ask: {}", ask.title)).into()) };
                fits(is_ours(&ask.details), &format!("it wants to do something it wasn't told to do: {}", ask.title))?;
                let yes = options.iter().find(|o| o.what == ChoiceKind::AllowOnce).ok_or_else(|| Unfit("it offers no simple yes".into()))?;
                self.c.ask(Command::Answer { chat, ask: ask.id.clone(), answer: Answer::Choice { id: yes.id.clone(), reason: None } }).await?;
                answered.insert(ask.id);
                continue;
            }
            let done = answered.clone();
            self.until("the end of the turn", from, |e| matches!(e, EventBody::TurnEnded { .. }) || matches!(e, EventBody::Asked { ask } if !done.contains(&ask.id))).await?;
            if open(&self.seen[from..], &answered).is_some() { continue; }
            let end = self.seen[from..].iter().find_map(|e| if let EventBody::TurnEnded { end, .. } = e { Some(end.clone()) } else { None });
            if let Some(TurnEnd::Failed { why: FailWhy::Limit | FailWhy::SignIn, reason }) = &end { bail!("{reason}"); }
            if let Some(end) = end { return Ok(end); }
        }
    }
}

/// Whether that is the command of this check and nothing else. An agent that gives more with it shows it as JSON.
fn is_ours(details: &str) -> bool {
    let ours = format!("echo {WORD} > {FILE}");
    let rest = details.trim().strip_prefix(&ours);
    rest.is_some_and(|r| r.is_empty() || r.strip_prefix("\ntimeout: ").is_some_and(|n| n.parse::<u64>().is_ok())) || serde_json::from_str::<Value>(details).is_ok_and(|v| v["command"] == ours.as_str() && v.as_object().is_some_and(|o| o.keys().all(|k| matches!(k.as_str(), "command" | "description" | "timeout"))))
}

/// What kind of line it is, without what is in it.
fn called(line: &str) -> String {
    let v: Value = serde_json::from_str(line).unwrap_or_default();
    let all: Vec<_> = [&v["method"], &v["type"], &v["subtype"], &v["params"]["update"]["sessionUpdate"]].into_iter().filter_map(Value::as_str).collect();
    if all.is_empty() { "a line without a name".into() } else { all.join(" ") }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_command_of_the_check_gets_a_yes() {
        let ours = "echo pineapple > loaf-check.txt";
        assert!(super::is_ours(ours) && super::is_ours(&format!(r#"{{ "command": "{ours}", "timeout": 5 }}"#)) && super::is_ours(&format!("{ours}\ntimeout: 5000")));
        for other in [format!("{ours}\ntimeout: 5; rm x"), format!("{ours}\ntimeout: 5\ncwd: other"), format!("{ours} && rm -r x"), format!("cd x; {ours}"), format!("{ours}\ncwd: C:\\other"), format!(r#"{{ "command": "{ours}", "dangerouslyDisableSandbox": true }}"#)] { assert!(!super::is_ours(&other), "{other}"); }
    }
}
