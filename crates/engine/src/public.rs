//! The public list of ACP agents: fetched when the user asks for it, and made into start commands. Nothing is installed or started here.
//!
//! Strangers write that list. So it only fills in what the user then looks at and adds; an entry that isn't understood is left out.

use loaf_core::{command::*, plugin::Env};
use serde::Deserialize;
use std::{collections::BTreeMap, env, time::Duration};

const LIST: &str = "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// `loaf` waits a minute for an answer.
const WITHIN: Duration = Duration::from_secs(30);
/// It had 80 KB at the end of 2026.
const MAX: u64 = 10 << 20;

#[derive(Deserialize)]
struct List { agents: Vec<serde_json::Value> }

#[derive(Deserialize)]
struct Entry { id: String, name: String, #[serde(default)] version: String, #[serde(default)] description: String, website: Option<String>, repository: Option<String>, distribution: Ways }

#[derive(Deserialize)]
struct Ways { npx: Option<Package>, uvx: Option<Package>, #[serde(default)] binary: BTreeMap<String, Binary> }

#[derive(Deserialize)]
struct Package { package: String, #[serde(default)] args: Vec<String>, #[serde(default)] env: BTreeMap<String, String> }

#[derive(Deserialize)]
struct Binary { cmd: String, #[serde(default)] args: Vec<String>, #[serde(default)] env: BTreeMap<String, String> }

/// Blocks until it is there. `LOAF_PUBLIC_LIST` is another address, for tests.
pub(crate) fn fetch() -> Result<Vec<PublicAgent>, String> {
    let address = env::var("LOAF_PUBLIC_LIST").ok().filter(|a| !a.is_empty()).unwrap_or_else(|| LIST.into());
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(WITHIN)).https_only(address.starts_with("https:")).build().into();
    let text = agent.get(&address).call().and_then(|mut r| r.body_mut().with_config().limit(MAX).read_to_string())
        .map_err(|e| format!("the public list of agents can't be fetched from {address}: {e}. An agent can also be added with its start command"))?;
    read(&text, &here())
}

/// This system, as the list names it.
fn here() -> String { format!("{}-{}", match env::consts::OS { "macos" => "darwin", os => os }, env::consts::ARCH) }

fn read(text: &str, system: &str) -> Result<Vec<PublicAgent>, String> {
    let list: List = serde_json::from_str(text).map_err(|e| format!("the public list of agents has a form this app can't read: {e}"))?;
    let all = list.agents.len();
    let agents: Vec<_> = list.agents.into_iter().filter_map(|a| match Entry::deserialize(&a) {
        Ok(e) => Some(agent(e, system)),
        Err(why) => { tracing::warn!("an agent of the public list isn't understood: {why}"); None }
    }).collect();
    // "Couldn't read" is not "empty".
    if agents.is_empty() { return Err(format!("the public list of agents has a form this app can't read: none of its {all} agents")); }
    Ok(agents)
}

fn agent(e: Entry, system: &str) -> PublicAgent {
    let with = |program: &str, before: &[&str], p: Package| {
        let args = before.iter().map(|a| a.to_string()).chain([p.package]).chain(p.args).collect();
        Some((program.to_string(), args, p.env, Gets::AtStart { with: program.into() }))
    };
    let mut ways = e.distribution;
    // First those that need nothing but the one program that gets them.
    let way = if let Some(p) = ways.npx { with("npx", &["-y"], p) } else if let Some(p) = ways.uvx { with("uvx", &[], p) } else {
        // The path is that in the download; once installed it is found by its name.
        ways.binary.remove(system).and_then(|b| b.cmd.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).map(|n| (n.to_string(), b.args, b.env, Gets::ByHand)))
    };
    let (setup, gets) = match way {
        Some((program, args, env, gets)) => (Some(AgentSetup { id: e.id.as_str().into(), name: e.name.clone(), talk: Talk::Acp, program: program.into(), args, env: Env(env) }), gets),
        None => (None, Gets::ByHand),
    };
    PublicAgent { id: e.id, name: e.name, about: e.description, version: e.version, page: e.website.or(e.repository), setup, gets }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A few entries of the real list of 2026-12-27, without pictures and authors.
    const SAVED: &str = include_str!("../tests/public-agents.json");

    fn command(a: &PublicAgent) -> String { a.setup.as_ref().map_or("none".into(), |s| format!("{} {}", s.program.display(), s.args.join(" ")).trim().into()) }
    fn found<'a>(all: &'a [PublicAgent], id: &str) -> &'a PublicAgent { all.iter().find(|a| a.id == id).unwrap() }

    #[test]
    fn each_way_to_start_one_is_filled_in() {
        let all = read(SAVED, "windows-x86_64").unwrap();
        for (id, is) in [("gemini", "npx -y @google/gemini-cli@0.74.1 --acp"), ("fast-agent", "uvx fast-agent-acp==0.10.66 -x"), ("cursor", "cursor-agent.cmd acp"), ("opencode", "opencode.exe acp"), ("kiro", "none"), ("claude-acp", "npx -y @agentclientprotocol/claude-agent-acp@0.120.1")] { assert_eq!(command(found(&all, id)), is, "{id}"); }
        assert_eq!(found(&all, "gemini").gets, Gets::AtStart { with: "npx".into() });
        assert_eq!(found(&all, "opencode").gets, Gets::ByHand);
        assert_eq!(found(&all, "fast-agent").setup.as_ref().unwrap().env.0["FAST_AGENT_MODEL"], "codexplan");
        assert_eq!(command(found(&read(SAVED, "darwin-aarch64").unwrap(), "kiro")), "kiro-cli acp");
    }

    #[test]
    fn what_is_not_understood_is_left_out_but_never_all_of_it() {
        let good = r#"{ "id": "x", "name": "X", "distribution": { "npx": { "package": "x" }, "new-way": {} } }"#;
        assert_eq!(read(&format!(r#"{{ "agents": [{good}, {{ "id": 5 }}] }}"#), "s").unwrap().len(), 1);
        for bad in ["<html>", "{}", r#"{ "agents": [] }"#, r#"{ "agents": [{ "id": 5 }] }"#] { assert!(read(bad, "s").unwrap_err().contains("can't read"), "{bad}"); }
    }
}
