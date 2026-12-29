//! Starts the fake agent and talks to it, without a window.
#![allow(dead_code)] // Each test file uses its own part.

use loaf_fake_agent::tally::{self, Got};
use serde_json::{Value, json};
use std::{io::{BufRead, BufReader, Read, Write}, path::{Path, PathBuf}, process::{Child, ChildStdin, Command, Stdio}, sync::mpsc::{Receiver, channel}, time::Duration};

/// Only a failure waits this long: a busy PC can be slow.
const LONG: Duration = Duration::from_secs(120);

/// No window of its own; only Windows would open one.
fn no_window(c: &mut Command) -> &mut Command {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000);
    c
}

pub struct Agent { child: Child, input: Option<ChildStdin>, lines: Receiver<String>, /** All it said so far. */ pub said: Vec<Value> }

impl Agent {
    pub fn start(dir: &Path, dialect: &str, script: &Value, more: &[&str]) -> Self {
        let work = dir.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(dir.join("script.json"), script.to_string()).unwrap();
        let mut child = no_window(&mut Command::new(env!("CARGO_BIN_EXE_loaf-fake-agent"))).args(["--dialect", dialect, "--script"]).arg(dir.join("script.json")).arg("--dir").arg(dir).args(more)
            .current_dir(work).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let (tell, lines) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || for l in out.lines() { if l.map_or(true, |l| tell.send(l).is_err()) { break } });
        Self { input: child.stdin.take(), child, lines, said: vec![] }
    }

    pub fn send(&mut self, v: Value) { let i = self.input.as_mut().expect("the input is open"); i.write_all(format!("{v}\n").as_bytes()).unwrap(); i.flush().unwrap(); }

    /// The next line; `None` when it has ended. A line that is no JSON comes as a text.
    pub fn next(&mut self) -> Option<Value> {
        match self.lines.recv_timeout(LONG) {
            Ok(l) => { let v = serde_json::from_str(&l).unwrap_or(Value::String(l)); self.said.push(v.clone()); Some(v) }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => None,
            Err(_) => panic!("nothing came for {LONG:?}; before that: {:#?}", self.said.iter().rev().take(5).collect::<Vec<_>>()),
        }
    }
    #[track_caller]
    pub fn until(&mut self, what: &str, fits: impl Fn(&Value) -> bool) -> Value {
        loop {
            match self.next() { Some(v) if fits(&v) => return v, Some(_) => {} None => panic!("it ended before {what}; its error: {:?}", self.end().1) }
        }
    }
    /// Closes its input, reads the rest, and gives its code and its error output.
    pub fn end(&mut self) -> (Option<i32>, String) {
        self.input = None;
        while self.next().is_some() {}
        let mut e = String::new();
        if let Some(mut s) = self.child.stderr.take() { s.read_to_string(&mut e).unwrap(); }
        (self.child.wait().unwrap().code(), e)
    }
    pub fn kill(&mut self) { self.child.kill().unwrap(); self.child.wait().unwrap(); }
    pub fn runs(&mut self) -> bool { self.child.try_wait().unwrap().is_none() }
}
impl Drop for Agent { fn drop(&mut self) { _ = self.child.kill(); _ = self.child.wait(); } }

/// The agent's project folder as the agent itself sees it: a Mac's temporary folder is a link, and a program is told where that leads.
pub fn work(dir: &Path) -> PathBuf {
    let work = dir.join("work");
    if cfg!(unix) { work.canonicalize().unwrap() } else { work }
}

pub fn got(dir: &Path) -> Vec<Got> { tally::read(dir).unwrap() }
/// How often this message came in, and how often it was taken up.
pub fn count(dir: &Path, id: &str) -> (usize, usize) { tally::count(&got(dir), id) }

pub fn bash() -> Value { json!({ "name": "Bash", "input": { "command": "echo hello > made.txt" }, "output": "made it", "ask": true }) }
