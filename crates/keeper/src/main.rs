//! `loaf-keeper <file> [<name> <bytes> <engine>]`: holds the agent described in the file, a [`loaf_core::keeper::KeeperSpec`]. All agents with the same name share so much
//! memory, see [`loaf_keeper::Together`].
#![windows_subsystem = "windows"]

use loaf_keeper::Together;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let Some(spec) = args.next() else { std::process::exit(2) };
    let together = args.next().map(|name| Some(Together { name: name.into_string().ok()?, memory: args.next()?.to_str()?.parse().ok()?, engine: args.next()?.to_str()?.parse().ok()? }));
    let together = together.map(|t| t.unwrap_or_else(|| std::process::exit(2)));
    // Ends everything at once: a thread may still hang on a pipe that something left behind keeps open.
    std::process::exit(if loaf_keeper::run(spec.as_ref(), together.as_ref()).is_ok() { 0 } else { 1 });
}
