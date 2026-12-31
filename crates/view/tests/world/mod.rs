//! A folder with a history, for a real engine with its keepers and fake agents. Costs nothing and shows no window.

use loaf_core::{command::{AgentSetup, Talk}, event::*, ids::*, plugin::Env};
use loaf_view::Engine;
use serde_json::Value;
use std::{path::PathBuf, process::{Child, Command, Stdio}, sync::Mutex, time::{Duration, Instant}};

// Ending a program by force, in each system's own way.
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(unix, path = "unix.rs")]
mod system;

/// Each package that uses this builds them under a name of its own. With `--test` cargo leaves them out, or as they were.
fn program(name: &str) -> PathBuf {
    // How deep a test program lies differs between versions of cargo.
    let (me, file) = (std::env::current_exe().unwrap(), format!("examples/{}-{name}{}", env!("CARGO_PKG_NAME").trim_start_matches("loaf-"), std::env::consts::EXE_SUFFIX));
    me.ancestors().map(|a| a.join(&file)).find(|p| p.is_file()).unwrap_or_else(|| panic!("{file} isn't there: run `cargo build -p {} --examples`", env!("CARGO_PKG_NAME")))
}

pub struct World { dir: tempfile::TempDir, pub pipe: String, engine: PathBuf, started: Mutex<Vec<Child>> }

impl World {
    /// With one agent, `fake`, that plays this script, and one folder that is trusted, `shop`. No engine runs yet.
    pub fn new(talk: Talk, script: &Value) -> Self {
        loaf_keeper::hold_all_for_a_test();
        let dir = tempfile::tempdir().unwrap();
        for d in ["data", "agent", "shop", "bin"] { std::fs::create_dir(dir.path().join(d)).unwrap(); }
        std::fs::write(dir.path().join("script.json"), script.to_string()).unwrap();
        // An engine takes itself and its keepers out of a service with it.
        #[cfg(target_os = "linux")]
        if let Some(b) = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join("busctl")).find(|b| b.is_file()) { std::os::unix::fs::symlink(b, dir.path().join("bin/busctl")).unwrap(); }
        let args = ["--dialect", match talk { Talk::Claude => "claude", Talk::Acp => "acp" }, "--dir", dir.path().join("agent").to_str().unwrap(), "--script", dir.path().join("script.json").to_str().unwrap()].map(String::from).to_vec();
        let setup = AgentSetup { id: "fake".into(), name: "Fake".into(), talk, program: program("agent"), args, env: Env::default() };
        let engine = system::own_name(&program("engine"), dir.path());
        let w = Self { dir, pipe: format!("loaf-test-{}", CommandId::new()), engine, started: Mutex::default() };
        let shop = w.shop();
        w.store().write(|w| { w.save_agent(&setup)?; let p = w.project_for(&shop)?; w.trust(p.id, true) }).unwrap();
        w
    }
    pub fn shop(&self) -> PathBuf { self.dir.path().join("shop") }
    /// Only while no engine runs.
    fn store(&self) -> loaf_store::Store { loaf_store::Store::open(self.dir.path().join("data/history.db")).unwrap() }
    /// A chat with a past. Only while no engine runs.
    pub fn old_chat(&self, events: Vec<EventBody>) -> ChatId {
        let (id, shop) = (ChatId::new(), self.shop());
        self.store().write(|w| {
            let project = w.project_for(&shop)?.id;
            w.add_chat(&loaf_store::NewChat { id, project, agent: "fake".into(), at: 1 })?;
            w.add_events(id, 1, events)
        }).unwrap();
        id
    }

    /// How a view starts it. It always knows Claude and Grok, and a page may start or ask any agent that is there. So its PATH leads to nothing of the user's: the real
    /// ones would use the plan of whoever runs the tests.
    pub fn engine(&self) -> Engine {
        // Without a shell it doesn't ask that of whoever runs the tests for its PATH.
        let env = [("LOAF_DATA", self.dir.path().join("data")), ("LOAF_KEEPER", program("keeper")), ("SHELL", "/usr/bin/false".into()), ("PATH", self.dir.path().join("bin"))];
        Engine { program: self.engine.clone(), env: env.map(|(k, v)| (k.into(), v.into())).into() }
    }
    /// Started by the test, for a view that only waits for one.
    pub fn engine_alone(&self) { self.started.lock().unwrap().push(system::hide(Command::new(&self.engine).envs(self.engine().env).env("LOAF_PIPE", &self.pipe).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())).spawn().unwrap()); }
    /// By force. `false`: there was none.
    pub fn kill_engine(&self) -> bool {
        // The last one may not listen yet.
        if let Some(mut e) = self.started.lock().unwrap().pop() { let there = e.try_wait().unwrap().is_none(); e.kill().ok(); e.wait().unwrap(); return there; }
        system::end(&self.pipe, self.engine.to_str().unwrap())
    }
    /// By itself: it answers a moment before its program is over.
    #[track_caller]
    pub fn engine_ends(&self) {
        let began = std::time::Instant::now();
        while system::runs(&self.pipe, self.engine.to_str().unwrap()) { assert!(began.elapsed() < Duration::from_secs(60), "the engine still runs\n{}", self.log()); std::thread::sleep(Duration::from_millis(20)); }
    }
    #[cfg(target_os = "linux")]
    pub fn engine_pid(&self) -> i32 { system::first(self.engine.to_str().unwrap()).expect("no engine runs").0 }
    /// For a script with `wait_for`.
    pub fn go(&self, file: &str) { std::fs::write(self.dir.path().join("agent").join(file), "").unwrap(); }
    /// How often the agent began with a message of this text.
    pub fn taken_up(&self, text: &str) -> usize {
        use loaf_fake_agent::tally::{What, read};
        read(&self.dir.path().join("agent")).unwrap().iter().filter(|g| matches!(&g.what, What::TakenUp { text: t, .. } if t == text)).count()
    }
    pub fn log(&self) -> String { std::fs::read_to_string(self.dir.path().join("data/engine.log")).unwrap_or_default() }
}
impl Drop for World {
    fn drop(&mut self) {
        if std::thread::panicking() { eprintln!("---- the engine's log\n{}", self.log()); }
        // One that a view just started may not listen yet.
        for _ in 0..2 { self.kill_engine(); std::thread::sleep(Duration::from_millis(50)); }
        // A keeper stays a few seconds after its agent, and its program lies in the folder.
        for log in std::fs::read_dir(self.dir.path().join("data/runs")).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "log")) {
            if let Some(run) = log.file_stem().and_then(|s| s.to_str()) { system::end(&format!("loaf-keeper-{run}"), &format!("{run}.spec")); }
        }
        let by = Instant::now() + Duration::from_secs(20);
        while std::fs::remove_dir_all(self.dir.path()).is_err() && Instant::now() < by { std::thread::sleep(Duration::from_millis(20)); }
    }
}
