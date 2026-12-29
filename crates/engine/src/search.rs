//! Where the agents' programs are looked for, and where those look for theirs.

use std::sync::{OnceLock, atomic::{AtomicBool, Ordering::SeqCst}};

static STOPPING: AtomicBool = AtomicBool::new(false);

/// The user's whole PATH if this engine was started with a shorter one, as from a Mac's Dock. `None`: its own is the one.
///
/// The user's login shell is asked once, by whoever comes first, and the others wait for that: some seconds at most. So never call it in the heart or in
/// an async task. That happens for the first look for agents, so it holds up neither the engine's start nor, usually, a chat's.
pub(crate) fn search_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| match loaf_keeper::login_path() {
        Ok(p) => { if let Some(p) = &p { tracing::info!("programs are looked for as in the user's shell: {p}"); } p }
        Err(_) if stopping() => None,
        Err(e) => { tracing::warn!("the user's shell doesn't tell where it looks for programs, so an agent may not be found: {e}"); None }
    }).as_deref()
}

/// The engine ends: nobody waits for the shell any more, and it doesn't stay behind.
pub(crate) fn stop() {
    // First: whoever waits goes on without an answer, and has to know why.
    STOPPING.store(true, SeqCst);
    loaf_keeper::stop_login_path();
}
/// Then what `search_path` said may be no answer.
pub(crate) fn stopping() -> bool { STOPPING.load(SeqCst) }

pub(crate) fn is_path(name: &str) -> bool { if cfg!(windows) { name.eq_ignore_ascii_case("path") } else { name == "PATH" } }
