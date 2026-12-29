//! What still runs of an agent's programs beside the agent itself. A server or a game that it started for the user would end together with it.

use crate::procs::of_agent;
use loaf_core::{Millis, ids::RunId};
use std::{collections::HashMap, io};

/// Claude Code's own search runs as a second Claude with this word, and starts late.
pub(crate) const SEARCH: &str = "--ant-search-server";

/// `helper`: started by the same program as itself, with `SEARCH`. A field that the system didn't tell is empty or 0.
#[derive(Clone, Debug, Default)]
pub(crate) struct Proc { pub pid: u32, pub parent: u32, pub started: Millis, pub name: String, pub helper: bool }

/// The name of a program that the agent of this run (its number, and when its `Started` was written) seems to have started for the user, and that still runs. `first_turn` and `first_tool`: when this run
/// began with them. An error when it can't be told, as with a keeper from before the job had a name.
pub fn left_running(run: RunId, (agent, began): (u32, Millis), first_turn: Option<Millis>, first_tool: Option<Millis>) -> io::Result<Option<String>> {
    Ok(not_its_own(&of_agent(run, agent, began)?, agent, first_turn, first_tool))
}

/// Its own are the agent, console windows, its search, and its tool servers: what it started before the first turn, with what those started before the first
/// tool. (Claude starts a tool only after it has told of it.) Everything else counts, also one whose parent is gone: any doubt keeps the agent.
fn not_its_own(all: &[Proc], agent: u32, first_turn: Option<Millis>, first_tool: Option<Millis>) -> Option<String> {
    let by: HashMap<u32, &Proc> = all.iter().map(|p| (p.pid, p)).collect();
    // When the child of the agent began that this one comes from, or is.
    let top = |p: &Proc| {
        let mut p = *by.get(&p.pid)?;
        for _ in 0..by.len() {
            // A "parent" that began later only got the number of the real one.
            let up = *by.get(&p.parent).filter(|up| up.started > 0 && up.started <= p.started)?;
            if up.pid == agent { return Some(p.started); }
            p = up;
        }
        None
    };
    let own = |p: &Proc| p.pid == agent || p.name == "conhost.exe" || top(p).is_some_and(|t| p.helper || first_turn.is_some_and(|f| t < f) && first_tool.is_none_or(|f| p.started < f));
    all.iter().find(|p| !own(p)).map(|p| if p.name.is_empty() { format!("process {}", p.pid) } else { p.name.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_for_the_user_is_told_from_the_agents_own() {
        let proc = |pid, parent, started, name: &str| Proc { pid, parent, started, name: name.into(), helper: false };
        // The first turn is at 100, the first tool at 200.
        let quiet = vec![proc(10, 1, 10, "agent.exe"), proc(11, 10, 10, "conhost.exe"), proc(12, 10, 20, "node.exe"), proc(13, 12, 150, "server.exe"), Proc { helper: true, ..proc(14, 10, 400, "agent.exe") }];
        let with = |p: Proc| not_its_own(&[quiet.clone(), vec![p]].concat(), 10, Some(100), Some(200));
        assert_eq!(not_its_own(&quiet, 10, Some(100), Some(200)), None);
        for (what, p) in [
            ("a command", proc(20, 10, 300, "bash.exe")),
            ("a game whose shell has ended", proc(20, 99, 300, "game.exe")),
            ("the same, and another one has that number now", proc(20, 14, 300, "game.exe")),
            ("a browser that a tool server opened", proc(20, 12, 300, "browser.exe")),
            ("begun early, but not by the agent", proc(20, 99, 5, "tool.exe")),
            ("begun in the first turn, before any tool", proc(20, 10, 150, "server.exe")),
        ] { assert_eq!(with(p.clone()), Some(p.name), "{what}"); }
        assert_eq!(with(Proc { pid: 20, ..Proc::default() }), Some("process 20".into()), "one that Windows tells nothing of");
        assert_eq!(not_its_own(&quiet, 10, None, None), Some("node.exe".into()), "without a turn nothing is known");
    }
}
