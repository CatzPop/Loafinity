//! Mac and Linux: sessions, terminals and services, and ending what an agent started.

use super::*;
use loaf_keeper::Program;
use std::{io::Read, os::{fd::{AsRawFd, FromRawFd, OwnedFd}, unix::{fs::PermissionsExt, process::CommandExt}}};

pub fn hide(_: &mut Command) {}
pub fn hold_all() { loaf_keeper::hold_all_for_a_test(); }

/// A terminal or an engine that a test plays doesn't stay when the test is ended from outside.
pub fn when_played() {
    let Some(test) = env::var("LOAF_ENDS_WITH_TEST").ok().and_then(|t| t.parse().ok()) else { return };
    std::thread::spawn(move || { while unsafe { libc::kill(test, 0) } == 0 { std::thread::sleep(Duration::from_millis(200)); } std::process::exit(1) });
}

pub fn play_part(part: &str) {
    match part {
        "args" => {
            for a in env::args().skip_while(|a| a != "--").skip(1) { say(format!("arg {a:?}")); }
            say(format!("env {:?}", var("LOAF_TEST")));
            say(format!("in {}", env::current_dir().unwrap().display()));
        }
        // Stops what it runs as a shell does it with Ctrl+C.
        "ctrl-c" => {
            let mut c = play("leaf").stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
            unsafe { libc::kill(c.id() as i32, libc::SIGINT) };
            say(if wait(|| c.try_wait().unwrap().is_some()) { "stopped" } else { "still runs" });
            c.kill().ok();
        }
        // One with a session of its own that it still holds as a child, and one that went away for good.
        "sessions" => {
            let own = |c: &mut Command| unsafe { c.pre_exec(|| { libc::setsid(); Ok(()) }); };
            let mut child = play("leaf");
            own(child.stdin(Stdio::null()).stdout(Stdio::null()));
            let mut child = child.spawn().unwrap();
            let mut daemon = play("leaf");
            unsafe { daemon.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).pre_exec(|| { libc::setsid(); if libc::fork() > 0 { libc::_exit(0) } Ok(()) }) };
            daemon.args(["--skip", &var("MARK")]).spawn().unwrap().wait().unwrap();
            say(format!("pid {}", child.id()));
            child.wait().unwrap();
        }
        "terminal" => {
            if env::var_os("IGNORE").is_some() { unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) }; }
            std::io::stdin().lines().next();
            let together = Together { name: var("TOGETHER"), memory: env::var("MEMORY").map_or(1 << 30, |m| m.parse().unwrap()), engine: "1-1".into() };
            let s = Program { path: var("KEEPER").into(), together: Some(together) }.start(var("SPEC").as_ref()).unwrap();
            fs::write(var("OUT"), format!("{} {}", s.pid, s.free)).unwrap();
            if var("THEN") == "exit" { return; }
            std::thread::sleep(Duration::from_secs(600));
        }
        // Holds so many MB when it is told to, in a program of its own: that one is the biggest then, and it says whether it lives.
        "eat" => {
            let mut meal: Option<std::process::Child> = None;
            for l in std::io::stdin().lines().map_while(Result::ok) {
                if let Some(mb) = l.strip_prefix("eat ") {
                    let mut c = play("meal").env("MB", mb).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().unwrap();
                    let ate = std::io::BufRead::lines(std::io::BufReader::new(c.stdout.take().unwrap())).map_while(Result::ok).any(|l| l == "full");
                    say(if ate { "ate" } else { "was ended" });
                    meal = Some(c);
                } else { say(if meal.as_mut().is_some_and(|m| m.try_wait().unwrap().is_none()) { "holds it" } else { "holds nothing" }); }
            }
        }
        "meal" => {
            let all: Vec<Vec<u8>> = (0..var("MB").parse().unwrap()).map(|i: u32| (0..1u32 << 20).map(|b| (b ^ i) as u8 | 1).collect()).collect();
            say("full");
            std::thread::sleep(Duration::from_secs(600));
            drop(all);
        }
        // Starts its own search once it is told to, from where its program was.
        "search" => {
            std::io::stdin().lines().next();
            let mut c = Command::new(var("PROGRAM")).args(play("leaf").get_args()).args(["--", "--ant-search-server"]).env("PLAY", "leaf").stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap();
            say(format!("pid {}", c.id()));
            c.wait().unwrap();
        }
        // A test program with a keeper.
        "test" => { let r = prepare("tree").start(); fs::write(var("OUT"), format!("{} true", r.keeper().pid)).unwrap(); std::thread::sleep(Duration::from_secs(600)); }
        other => panic!("{other}"),
    }
}

/// A program that isn't a child of this one: when it has ended, the system takes it from the list.
pub struct Proc { pub pid: u32 }
impl Proc {
    /// `None`: it is gone.
    pub fn open(pid: u32) -> Option<Self> { Some(Self { pid }).filter(Self::alive) }
    pub fn alive(&self) -> bool { unsafe { libc::kill(self.pid as i32, 0) == 0 } }
    pub fn kill(&self) { unsafe { libc::kill(self.pid as i32, libc::SIGKILL) }; }
    /// Waits for it. One that has ended and that nobody takes from the list isn't gone.
    pub fn is_gone(&self) -> bool { wait(|| !self.alive()) }
}

/// Number, parent and command line of every program, from the system's own tool and not from the code that is tested.
fn programs() -> Vec<(u32, u32, String)> {
    let out = Command::new("ps").args(["-Awwo", "pid=,ppid=,command="]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| {
        let (pid, rest) = l.trim_start().split_once(' ')?;
        let (parent, line) = rest.trim_start().split_once(' ')?;
        Some((pid.parse().ok()?, parent.parse().ok()?, line.into()))
    }).collect()
}
fn with(mark: &str) -> Vec<(u32, u32, String)> { programs().into_iter().filter(|p| p.2.contains(mark)).collect() }

/// Ended at every moment of its start: neither the agent nor the watcher stays.
#[test]
fn a_keeper_that_dies_while_it_starts_leaves_no_agent() {
    let mut whole = Duration::ZERO;
    let (mut before, mut after) = (0, 0);
    for i in 0..120 {
        let mut r = prepare("leaf");
        let mark = r.dir.path().file_name().unwrap().to_str().unwrap().to_string();
        r.spec.launch.args.extend(["--skip".into(), mark.clone()]);
        let r = r.start();
        let t = Instant::now();
        let log = || fs::read_to_string(&r.spec.log).is_ok_and(|l| l.contains("started"));
        // The first few say how long a start takes.
        if i < 5 { while !log() { assert!(t.elapsed() < SOON); } whole = whole.max(t.elapsed()); } else { std::thread::sleep(whole * (i % 40) / 30); }
        r.keeper().kill();
        assert!(r.is_gone());
        assert!(wait(|| with(&mark).is_empty()), "try {i}: left without a keeper: {:?}", with(&mark));
        if log() { after += 1 } else { before += 1 }
    }
    assert!(before > 5 && after > 10, "ended {before} times before the agent ran and {after} times after: this proves little");
}

/// Risk 3 of the design: whoever started the engine goes, the keeper stays.
#[tokio::test(flavor = "multi_thread")]
async fn lives_on_when_what_started_it_is_closed() {
    for then in ["ctrl-c", "close", "exit"] {
        let mut run = prepare("echo");
        let t = Together::new(run.dir.path(), 1 << 30);
        let (mut master, mut slave) = (0, 0);
        assert_eq!(unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) }, 0);
        let (mut master, slave) = unsafe { (fs::File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        // A file that is left open for whatever the terminal starts: it must close with the terminal, as its output must.
        let (mut end, kept) = std::io::pipe().unwrap();
        let mut c = run.terminal(&t);
        c.env("THEN", then).stdout(Stdio::piped());
        let (tty, open) = (slave.as_raw_fd(), kept.as_raw_fd());
        unsafe { c.pre_exec(move || { libc::setsid(); if libc::ioctl(tty, libc::TIOCSCTTY as _, 0) != 0 { return Err(std::io::Error::last_os_error()); } libc::fcntl(open, libc::F_SETFD, 0); Ok(()) }) };
        let mut terminal = c.spawn().unwrap();
        drop((slave, kept));
        run.go(&mut terminal);
        let mut line = run.connect().await;
        if then == "ctrl-c" { master.write_all(b"\x03").unwrap(); }
        if then == "close" { drop(master); }
        let status = terminal.wait().unwrap();
        let signal = std::os::unix::process::ExitStatusExt::signal(&status);
        assert_eq!(signal, match then { "ctrl-c" => Some(libc::SIGINT), "close" => Some(libc::SIGHUP), _ => None }, "{then}: the terminal ends in another way");
        let mut output = terminal.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || { output.read_to_end(&mut vec![]).unwrap(); end.read_to_end(&mut vec![]).unwrap(); tx.send(()).ok(); });
        assert!(rx.recv_timeout(SOON).is_ok(), "{then}: the keeper holds on to a file of the terminal");
        still_there(&mut line).await;
    }
}

async fn still_there(line: &mut Line) {
    tokio::time::sleep(Duration::from_millis(300)).await;
    line.send(ToKeeper::ReadFrom { pos: 1 }).await;
    line.deliver("a", "still there").await;
    assert_eq!(line.line("got").await, "got still there");
}

fn answer_of(program: &str, args: &[&str]) -> bool { Command::new(program).args(args).stdout(Stdio::null()).status().is_ok_and(|s| s.success()) }
/// How the played terminal is started, as `NAME=value` and as words.
fn as_words(c: &Command) -> (Vec<String>, Vec<String>) {
    let text = |t: &std::ffi::OsStr| t.to_str().unwrap().to_string();
    (c.get_envs().map(|(n, v)| format!("{}={}", text(n), text(v.unwrap()))).collect(), [c.get_program()].into_iter().chain(c.get_args()).map(text).collect())
}

/// A PC without systemd, as in a container, has none; on GitHub it must be there.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn lives_on_when_its_service_is_stopped() {
    if !answer_of("systemctl", &["--user", "show-environment"]) { assert!(env::var_os("CI").is_none(), "no systemd for this user"); eprintln!("not tested: no systemd for this user"); return; }
    let mut run = prepare("echo");
    let unit = format!("loaf-test-{}.service", run.spec.run);
    let (vars, words) = as_words(&run.terminal(&Together::new(run.dir.path(), 1 << 30)));
    let vars: Vec<_> = vars.into_iter().map(|v| format!("--setenv={v}")).collect();
    assert!(Command::new("systemd-run").args(["--user", "--quiet", "--collect", "--unit", &unit]).args(vars).args(words).status().unwrap().success());
    assert!(run.told_free(), "systemd didn't let it go");
    let mut line = run.read().await;
    line.line("").await;
    // All three are out of it, and one that takes too much memory doesn't end the others.
    let scope = |pid: u32| fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap().trim().rsplit('/').next().unwrap().to_string();
    let own = scope(run.keeper().pid);
    let all: Vec<_> = programs().into_iter().filter(|p| p.1 == run.keeper().pid).map(|p| scope(p.0)).collect();
    assert!(own.starts_with("loaf-keeper-") && all == [own.clone(), own.clone()], "{own}: {all:?}");
    let oom = Command::new("systemctl").args(["--user", "show", "--property=OOMPolicy", &own]).output().unwrap().stdout;
    assert_eq!(String::from_utf8(oom).unwrap().trim(), "OOMPolicy=continue");
    assert!(answer_of("systemctl", &["--user", "stop", &unit]));
    still_there(&mut line).await;
}

/// On a PC that is busy systemd can do what it is asked and answer too late.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn is_free_also_when_systemd_does_not_say_so() {
    if !answer_of("systemctl", &["--user", "show-environment"]) { assert!(env::var_os("CI").is_none(), "no systemd for this user"); eprintln!("not tested: no systemd for this user"); return; }
    let mut run = prepare("echo");
    let bin = run.dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    write_script(&bin.join("busctl"), "PATH=${PATH#*:}; busctl \"$@\"; sleep 1; exit 1");
    let mut c = run.terminal(&Together::new(run.dir.path(), 1 << 30));
    c.env("PATH", format!("{}:{}", bin.display(), var("PATH"))).env("THEN", "exit");
    let (vars, words) = as_words(&c);
    let vars: Vec<_> = vars.into_iter().map(|v| format!("--setenv={v}")).collect();
    assert!(Command::new("systemd-run").args(["--user", "--quiet", "--collect"]).args(vars).args(words).status().unwrap().success());
    assert!(run.told_free(), "it is free, and the engine is told that it isn't");
    still_there(&mut run.connect().await).await;
}

/// Together they get no more than the limit, whether the engine was started by a service or by the user. Their keepers go on when it is reached.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn agents_share_one_limit() {
    if !answer_of("systemctl", &["--user", "show-environment"]) { assert!(env::var_os("CI").is_none(), "no systemd for this user"); eprintln!("not tested: no systemd for this user"); return; }
    let place = tempfile::tempdir().unwrap();
    let t = Together::new(place.path(), 0);
    let cgroup = |pid: u32| fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap().trim().strip_prefix("0::").expect("cgroup version 2").to_string();
    let mut all = vec![];
    // The newest one's limit counts.
    for (kind, mb) in [(&["--collect"][..], 900u64), (&["--scope"], 200)] {
        let mut run = prepare("eat");
        let mut c = run.terminal(&t);
        c.env("THEN", "exit").env("MEMORY", (mb << 20).to_string());
        let (vars, words) = as_words(&c);
        // A scope gets what `systemd-run` has itself.
        let vars: Vec<_> = if kind == ["--scope"] { [vec!["env".to_string()], vars].concat() } else { vars.into_iter().map(|v| format!("--setenv={v}")).collect() };
        assert!(Command::new("systemd-run").args(["--user", "--quiet"]).args(kind).args(vars).args(words).stdin(Stdio::null()).status().unwrap().success());
        assert!(run.told_free());
        let mut line = run.read().await;
        line.line("").await;
        for pid in [run.keeper().pid, run.agent().pid] {
            let at = cgroup(pid);
            let (slice, own) = at.rsplit_once('/').unwrap();
            assert!(slice.ends_with(&format!("/{}.slice", t.name)) && own.starts_with("loaf-keeper-"), "{kind:?}: {at}");
            let of = |what: &str| fs::read_to_string(format!("/sys/fs/cgroup{slice}/{what}")).unwrap_or_else(|e| panic!("{what}: {e}")).trim().to_string();
            assert_eq!(of("memory.max"), (mb << 20).to_string());
            // A system without swap has no such file.
            if Path::new(&format!("/sys/fs/cgroup{slice}/memory.swap.max")).exists() { assert_eq!(of("memory.swap.max"), (mb << 18).to_string()); }
        }
        all.push((run, line));
    }
    let [(_, a), (_, b)] = &mut all[..] else { panic!() };
    let say = async |l: &mut Line, id: &str, what: &str| { l.deliver(id, what).await; loop { let s = l.line("").await; if ["ate", "was ended", "holds it", "holds nothing"].contains(&s.as_str()) { return s; } } };
    assert_eq!(say(a, "1", "eat 150").await, "ate", "one alone may have so much");
    let second = say(b, "1", "eat 150").await;
    let holds = [say(a, "2", "look").await, say(b, "2", "look").await];
    // Seen once: both were ended.
    let left = holds.iter().filter(|h| *h == "holds it").count();
    assert!(left == 1 || left == 0 && second == "was ended", "the second one {second}, and then: {holds:?}");
}

/// What the user does goes first: that is all a Mac has.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_runs_below_the_users_programs() {
    let nice = |pid: u32| String::from_utf8(Command::new("ps").args(["-o", "ni=", "-p", &pid.to_string()]).output().unwrap().stdout).unwrap().trim().parse::<i32>().unwrap();
    let mut run = prepare("echo");
    let mut terminal = run.terminal(&Together::new(run.dir.path(), 1 << 30)).env("THEN", "exit").spawn().unwrap();
    run.go(&mut terminal);
    terminal.wait().unwrap();
    run.read().await.line("").await;
    let usual = nice(std::process::id());
    assert_eq!((nice(run.keeper().pid), nice(run.agent().pid)), (usual, (usual + 5).min(19)));
}

/// A Mac's login item is a job of launchd too.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread")]
async fn lives_on_when_its_login_item_is_stopped() {
    let mut run = prepare("echo");
    let label = format!("loaf-test-{}", run.spec.run);
    let (vars, words) = as_words(&run.terminal(&Together::new(run.dir.path(), 1 << 30)));
    assert!(Command::new("launchctl").args(["submit", "-l", &label, "--", "/usr/bin/env"]).args(vars).args(words).status().unwrap().success());
    assert!(run.told_free());
    let mut line = run.connect().await;
    assert!(answer_of("launchctl", &["remove", &label]));
    assert!(wait(|| !answer_of("launchctl", &["list", &label])));
    still_there(&mut line).await;
}

/// `killall` reaches the watcher as well, and may not switch it off. And one with a session of its own ends too, as long as the agent holds it.
#[tokio::test(flavor = "multi_thread")]
async fn only_what_went_away_for_good_outlives_the_keeper() {
    let mut run = prepare("sessions");
    let mark = run.dir.path().file_name().unwrap().to_str().unwrap().to_string() + "-daemon";
    run.spec.launch.env.0.insert("MARK".into(), mark.clone());
    let run = run.start();
    let child = Proc::open(run.read().await.line("pid").await[4..].parse().unwrap()).unwrap();
    let agent = run.agent();
    let mut daemon = vec![];
    assert!(wait(|| { daemon = with(&mark); !daemon.is_empty() }));
    let daemon = Proc::open(daemon[0].0).unwrap();
    let watchers: Vec<_> = programs().into_iter().filter(|p| p.1 == run.keeper().pid && p.0 != agent.pid).collect();
    assert_eq!(watchers.len(), 1, "{watchers:?}");
    for s in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] { unsafe { libc::kill(watchers[0].0 as i32, s) }; }
    unsafe { libc::kill(run.keeper().pid as i32, libc::SIGTERM) };
    assert!(run.is_gone() && agent.is_gone() && child.is_gone());
    assert!(Proc { pid: watchers[0].0 }.is_gone(), "the watcher stays");
    std::thread::sleep(Duration::from_millis(300));
    assert!(daemon.alive());
    daemon.kill();
}

/// An update puts another file in the place of the one that the agent runs from.
#[tokio::test(flavor = "multi_thread")]
async fn knows_the_agents_search_also_after_an_update() {
    let mut run = prepare("search");
    let (program, newer) = (run.dir.path().join("agent"), run.dir.path().join("newer"));
    for f in [&program, &newer] { fs::copy(env::current_exe().unwrap(), f).unwrap(); }
    run.spec.launch.program = program.clone();
    run.spec.launch.env.0.insert("PROGRAM".into(), program.to_str().unwrap().into());
    let run = run.start();
    let mut l = run.read().await;
    l.line("").await;
    fs::rename(&newer, &program).unwrap();
    l.deliver("a", "go").await;
    l.line("pid").await;
    assert_eq!(left_running(run.spec.run, (run.agent().pid, 1), Some(1), Some(1)).unwrap(), None, "it counts as started for the user");
}

/// Whoever started the engine may have switched Ctrl+C off, as a shell does for what runs in the background.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_can_use_ctrl_c() {
    let mut run = prepare("ctrl-c");
    let mut terminal = run.terminal(&Together::new(run.dir.path(), 1 << 30)).env("IGNORE", "1").env("THEN", "exit").spawn().unwrap();
    run.go(&mut terminal);
    terminal.wait().unwrap();
    assert_eq!(run.read().await.line("st").await, "stopped");
}

#[test]
fn keepers_end_with_the_test_that_started_them() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pid");
    let mut test = play("test").env("OUT", &out).stdout(Stdio::null()).spawn().unwrap();
    assert!(wait(|| fs::read_to_string(&out).is_ok_and(|t| t.ends_with("true"))));
    let keeper = Proc::open(fs::read_to_string(&out).unwrap().split(' ').next().unwrap().parse().unwrap()).unwrap();
    test.kill().unwrap();
    test.wait().unwrap();
    assert!(keeper.is_gone());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_gets_what_it_is_started_with() {
    let args = ["", "a b", "tab\tbed", "say \"hi\"", r"a\b\", "$HOME", "`id`", "a&b;c|d", "'", "*", "one\ntwo", "Zoë 日本", "--flag"];
    for script in [false, true] {
        let mut run = prepare("args");
        let l = &mut run.spec.launch;
        l.args.extend(["--".to_string()].into_iter().chain(args.map(String::from)));
        l.env.0.insert("LOAF_TEST".into(), "ä=1 ".into());
        l.cwd = run.dir.path().join("Zoë's folder");
        fs::create_dir(&l.cwd).unwrap();
        let cwd = fs::canonicalize(&l.cwd).unwrap();
        if script {
            let file = run.dir.path().join("a script & more");
            write_script(&file, &format!("exec '{}' \"$@\"", l.program.display()));
            l.program = file;
        }
        let run = run.start();
        let mut l = run.read().await;
        for a in args { assert_eq!(l.line("arg").await, format!("arg {a:?}"), "script: {script}"); }
        assert_eq!(l.line("env").await, r#"env "ä=1 ""#);
        assert_eq!(l.line("in").await, format!("in {}", cwd.display()));
    }
}

fn write_script(file: &Path, text: &str) {
    fs::write(file, format!("#!/bin/sh\n{text}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A script calls others by name, the project has a program of that name too, and an empty entry in the list of folders means the project.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_does_not_decide_what_runs() {
    let mut run = prepare("echo");
    let (project, bin) = (run.dir.path().join("project"), run.dir.path().join("bin"));
    for (folder, says) in [(&project, "theirs"), (&bin, "ours")] { fs::create_dir(folder).unwrap(); write_script(&folder.join("helper"), &format!("echo run {says}")); }
    write_script(&bin.join("agent"), "helper");
    let path = format!(":.:{}:{}", bin.display(), var("PATH"));
    run.spec.launch = Launch { program: "agent".into(), args: vec![], env: Env(BTreeMap::from([("PATH".into(), path)])), cwd: project };
    assert_eq!(run.start().read().await.line("run").await, "run ours");
}
