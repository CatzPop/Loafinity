//! An agent that plays a script, so tests cost nothing. How to write a script and what it can't do: this crate's README.
//!
//! It is a program (`loaf-fake-agent`), and a library for the tests that use it: [`tally::read`] tells what the agent got, and
//! [`main`] lets another crate's tests have the program as one of their own (a two-line `main.rs`), because cargo only builds the
//! programs of the crate it tests.

mod acp;
mod claude;
mod options;
mod out;
mod player;
pub mod script;
pub mod tally;

pub use claude::history_file as claude_history_file;

/// The whole program. Never comes back.
pub fn main() -> ! {
    let code = match options::Options::from_env().and_then(start) {
        Ok(()) => 0,
        Err(e) => { eprintln!("loaf-fake-agent: {e:#}"); 1 }
    };
    std::process::exit(code)
}

fn start(o: options::Options) -> anyhow::Result<()> {
    let script = script::Script::load(o.script.as_deref(), o.dialect)?;
    std::fs::create_dir_all(&o.dir)?;
    if let Some(why) = &script.wont_start { anyhow::bail!("{why}"); }
    match o.dialect {
        script::Dialect::Claude => player::play(claude::Claude::new(&o, &script)?, script, &o),
        script::Dialect::Acp => player::play(acp::Acp::new(&o, &script), script, &o),
    }
}
