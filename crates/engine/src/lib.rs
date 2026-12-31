//! The engine: runs the chats without a window. Keepers hold the agents, plug-ins translate, the database remembers; this joins them.
//!
//! - `heart`: the one place that decides. One message at a time, and the only one that uses the database.
//! - `commands`: what a screen can ask. `runs`: an agent at work, and what goes to it. Both are parts of the heart.
//! - `agents`: which agents there are. A new one is started once, to ask what it can do. `public`: those of the public list.
//! - `quit`: ending the engine, and all chats if the user wants that. `before`: an older engine that makes room for this one, and an engine that
//!   can't run. `logs`: when a keeper's log is removed.
//! - `screens` and `link`: the lines to screens and to a keeper. They decide nothing. `search`: where the agents' programs are looked for.
//!
//! No agent is started in a folder the user doesn't trust: `new_run` in `runs` sees to that.
//!
//! How nothing is to be lost when the engine dies:
//! - A run is saved before its keeper is started. A run without a log at the next start: its keeper is started then.
//! - After a restart each open run's log is played to a new plug-in from the start. What it gives for records up to `read_pos` is
//!   dropped, except its own lines for the agent: the keeper ignores those it had.
//! - A message is saved as `Sent` before it goes to the keeper. After a restart what is still `Sent` is handed over again, with the same line id.
//! - A message that was sent when its agent ended, and not taken up: not in the keeper's log, it never got there and waits again. Else the
//!   agent's own history tells: it is there (`TakenUp`), it isn't (waits again), or nobody can tell (`Unclear`: the user is asked, `settle`).
//!   Grok tells it only when it opens the chat again, so until then it stays `Sent`.
//! - `Stop` and `Set` are answered when the keeper has them, `Close` and `Delete` when the agent has ended. A screen that got no answer asks again.
//! - An answer to a question is saved before it goes to the keeper, and the first one counts. Who gave it is told when it is in the log. After a
//!   restart what is still `Given` is handed over again, with the same line id.
//! - A setting is saved before it goes to the keeper, until the agent has answered it or has ended: then the next one starts with it.
//! - A message that waits when its agent ends starts the next one if the agent was idle; else the chat says that it waits. So it does too when
//!   the agent ended before its first turn: the next one might end the same way, and so on for good.
//! - An agent that did nothing for `Options::idle` is ended, and the next message starts it again. Not when work of its may go on, or when nobody
//!   can tell (`rest_idle` in `runs`). A message that comes while it ends waits for the next one.
//! - A setting an agent can't take while it runs ends it between two turns, and the next message starts it again with that.
//! - All agents together get no more than `Options::memory`, also those started before this engine: `Together` in `crates/keeper/src/together.rs`.

mod agents;
mod before;
mod commands;
mod heart;
mod link;
mod logs;
mod pause;
mod public;
mod quit;
mod runs;
mod screens;
mod search;

use anyhow::{Context, Result};
use loaf_keeper::{Program, Together};
use loaf_pipe::Listener;
use loaf_store::Store;
use std::{env, path::PathBuf, time::{Duration, Instant}};

pub struct Options { /** History, logs and the keeper's copy. */ pub data: PathBuf, pub pipe: String, /** The keeper's program. */ pub keeper: PathBuf, /** An agent that did nothing for so long is ended. */ pub idle: Duration, /** How long the log of a run stays after its end. */ pub keep_logs: Duration, /** How long all chats get to stop before the engine quits. */ pub stop_within: Duration, /** In bytes, what all agents together may take. */ pub memory: u64, /** Of this engine: an older one makes room for it. */ pub version: String }

const IDLE: Duration = Duration::from_secs(30 * 60);
const KEEP_LOGS: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// An agent gets five seconds to end by itself, and its last words five more. `loaf` waits a minute for the answer.
const STOP_WITHIN: Duration = Duration::from_secs(30);
/// So long an engine that can't run tells why. Whoever started it connects within that time.
const TELL: Duration = Duration::from_secs(60);

impl Options {
    /// `LOAF_DATA`, `LOAF_PIPE`, `LOAF_KEEPER`, `LOAF_IDLE`, `LOAF_KEEP_LOGS` and `LOAF_STOP_WITHIN` (seconds), `LOAF_MEMORY` (megabytes) and `LOAF_VERSION`, for tests; else the usual ones.
    pub fn from_env() -> Result<Self> {
        let number = |n: &str| var(n).and_then(|s| s.to_str()?.parse::<u64>().ok());
        let seconds = |n: &str, usual| number(n).map_or(usual, Duration::from_secs);
        let data = match var("LOAF_DATA") { Some(d) => d.into(), None => dirs::data_local_dir().context("the system names no folder for the data of apps")?.join("Loafinity") };
        let keeper = match var("LOAF_KEEPER") { Some(k) => k.into(), None => env::current_exe()?.with_file_name(format!("loaf-keeper{}", env::consts::EXE_SUFFIX)) };
        // The keeper works in another folder, and gets paths in this one.
        let data = std::path::absolute(data)?;
        Ok(Self { data, pipe: pipe(), keeper, idle: seconds("LOAF_IDLE", IDLE), keep_logs: seconds("LOAF_KEEP_LOGS", KEEP_LOGS), stop_within: seconds("LOAF_STOP_WITHIN", STOP_WITHIN), memory: number("LOAF_MEMORY").map_or_else(loaf_keeper::usual_memory, |mb| mb.saturating_mul(1 << 20)), version: version() })
    }
}

fn var(name: &str) -> Option<std::ffi::OsString> { env::var_os(name).filter(|v| !v.is_empty()) }
fn version() -> String { var("LOAF_VERSION").and_then(|v| v.into_string().ok()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").into()) }
fn pipe() -> String { var("LOAF_PIPE").and_then(|p| p.into_string().ok()).unwrap_or_else(default_pipe) }

/// The same as `default_pipe` in `crates/view/src/client.rs`; a test compares them.
fn default_pipe() -> String {
    // Elsewhere each user has a folder of its own for these names, and what the environment calls the user can differ between a terminal and a service.
    if !cfg!(windows) { return "loafinity-engine".into(); }
    let user = env::var("USERNAME").unwrap_or_default().to_lowercase();
    let user: String = user.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_string() } else { format!("_{:x}", c as u32) }).collect();
    format!("loafinity-engine-{user}")
}

/// The engine has no window, so an error at its start would only be in its log. Everybody who connects in the next minute is told.
pub fn tell(why: &anyhow::Error) {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
    runtime.block_on(before::tell(&pipe(), &version(), &format!("the engine can't run: {why:#}"), TELL));
}

/// The history is held by another engine. An older one is told to quit; its keepers and their agents go on. `None`: the other one stays.
fn take_over(o: &Options, runtime: &tokio::runtime::Runtime) -> Result<Option<Store>> {
    let file = o.data.join("history.db");
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match Store::open(&file) {
            // It may have come just before us and not listen yet, or be just ending: that can take as long as all its chats need to stop.
            Err(e @ loaf_store::Error::InUse) => match runtime.block_on(before::ask(&o.pipe, &o.version, Duration::from_secs(2))) {
                before::Other::Stays(other) => { tracing::info!("{other} runs already, so this one ends"); return Ok(None); }
                _ if Instant::now() > until => return Err(e.into()),
                before::Other::Leaves(other) => tracing::info!("{other} makes room for {}", o.version),
                before::Other::None => {}
            },
            r => return Ok(Some(r?)),
        }
    }
}

/// Runs until a screen says quit, or a newer engine comes.
pub fn run(o: Options) -> Result<()> {
    // First: it also makes sure that no other engine works with this folder.
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let Some(store) = take_over(&o, &runtime)? else { return Ok(()) };
    let _in = runtime.enter();
    // A screen of an engine that just died may hold the name for a moment.
    let until = Instant::now() + before::GET_PIPE;
    let listener = loop {
        match Listener::bind(&o.pipe) {
            Ok(l) => break l,
            Err(e) if Instant::now() > until => return Err(e).with_context(|| format!("another engine listens on {}", o.pipe)),
            // Or an engine that couldn't run tells why: it ends when this one says hello. One that runs has another history, because ours is free:
            // it isn't told to quit.
            Err(_) => { runtime.block_on(before::greet(&o.pipe, &o.version, Duration::ZERO)); std::thread::sleep(Duration::from_millis(20)); }
        }
    };
    let keeper = loaf_keeper::place(&o.data.join("keeper"), &o.keeper).map(|path| Program { path, together: Some(Together::new(&o.data, o.memory)) }).map_err(|e| format!("the program that holds agents can't be used ({}): {e}", o.keeper.display()));
    if let Err(e) = &keeper { tracing::error!("{e}"); }
    // On this thread, not on one of the runtime's: the database makes it wait.
    let end = runtime.block_on(heart::run(store, o, keeper, listener));
    search::stop();
    // Also after an error: a runtime that is only dropped waits for good for a file or a shell that doesn't answer.
    runtime.shutdown_timeout(Duration::from_secs(1));
    Ok(end?)
}
