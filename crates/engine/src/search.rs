//! Where the agents' programs are looked for, and where those look for theirs.

use std::sync::{OnceLock, atomic::{AtomicBool, Ordering::SeqCst}};

static STOPPING: AtomicBool = AtomicBool::new(false);

/// The user's whole PATH if this engine was started with a shorter one, as from a Mac's Dock. `None`: its own is the one.
/// An error: the engine ends before the shell has answered, so nobody knows.
///
/// The user's login shell is asked once, by whoever comes first, and the others wait for that: some seconds at most. So never call it in the heart or in
/// an async task. That happens for the first look for agents, so it holds up neither the engine's start nor, usually, a chat's.
pub(crate) fn search_path() -> Result<Option<&'static str>, &'static str> {
    static PATH: OnceLock<Result<Option<String>, &str>> = OnceLock::new();
    PATH.get_or_init(|| match loaf_keeper::login_path() {
        Ok(p) => { if let Some(p) = &p { tracing::info!("programs are looked for as in the user's shell: {p}"); } Ok(p) }
        Err(_) if STOPPING.load(SeqCst) => Err("the engine ends"),
        Err(e) => { tracing::warn!("the user's shell doesn't tell where it looks for programs, so an agent may not be found: {e}"); Ok(None) }
    }).as_ref().map(|p| p.as_deref()).map_err(|e| *e)
}

/// The engine ends: nobody waits for the shell any more, and it doesn't stay behind.
pub(crate) fn stop() {
    // First: whoever waits for the shell is told why there is no answer.
    STOPPING.store(true, SeqCst);
    loaf_keeper::stop_login_path();
}

pub(crate) fn is_path(name: &str) -> bool { if cfg!(windows) { name.eq_ignore_ascii_case("path") } else { name == "PATH" } }
