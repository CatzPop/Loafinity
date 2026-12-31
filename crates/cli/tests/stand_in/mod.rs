//! The played engine, and the real `loaf` to talk with it.

#![allow(dead_code)] // every test file uses another part of it

mod engine;

pub use engine::*;
use loaf_core::command::Command;
use std::{process::{Command as Program, Output, Stdio}, time::Duration};

impl Engine {
    pub fn program(&self, args: &[&str]) -> Program {
        let mut p = Program::new(env!("CARGO_BIN_EXE_loaf"));
        p.args(args).env("LOAF_PIPE", &self.pipe).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut p, 0x0800_0000); // no window
        p
    }

    /// Runs `loaf` to its end.
    pub async fn loaf(&self, args: &[&str]) -> Ran {
        let mut p = self.program(args);
        let run = tokio::task::spawn_blocking(move || p.output().unwrap());
        Ran::of(tokio::time::timeout(Duration::from_secs(60), run).await.unwrap_or_else(|_| panic!("loaf {args:?} hangs")).unwrap())
    }

    /// The same with `--json`: the lines it gave.
    pub async fn json(&self, args: &[&str]) -> Vec<serde_json::Value> {
        let r = self.loaf(&[args, &["--json"]].concat()).await;
        r.out.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("{e}: {l}"))).collect()
    }

    /// Runs `loaf`, which must work, and gives the last command the engine did.
    #[track_caller]
    pub fn does(&self, args: &[&str]) -> impl Future<Output = Command> {
        let at = std::panic::Location::caller();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        async move {
            let r = self.loaf(&args.iter().map(String::as_str).collect::<Vec<_>>()).await;
            assert_eq!(r.code, 0, "{at}: {args:?}: {}", r.err);
            self.state().done.last().unwrap().clone()
        }
    }
}

#[derive(Debug)]
pub struct Ran { pub code: i32, pub out: String, pub err: String }
impl Ran {
    pub fn of(o: Output) -> Self { Self { code: o.status.code().unwrap(), out: String::from_utf8(o.stdout).unwrap(), err: String::from_utf8(o.stderr).unwrap() } }
}
