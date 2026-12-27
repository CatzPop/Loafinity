//! `loaf-keeper <file>`: holds the agent described in the file, a [`loaf_core::keeper::KeeperSpec`].
#![windows_subsystem = "windows"]

fn main() {
    let Some(spec) = std::env::args_os().nth(1) else { std::process::exit(2) };
    // Ends everything at once: a thread may still hang on a pipe that something left behind keeps open.
    std::process::exit(if loaf_keeper::run(spec.as_ref()).is_ok() { 0 } else { 1 });
}
