//! The git line of a project: how many files changed, and how many commits are to push and to pull.
//!
//! - Git runs only in the folder of a project the user trusts, because a repository can name programs that git runs. That is the one question of
//!   `docs/design.md`; there is no second one for git.
//! - It has a thread of its own, one git at a time. It looks when a chat of the project changed, and when a file of the repository itself did, as after
//!   a commit or a push in a terminal. A file the user edits while no chat does anything is seen with the next of these.
//! - It never fetches and never writes: "to pull" is what the last fetch knew.
//! - No git, no repository, a failure or a slow disk: no line. Why is only in the log.

use crate::Known;
use loaf_core::{Millis, ids::ProjectId};
use std::{collections::BTreeMap, ffi::OsString, io::{self, BufRead, BufReader}, path::{Path, PathBuf}, process::{Child, Command, Stdio}, sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel}, time::{Duration, Instant, SystemTime}};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GitLine { pub changed: u32, pub to_push: u32, pub to_pull: u32 }

/// Tells the view of a line; `None` takes it away.
pub(crate) type Tell = Box<dyn Fn(ProjectId, Option<GitLine>) + Send>;

/// The projects git may run in. The number only says that something happened in one of their chats.
type Wanted = BTreeMap<ProjectId, (PathBuf, Millis)>;

pub(crate) struct Git { wanted: Wanted, to: Sender<Wanted> }

impl Git {
    pub fn new(tell: Tell) -> Self { Self::with(tell, Pace::default()) }
    fn with(tell: Tell, pace: Pace) -> Self {
        let (to, from) = channel();
        // Without a thread there are no lines, and all else works. It ends when this is dropped.
        if let Err(e) = std::thread::Builder::new().name("git".into()).spawn(move || Looker { tell, pace, all: BTreeMap::new() }.run(&from)) { tracing::warn!("no thread for git: {e}"); }
        Self { wanted: Wanted::new(), to }
    }
    /// Called on the view's thread each time a chat, a project or a setting of the screen changed. It must not wait: git gets a thread of its own.
    pub fn look(&mut self, known: &Known) {
        let wanted = wanted(known);
        if wanted != self.wanted { self.wanted = wanted.clone(); self.to.send(wanted).ok(); }
    }
}

fn wanted(known: &Known) -> Wanted {
    let mut all: Wanted = known.projects.values().filter(|p| p.trusted && !p.removed && p.folder.is_absolute()).map(|p| (p.id, (p.folder.clone(), 0))).collect();
    for c in known.chats.values() {
        if let Some(w) = all.get_mut(&c.project) { w.1 = w.1.max(c.changed); }
        // It may work in the folder of another project too.
        for f in &c.folders { for w in all.values_mut().filter(|w| w.0 == *f) { w.1 = w.1.max(c.changed); } }
    }
    all
}

#[derive(Clone, Copy)]
struct Pace {
    /// A look that takes longer is given up.
    most: Duration,
    /// Between two looks at a project at least so long, and ten times as long as the last one took.
    rest: Duration,
    /// So often the files of the repositories are asked for their time.
    files: Duration,
}
impl Default for Pace { fn default() -> Self { Self { most: Duration::from_secs(20), rest: Duration::from_secs(3), files: Duration::from_secs(5) } } }

/// Files of the repository that change with a commit, a push, a fetch or another branch, and what was seen of each.
type Marks = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

struct Project { folder: PathBuf, touched: Millis, due: bool, not_before: Instant, marks: Marks, told: Option<GitLine> }

struct Looker { tell: Tell, pace: Pace, all: BTreeMap<ProjectId, Project> }

impl Looker {
    fn run(mut self, from: &Receiver<Wanted>) {
        let mut files_at = Instant::now();
        loop {
            // The next look, or the next time the files are asked. With neither there is nothing to wake up for.
            let look = self.all.values().filter(|p| p.due).map(|p| p.not_before).min();
            let files = self.all.values().any(|p| !p.due && !p.marks.is_empty()).then_some(files_at);
            let got = match look.into_iter().chain(files).min() {
                Some(at) => from.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => from.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match got {
                Ok(w) => { self.want(from.try_iter().last().unwrap_or(w)); continue; }
                Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if files_at <= now {
                for p in self.all.values_mut().filter(|p| !p.due) { p.due = p.marks.iter().any(|(f, seen)| mark(f) != *seen); }
                files_at = Instant::now() + self.pace.files;
            }
            // One, and then again what is wanted: it may have changed meanwhile.
            let next = self.all.iter().filter(|(_, p)| p.due && p.not_before <= now).min_by_key(|(_, p)| p.not_before).map(|(id, _)| *id);
            if let Some(id) = next { self.look(id); }
        }
    }

    fn want(&mut self, wanted: Wanted) {
        let gone: Vec<_> = self.all.iter().filter(|(id, p)| wanted.get(id).is_none_or(|w| w.0 != p.folder)).map(|(id, _)| *id).collect();
        for id in gone { if self.all.remove(&id).is_some_and(|p| p.told.is_some()) { (self.tell)(id, None); } }
        for (id, (folder, touched)) in wanted {
            let p = self.all.entry(id).or_insert_with(|| Project { folder, touched, due: true, not_before: Instant::now(), marks: vec![], told: None });
            if p.touched != touched { (p.touched, p.due) = (touched, true); }
        }
    }

    fn look(&mut self, id: ProjectId) {
        let Some(p) = self.all.get_mut(&id) else { return };
        let began = Instant::now();
        // For when it fails: then it looks again only when these change once more, not each time.
        let before = p.marks.iter().map(|(f, _)| (f.clone(), mark(f))).collect();
        let (line, marks) = match read(&p.folder, began + self.pace.most) {
            Ok((line, marks)) => (Some(line), marks),
            Err(e) => { tracing::debug!("no git line for {}: {e}", p.folder.display()); (None, before) }
        };
        (p.due, p.marks) = (false, marks);
        p.not_before = Instant::now() + self.pace.rest.max(began.elapsed() * 10);
        if p.told != line { p.told = line; (self.tell)(id, line); }
    }
}

fn mark(file: &Path) -> Option<(SystemTime, u64)> { let m = file.metadata().ok()?; Some((m.modified().ok()?, m.len())) }

fn read(folder: &Path, until: Instant) -> io::Result<(GitLine, Marks)> {
    // Its own folder, the one it shares with other worktrees, the branch, and what that is pushed to. The last ones aren't always there, and
    // then it ends with an error after the others.
    let (_, places) = git::<Vec<String>>(folder, &["rev-parse", "--absolute-git-dir", "--git-common-dir", "--symbolic-full-name", "HEAD", "@{upstream}"], until, |all, l| all.push(l.to_string()))?;
    let [own, shared, refs @ ..] = &places[..] else { return Err(io::Error::other("no repository")) };
    let (own, shared) = (Path::new(own), folder.join(shared));
    let files = ["HEAD", "index", "logs/HEAD"].iter().map(|f| own.join(f)).chain(["packed-refs", "reftable/tables.list"].iter().map(|f| shared.join(f))).chain(refs.iter().filter(|r| r.starts_with("refs/")).map(|r| shared.join(r)));
    // Before git reads them, so that a change in between is seen the next time.
    let marks = files.map(|f| { let m = mark(&f); (f, m) }).collect();
    // Git runs no program for a submodule or a faster look, whatever the repository says. The pathspec: a project may be one folder of a repository.
    let (well, line) = git(folder, &["-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch", "--ahead-behind", "--ignore-submodules=dirty", "--", "."], until, count)?;
    if well { Ok((line, marks)) } else { Err(io::Error::other("git status failed")) }
}

fn count(line: &mut GitLine, text: &str) {
    if let Some(ab) = text.strip_prefix("# branch.ab ") {
        let mut n = ab.split(' ').map(|n| n.get(1..).and_then(|n| n.parse().ok()).unwrap_or(0));
        (line.to_push, line.to_pull) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
    } else if text.starts_with(['1', '2', 'u', '?']) { line.changed += 1; }
}

/// Each line git prints goes to `each`. The `bool`: whether it ended well.
fn git<T: Default + Send + 'static>(folder: &Path, args: &[&str], until: Instant, each: fn(&mut T, &str)) -> io::Result<(bool, T)> {
    let mut c = Command::new(program()?);
    // Those would send it to another repository, for example when the window was started by a hook.
    for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_PREFIX"] { c.env_remove(k); }
    // It asks nothing, fetches nothing, and never holds up the agent's own git with a lock.
    c.env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_LAZY_FETCH", "1").env("GIT_OPTIONAL_LOCKS", "0");
    c.args(args).current_dir(folder).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    apart(&mut c);
    let mut child = c.spawn()?;
    #[cfg(windows)]
    let _all = job(&child);
    let Some(out) = child.stdout.take() else { return Err(io::Error::other("no output")) };
    let (done, all) = channel();
    // Not waited for: a program that git started may hold its output open longer than git lives.
    let reading = std::thread::Builder::new().name("git output".into()).spawn(move || {
        let mut t = T::default();
        for l in BufReader::new(out).split(b'\n') {
            let Ok(mut l) = l else { return };
            if l.last() == Some(&b'\r') { l.pop(); }
            each(&mut t, &String::from_utf8_lossy(&l));
        }
        done.send(t).ok();
    });
    let got = reading.and_then(|_| all.recv_timeout(until.saturating_duration_since(Instant::now())).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "git takes too long")));
    let ended = got.and_then(|t| loop {
        if let Some(s) = child.try_wait()? { return Ok((s.success(), t)); }
        if Instant::now() >= until { return Err(io::Error::new(io::ErrorKind::TimedOut, "git doesn't end")); }
        std::thread::sleep(Duration::from_millis(2));
    });
    if ended.is_err() { kill(child); }
    ended
}

fn program() -> io::Result<OsString> {
    // Without Apple's developer tools `git` is there but only opens a window that offers to install them.
    #[cfg(target_os = "macos")]
    {
        let found = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("git")).find(|g| g.is_file()));
        if found.is_none_or(|g| g == Path::new("/usr/bin/git")) && !Command::new("/usr/bin/xcode-select").arg("-p").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?.success() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the developer tools aren't installed"));
        }
    }
    Ok("git".into())
}

/// Without a window.
#[cfg(windows)]
fn apart(c: &mut Command) { std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000); }
/// Ends git and all it started when this is dropped. `None` (it was over already, or Windows refuses): then only git itself is ended.
#[cfg(windows)]
fn job(git: &Child) -> Option<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject};
    // SAFETY: the handle is new and only ours, and `limits` lives until the call is over.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() { return None; }
        let job = OwnedHandle::from_raw_handle(job);
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(job.as_raw_handle(), JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32);
        (set != 0 && AssignProcessToJobObject(job.as_raw_handle(), git.as_raw_handle()) != 0).then_some(job)
    }
}
/// In a group of its own, so that all of it can be ended.
#[cfg(unix)]
fn apart(c: &mut Command) { std::os::unix::process::CommandExt::process_group(c, 0); }

/// It isn't waited for here: a program that hangs on a disk ends only when the disk answers.
fn kill(mut child: Child) {
    // SAFETY: only a number goes in. The group is ours: git wasn't waited for with success, so its number isn't given to another.
    #[cfg(unix)]
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
    child.kill().ok();
    std::thread::spawn(move || child.wait());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, sync::Arc};
    use tempfile::TempDir;

    const LONG: Duration = Duration::from_secs(60);

    /// Git of the test itself, without the settings of whoever runs it.
    fn run(folder: &Path, args: &[&str]) {
        let mut c = Command::new("git");
        apart(&mut c);
        for (k, v) in [("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" }), ("GIT_CONFIG_NOSYSTEM", "1")] { c.env(k, v); }
        for who in ["AUTHOR", "COMMITTER"] { c.env(format!("GIT_{who}_NAME"), "Sam").env(format!("GIT_{who}_EMAIL"), "sam@example.com"); }
        let out = c.args(args).current_dir(folder).stdin(Stdio::null()).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }
    fn commit(folder: &Path, file: &str) { fs::write(folder.join(file), file).unwrap(); run(folder, &["add", "."]); run(folder, &["commit", "-qm", file]); }
    /// `there` is what is pushed to, `here` and `other` are copies of it.
    fn copies() -> TempDir {
        let t = tempfile::tempdir().unwrap();
        run(t.path(), &["init", "-q", "--bare", "-b", "main", "there"]);
        run(t.path(), &["clone", "-q", "there", "here"]);
        let here = t.path().join("here");
        run(&here, &["checkout", "-q", "-B", "main"]);
        commit(&here, "one");
        run(&here, &["push", "-q", "-u", "origin", "main"]);
        run(t.path(), &["clone", "-q", "there", "other"]);
        t
    }
    fn line(folder: &Path) -> io::Result<GitLine> { read(folder, Instant::now() + LONG).map(|r| r.0) }
    fn says(changed: u32, to_push: u32, to_pull: u32) -> GitLine { GitLine { changed, to_push, to_pull } }

    #[test]
    fn it_counts_what_changed_and_what_is_to_push_and_to_pull() {
        let t = copies();
        let (here, other) = (t.path().join("here"), t.path().join("other"));
        assert_eq!(line(&here).unwrap(), says(0, 0, 0));
        commit(&here, "two");
        commit(&here, "three");
        commit(&other, "four");
        run(&other, &["push", "-q"]);
        assert_eq!(line(&here).unwrap(), says(0, 2, 0), "nothing is fetched");
        run(&here, &["fetch", "-q"]);
        fs::write(here.join("one"), "changed").unwrap();
        run(&here, &["mv", "two", "moved"]);
        fs::create_dir(here.join("part of it")).unwrap();
        fs::write(here.join("part of it/new\u{e9}"), "").unwrap();
        assert_eq!(line(&here).unwrap(), says(3, 2, 1));
        assert_eq!(line(&here.join("part of it")).unwrap(), says(1, 2, 1), "a project that is a part of a repository");
        run(&here, &["checkout", "-q", "--detach"]);
        assert_eq!(line(&here).unwrap(), says(3, 0, 0));
    }

    #[test]
    fn without_a_repository_there_is_no_line() {
        let t = tempfile::tempdir().unwrap();
        assert!(line(t.path()).is_err());
        assert!(line(&t.path().join("not there")).is_err());
        run(t.path(), &["init", "-q", "--bare", "bare"]);
        assert!(line(&t.path().join("bare")).is_err());
        run(t.path(), &["init", "-q", "empty"]);
        assert_eq!(line(&t.path().join("empty")).unwrap(), says(0, 0, 0), "one without a commit");
    }

    fn known(projects: &[(ProjectId, &Path, bool, bool)]) -> Known {
        let project = |&(id, folder, trusted, removed): &(ProjectId, &Path, bool, bool)| (id, Arc::new(loaf_core::command::Project { id, name: String::new(), folder: folder.into(), trusted, place: 0, removed }));
        Known { projects: Arc::new(projects.iter().map(project).collect()), ..Known::default() }
    }
    fn chat(project: ProjectId, folders: Vec<PathBuf>, changed: Millis) -> loaf_core::command::ChatLine {
        serde_json::from_value(serde_json::json!({ "id": loaf_core::ids::ChatId::new(), "project": project, "agent": "fake", "title": "", "state": "done", "running": false, "folders": folders, "made": 0, "changed": changed })).unwrap()
    }
    fn with(mut k: Known, chats: Vec<loaf_core::command::ChatLine>) -> Known { k.chats = Arc::new(chats.into_iter().map(|c| (c.id, Arc::new(c))).collect()); k }
    fn looker(files: Duration) -> (Git, Receiver<(ProjectId, Option<GitLine>)>) {
        let (tx, rx) = channel();
        (Git::with(Box::new(move |p, l| { tx.send((p, l)).ok(); }), Pace { most: LONG, rest: Duration::from_millis(1), files }), rx)
    }

    #[test]
    fn git_runs_only_where_the_user_said_yes() {
        let t = copies();
        let (here, other, id, quiet) = (t.path().join("here"), t.path().join("other"), ProjectId::new(), ProjectId::new());
        // A repository can name a program for `git status`: it would leave this file.
        let trap = t.path().join("it ran");
        for f in [&here, &other] {
            fs::write(f.join(".gitattributes"), "* filter=trap\n").unwrap();
            run(f, &["config", "filter.trap.clean", &format!("cat; echo x > '{}'", trap.display().to_string().replace('\\', "/"))]);
            fs::write(f.join("one"), "ONE").unwrap();
        }
        let (mut git, rx) = looker(LONG);
        git.look(&known(&[(id, &here, false, false), (quiet, &other, true, true)]));
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err() && !trap.exists(), "not trusted, or out of the list");
        git.look(&known(&[(id, &here, true, false)]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (id, Some(says(2, 0, 0))));
        assert!(trap.exists(), "the trap doesn't work, so the first half proves nothing");
        git.look(&known(&[(id, &here, false, false)]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (id, None));
    }

    #[test]
    fn it_looks_again_only_when_something_changed() {
        let t = copies();
        let (here, a, b) = (t.path().join("here"), ProjectId::new(), ProjectId::new());
        let projects = known(&[(a, &here, true, false), (b, t.path(), true, false)]);
        let (mut git, rx) = looker(LONG);
        git.look(&with(projects.clone(), vec![chat(a, vec![], 1)]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (a, Some(says(0, 0, 0))));
        fs::write(here.join("new"), "").unwrap();
        git.look(&with(projects.clone(), vec![chat(a, vec![], 1)]));
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err(), "nothing happened in a chat");
        git.look(&with(projects.clone(), vec![chat(a, vec![], 2)]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (a, Some(says(1, 0, 0))));
        // A chat of another project that works here too.
        fs::write(here.join("newer"), "").unwrap();
        git.look(&with(projects, vec![chat(b, vec![here.clone()], 3)]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (a, Some(says(2, 0, 0))));
    }

    #[test]
    fn a_commit_and_a_push_in_a_terminal_are_seen() {
        let t = copies();
        let (here, id) = (t.path().join("here"), ProjectId::new());
        let (mut git, rx) = looker(Duration::from_millis(50));
        git.look(&known(&[(id, &here, true, false)]));
        // What is told in between depends on when it looks.
        let until = |want| while rx.recv_timeout(LONG).expect("not seen") != (id, want) {};
        until(Some(says(0, 0, 0)));
        commit(&here, "two");
        until(Some(says(0, 1, 0)));
        run(&here, &["push", "-q"]);
        until(Some(says(0, 0, 0)));
        fs::rename(here.join(".git"), here.join("away")).unwrap();
        until(None);
    }

    #[test]
    fn a_git_that_hangs_is_given_up() {
        let t = copies();
        let here = t.path().join("here");
        fs::write(here.join(".gitattributes"), "* filter=slow\n").unwrap();
        let (started, late) = (t.path().join("started"), t.path().join("late"));
        let name = |f: &Path| f.display().to_string().replace('\\', "/");
        run(&here, &["config", "filter.slow.clean", &format!("echo x > '{}'; sleep 6; echo x > '{}'", name(&started), name(&late))]);
        fs::write(here.join("one"), "ONE").unwrap();
        let began = Instant::now();
        assert_eq!(read(&here, began + Duration::from_secs(3)).unwrap_err().kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(6), "{:?}", began.elapsed());
        assert!(started.exists(), "nothing hung");
        std::thread::sleep(Duration::from_secs(7));
        assert!(!late.exists(), "what git started went on");
    }
}
