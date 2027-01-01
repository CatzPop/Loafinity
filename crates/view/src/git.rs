//! The git line of a project: how many files changed, and how many commits are to push and to pull.
//!
//! - Git runs only in the folder of a project the user trusts, because a repository can name programs that git runs. That is the one question of
//!   `docs/design.md`; there is no second one for git. A repository that begins above the project counts only when a trusted project holds it all.
//! - It looks when a chat of the project changed, and when a file of the repository itself did, as after a commit or a push in a terminal. A file the
//!   user edits while no chat does anything is seen with the next of these.
//! - It never fetches and never writes: "to pull" is what the last fetch knew.
//! - One thread decides and never touches a disk. Each look has a thread of its own, so a disk that hangs holds up only its own project.
//! - No git, no repository, a failure or a slow disk: no line. Why is only in the log.

use crate::Known;
use loaf_core::ids::ProjectId;
use std::{collections::BTreeMap, ffi::OsString, hash::{DefaultHasher, Hash, Hasher}, io::{self, BufRead, BufReader}, mem::discriminant, path::{Path, PathBuf}, process::{Child, Command, Stdio}, sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel}, time::{Duration, Instant, SystemTime}};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GitLine {
    pub changed: u32,
    /// For a branch that follows none of a server: its commits that are on no branch of a server, if there is any.
    pub to_push: u32,
    pub to_pull: u32,
}

/// Tells the view of a line; `None` takes it away.
pub(crate) type Tell = Box<dyn Fn(ProjectId, Option<GitLine>) + Send>;

/// A project git may run in.
#[derive(Clone, PartialEq)]
struct Want {
    folder: PathBuf,
    /// The highest trusted folder that holds it, or itself: above that the repository may not begin.
    top: PathBuf,
    /// Another number when something happened in one of its chats.
    chats: u64,
}
type Wanted = BTreeMap<ProjectId, Want>;

enum Event { Want(Wanted), Found { id: ProjectId, nr: u64, found: Found }, End }
enum Found { Same, Looked { line: io::Result<GitLine>, marks: Marks } }

pub(crate) struct Git { wanted: Wanted, to: Sender<Event> }

impl Git {
    pub fn new(tell: Tell) -> Self { Self::with(tell, Pace::default()) }
    fn with(tell: Tell, pace: Pace) -> Self {
        let (to, from) = channel();
        let l = Looker { tell, pace, all: BTreeMap::new(), nr: 0, to: to.clone() };
        // Without a thread there are no lines, and all else works.
        if let Err(e) = std::thread::Builder::new().name("git".into()).spawn(move || l.run(&from)) { tracing::warn!("no thread for git: {e}"); }
        Self { wanted: Wanted::new(), to }
    }
    /// Called on the view's thread each time a chat, a project or a setting of the screen changed. It must not wait: git gets a thread of its own.
    pub fn look(&mut self, known: &Known) {
        let wanted = wanted(known);
        if wanted != self.wanted { self.wanted = wanted.clone(); self.to.send(Event::Want(wanted)).ok(); }
    }
}
impl Drop for Git { fn drop(&mut self) { self.to.send(Event::End).ok(); } }

/// Only from what is known: this runs on the view's thread and may not ask a disk.
fn wanted(known: &Known) -> Wanted {
    let trusted: Vec<_> = known.projects.values().filter(|p| p.trusted && p.folder.is_absolute()).map(|p| (p, key(&p.folder))).collect();
    let mut chats: BTreeMap<ProjectId, DefaultHasher> = BTreeMap::new();
    for c in known.chats.values() {
        // It may work in the folder of another project too.
        let more = c.folders.iter().map(|f| key(f)).flat_map(|f| trusted.iter().filter(move |t| t.1 == f).map(|t| t.0.id));
        // Not the time alone: that stands still for a while after the clock was set back.
        for p in std::iter::once(c.project).chain(more) { (c.id, c.changed, discriminant(&c.state)).hash(chats.entry(p).or_default()); }
    }
    trusted.iter().filter(|(p, _)| !p.removed).map(|(p, k)| {
        let top = trusted.iter().filter(|(_, above)| k.starts_with(above)).min_by_key(|(_, above)| above.components().count()).map_or(&p.folder, |t| &t.0.folder);
        (p.id, Want { folder: p.folder.clone(), top: top.clone(), chats: chats.get(&p.id).map_or(0, |h| h.finish()) })
    }).collect()
}

/// Two spellings of one folder give the same one, as in the store. On a Mac only the disk could tell, so there a second spelling may be missed.
fn key(folder: &Path) -> PathBuf { if cfg!(windows) { folder.to_string_lossy().replace('/', "\\").to_lowercase().into() } else { folder.into() } }

#[derive(Clone, Copy)]
struct Pace {
    /// A look that takes longer is given up.
    most: Duration,
    /// Between two looks at a project at least so long, and so many times as long as the last one took.
    rest: Duration,
    times: u32,
    /// So often the files of a repository are asked for their time.
    files: Duration,
    /// After a failure that may pass by itself, and twice as long after each next one.
    again: Duration,
}
impl Default for Pace { fn default() -> Self { Self { most: Duration::from_secs(20), rest: Duration::from_secs(3), times: 10, files: Duration::from_secs(5), again: Duration::from_secs(30) } } }
/// The longest time between two tries.
const HOUR: Duration = Duration::from_secs(3600);
/// So many looks at once. One that hangs doesn't count.
const AT_ONCE: usize = 4;

/// Files of the repository that change with a commit, a push, a fetch or another branch, and what was seen of each.
type Marks = Vec<(PathBuf, Option<(SystemTime, u64)>)>;

struct Project { want: Want, due: bool, not_before: Instant, files_at: Instant, again: Option<Instant>, fails: u32, marks: Marks, told: Option<GitLine>, busy: Option<Busy> }
struct Busy { nr: u64, since: Instant, hangs: bool }

impl Project {
    /// When it is looked at next, if nothing happens before.
    fn next(&self) -> Option<Instant> {
        if self.busy.is_some() { None } else if self.due { Some(self.not_before) } else { self.again.into_iter().chain((!self.marks.is_empty()).then_some(self.files_at)).min() }
    }
}

struct Looker { tell: Tell, pace: Pace, all: BTreeMap<ProjectId, Project>, nr: u64, to: Sender<Event> }

impl Looker {
    fn run(mut self, from: &Receiver<Event>) {
        loop {
            // With nothing to look at it doesn't wake up.
            let got = match self.go() { Some(at) => from.recv_timeout(at.saturating_duration_since(Instant::now())), None => from.recv().map_err(|_| RecvTimeoutError::Disconnected) };
            match got {
                Ok(Event::Want(w)) => self.want(w),
                Ok(Event::Found { id, nr, found }) => self.found(id, nr, found),
                Ok(Event::End) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Starts what is due, and says when to come back.
    fn go(&mut self) -> Option<Instant> {
        let (now, most) = (Instant::now(), self.pace.most + self.pace.most / 4);
        for (id, p) in &mut self.all {
            // Git is given up in time by itself, so the disk hangs.
            if let Some(b) = p.busy.as_mut().filter(|b| !b.hangs && b.since + most <= now) { b.hangs = true; if p.told.take().is_some() { (self.tell)(*id, None); } }
        }
        let mut room = AT_ONCE.saturating_sub(self.all.values().filter(|p| p.busy.as_ref().is_some_and(|b| !b.hangs)).count());
        let mut next: Vec<_> = self.all.iter().filter_map(|(id, p)| Some((p.next()?, *id))).collect();
        next.sort();
        for (_, id) in next.into_iter().take_while(|(at, _)| *at <= now) {
            if room == 0 { break; }
            self.start(id);
            room -= 1;
        }
        // Without room it goes on when one is done.
        let later = if room > 0 { self.all.values().filter_map(Project::next).min() } else { None };
        self.all.values().filter_map(|p| p.busy.as_ref()).filter(|b| !b.hangs).map(|b| b.since + most).chain(later).min()
    }

    fn start(&mut self, id: ProjectId) {
        let Some(p) = self.all.get_mut(&id) else { return };
        let now = Instant::now();
        self.nr += 1;
        let due = std::mem::take(&mut p.due) || p.again.is_some_and(|a| a <= now);
        let (nr, to, want, marks, most) = (self.nr, self.to.clone(), p.want.clone(), p.marks.clone(), self.pace.most);
        match std::thread::Builder::new().name("git look".into()).spawn(move || { to.send(Event::Found { id, nr, found: look(&want, marks, due, now + most) }).ok(); }) {
            Ok(_) => p.busy = Some(Busy { nr, since: now, hangs: false }),
            Err(e) => { tracing::debug!("no thread for a look at git: {e}"); (p.due, p.not_before) = (true, now + self.pace.rest.max(Duration::from_secs(1))); }
        }
    }

    fn found(&mut self, id: ProjectId, nr: u64, found: Found) {
        // Else it is of a project that is gone, or of its folder before.
        let Some((p, b)) = self.all.get_mut(&id).and_then(|p| { let b = p.busy.take_if(|b| b.nr == nr)?; Some((p, b)) }) else { return };
        let (now, rest) = (Instant::now(), b.since.elapsed().min(self.pace.most) * self.pace.times);
        p.files_at = now + self.pace.files.max(rest);
        let Found::Looked { line, marks } = found else { if b.hangs { p.due = true; } return };
        (p.marks, p.not_before, p.again) = (marks, now + self.pace.rest.max(rest), None);
        let line = match line {
            Ok(l) => { p.fails = 0; Some(l) }
            Err(e) => {
                tracing::debug!("no git line for {}: {e}", p.want.folder.display());
                // Those two don't pass by themselves.
                if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::Unsupported) { p.again = Some(now + (self.pace.again * 2u32.pow(p.fails.min(10))).min(HOUR)); p.fails += 1; }
                None
            }
        };
        if p.told != line { p.told = line; (self.tell)(id, line); }
    }

    fn want(&mut self, wanted: Wanted) {
        let gone: Vec<_> = self.all.iter().filter(|(id, p)| wanted.get(id).is_none_or(|w| w.folder != p.want.folder || !p.want.top.starts_with(&w.top))).map(|(id, _)| *id).collect();
        for id in gone { if self.all.remove(&id).is_some_and(|p| p.told.is_some()) { (self.tell)(id, None); } }
        let now = Instant::now();
        for (id, want) in wanted {
            let p = self.all.entry(id).or_insert_with(|| Project { want: want.clone(), due: true, not_before: now, files_at: now, again: None, fails: 0, marks: vec![], told: None, busy: None });
            if p.want != want { (p.want, p.due) = (want, true); }
        }
    }
}

fn mark(file: &Path) -> Option<(SystemTime, u64)> { let m = file.metadata().ok()?; Some((m.modified().ok()?, m.len())) }
fn marked(file: PathBuf) -> (PathBuf, Option<(SystemTime, u64)>) { let m = mark(&file); (file, m) }

/// On a thread of its own. `due`: also when no file of the repository changed.
fn look(want: &Want, marks: Marks, due: bool, until: Instant) -> Found {
    if !due && marks.iter().all(|(f, seen)| mark(f) == *seen) { return Found::Same; }
    // For when it fails before it knows the files: then it looks again when these change once more, not each time.
    let mut marks = marks.into_iter().map(|(f, _)| marked(f)).collect();
    let line = read(&want.folder, &want.top, until, &mut marks);
    Found::Looked { line, marks }
}

/// The `.git` this folder belongs to, when it may be used. By the real folders: a link can lead out of the trusted one.
fn repository(folder: &Path, top: &Path) -> io::Result<PathBuf> {
    let (real, top) = (folder.canonicalize()?, top.canonicalize()?);
    let begins = real.ancestors().find(|a| a.join(".git").exists()).ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no repository"))?;
    if begins == real || begins.starts_with(top) { Ok(begins.join(".git")) } else { Err(io::Error::new(io::ErrorKind::Unsupported, "the repository begins above the project, where the user didn't say yes")) }
}

fn read(folder: &Path, top: &Path, until: Instant, marks: &mut Marks) -> io::Result<GitLine> {
    let dot = repository(folder, top)?;
    let alone = agree(marks, || places(folder, &dot, until))?;
    // Git runs no program for a submodule or a faster look, whatever the repository says. The pathspec: a project may be one folder of a repository.
    let (well, mut line) = git(folder, &["-c", "core.fsmonitor=false", "status", "--porcelain=v2", "--branch", "--ahead-behind", "--ignore-submodules=dirty", "--", "."], until, count)?;
    if !well { return Err(io::Error::other("git status failed")); }
    // With no server at all there is nothing to push to.
    if alone && number(folder, &["for-each-ref", "--count=1", "refs/remotes"], until, |n, _| *n += 1)? > 0 {
        line.to_push = number(folder, &["rev-list", "--count", "HEAD", "--not", "--remotes"], until, |n, l| *n = l.parse().unwrap_or(0))?;
    }
    Ok(line)
}

/// Which files tell of a change follows from what git says, and that may have changed again before the files are looked at: then nothing would ever tell of
/// it. So what git says counts only when all of its files were looked at before it said so.
fn agree(marks: &mut Marks, mut ask: impl FnMut() -> io::Result<(Vec<PathBuf>, bool)>) -> io::Result<bool> {
    let mut seen: BTreeMap<_, _> = marks.iter().cloned().collect();
    loop {
        let (files, alone) = ask()?;
        let whole = files.iter().all(|f| seen.contains_key(f));
        *marks = files.into_iter().map(|f| { let m = *seen.entry(f.clone()).or_insert_with(|| mark(&f)); (f, m) }).collect();
        if whole { return Ok(alone); }
    }
}

/// The files that change with a commit, a push, a fetch or another branch, and whether the branch follows none of a server.
fn places(folder: &Path, dot: &Path, until: Instant) -> io::Result<(Vec<PathBuf>, bool)> {
    // Its own folder, the one it shares with other worktrees, the branch, and what that is pushed to. The last ones aren't always there, and then
    // it ends with an error after the others. This runs no program of the repository.
    let (_, places) = git::<Vec<String>>(folder, &["rev-parse", "--absolute-git-dir", "--git-common-dir", "--symbolic-full-name", "HEAD", "@{upstream}"], until, |all, l| all.push(l.to_string()))?;
    let [own, shared, refs @ ..] = &places[..] else { return Err(io::Error::new(io::ErrorKind::Unsupported, "no repository")) };
    // Git passes over a `.git` that is no repository and looks further up. (A `.git` that is a file names another folder, and git never passes over it.)
    if dot.is_dir() && Path::new(own).canonicalize()? != dot.canonicalize()? { return Err(io::Error::new(io::ErrorKind::Unsupported, "git takes another repository")); }
    let (own, shared) = (Path::new(own), folder.join(shared));
    let refs: Vec<_> = refs.iter().filter(|r| r.starts_with("refs/")).collect();
    // A branch that follows none: it may get pushed all the same.
    let alone = match refs[..] { [branch] => branch.strip_prefix("refs/heads/"), _ => None };
    let servers = alone.and_then(|b| Some(std::fs::read_dir(shared.join("refs/remotes")).ok()?.flatten().map(move |s| s.path().join(b)))).into_iter().flatten();
    let files = ["HEAD", "index", "logs/HEAD", "FETCH_HEAD"].iter().map(|f| own.join(f)).chain(["config", "packed-refs", "reftable/tables.list", "refs/remotes"].iter().map(|f| shared.join(f))).chain(refs.iter().map(|r| shared.join(r))).chain(servers).collect();
    Ok((files, alone.is_some()))
}

/// One that couldn't be read is not a 0.
fn number(folder: &Path, args: &[&str], until: Instant, each: fn(&mut u32, &str)) -> io::Result<u32> {
    let (well, n) = git(folder, args, until, each)?;
    if well { Ok(n) } else { Err(io::Error::other(format!("git {} failed", args[0]))) }
}

fn count(line: &mut GitLine, text: &str) {
    if let Some(ab) = text.strip_prefix("# branch.ab ") {
        let mut n = ab.split(' ').map(|n| n.get(1..).and_then(|n| n.parse().ok()).unwrap_or(0));
        (line.to_push, line.to_pull) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
    } else if text.starts_with(['1', '2', 'u', '?']) { line.changed += 1; }
}

/// Those would send it to another repository, for example when the window was started by a hook.
const ELSEWHERE: [&str; 8] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_COMMON_DIR", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_NAMESPACE", "GIT_PREFIX"];

/// Each line git prints goes to `each`. The `bool`: whether it ended well.
fn git<T: Default + Send + 'static>(folder: &Path, args: &[&str], until: Instant, each: fn(&mut T, &str)) -> io::Result<(bool, T)> {
    let mut c = Command::new(program()?);
    for k in ELSEWHERE { c.env_remove(k); }
    // It asks nothing, fetches nothing, and never holds up the agent's own git with a lock.
    c.env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_LAZY_FETCH", "1").env("GIT_OPTIONAL_LOCKS", "0");
    c.args(args).current_dir(folder);
    apart(&mut c);
    run(c, until, each)
}

/// Runs any program without a window and without an end: at `until` it is over, with all it started. Each line it prints goes to `each`. The `bool`: whether
/// it ended well.
pub fn unseen<T: Default + Send + 'static>(mut c: Command, until: Instant, each: fn(&mut T, &str)) -> io::Result<(bool, T)> {
    // A group of its own, as for git, but also without the terminal this program was started from: a shell would want that, and stands still without it.
    #[cfg(unix)]
    unsafe { std::os::unix::process::CommandExt::pre_exec(&mut c, || if libc::setsid() < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }); }
    #[cfg(windows)]
    apart(&mut c);
    run(c, until, each)
}
fn run<T: Default + Send + 'static>(mut c: Command, until: Instant, each: fn(&mut T, &str)) -> io::Result<(bool, T)> {
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn()?;
    #[cfg(windows)]
    let _all = job(&child);
    let Some(out) = child.stdout.take() else { return Err(io::Error::other("no output")) };
    let (done, all) = channel();
    // Not waited for: a program that it started may hold its output open longer than it lives.
    let reading = std::thread::Builder::new().name("output".into()).spawn(move || {
        let mut t = T::default();
        for l in BufReader::new(out).split(b'\n') {
            let Ok(mut l) = l else { return };
            if l.last() == Some(&b'\r') { l.pop(); }
            each(&mut t, &String::from_utf8_lossy(&l));
        }
        done.send(t).ok();
    });
    let got = reading.and_then(|_| all.recv_timeout(until.saturating_duration_since(Instant::now())).map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "it takes too long")));
    let ended = got.and_then(|t| loop {
        if let Some(s) = child.try_wait()? { return Ok((s.success(), t)); }
        if Instant::now() >= until { return Err(io::Error::new(io::ErrorKind::TimedOut, "it doesn't end")); }
        std::thread::sleep(Duration::from_millis(2));
    });
    if ended.is_err() { kill(child); }
    ended
}

fn program() -> io::Result<OsString> {
    // Without Apple's developer tools `git` is there but only opens a window that offers to install them.
    #[cfg(target_os = "macos")]
    {
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        // Only a yes is kept: they may be installed later.
        static THERE: AtomicBool = AtomicBool::new(false);
        let found = std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join("git")).find(|g| g.is_file()));
        if !THERE.load(Relaxed) && found.is_none_or(|g| g == Path::new("/usr/bin/git")) && !Command::new("/usr/bin/xcode-select").arg("-p").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?.success() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "the developer tools aren't installed"));
        }
        THERE.store(true, Relaxed);
    }
    Ok("git".into())
}

/// Without a window.
#[cfg(windows)]
fn apart(c: &mut Command) { std::os::windows::process::CommandExt::creation_flags(c, 0x0800_0000); }
/// Ends it and all it started when this is dropped. `None` (it was over already, or Windows refuses): then only the program itself is ended.
#[cfg(windows)]
fn job(child: &Child) -> Option<std::os::windows::io::OwnedHandle> {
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
        (set != 0 && AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) != 0).then_some(job)
    }
}
/// In a group of its own, so that all of it can be ended.
#[cfg(unix)]
fn apart(c: &mut Command) { std::os::unix::process::CommandExt::process_group(c, 0); }

/// It isn't waited for here: a program that hangs on a disk ends only when the disk answers.
fn kill(mut child: Child) {
    // SAFETY: only a number goes in. The group is ours: it wasn't waited for with success, so its number isn't given to another.
    #[cfg(unix)]
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
    child.kill().ok();
    // Without a thread it isn't waited for, and stays in the system's list until this program ends.
    std::thread::Builder::new().spawn(move || child.wait()).ok();
}

#[cfg(test)]
mod tests {
    use super::*;
    use loaf_core::Millis;
    use std::{fs, sync::Arc};
    use tempfile::TempDir;

    const LONG: Duration = Duration::from_secs(60);

    /// Git of the test itself, without the settings of whoever runs it.
    fn run(folder: &Path, args: &[&str]) {
        let mut c = Command::new("git");
        apart(&mut c);
        for k in ELSEWHERE { c.env_remove(k); }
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
    fn line(folder: &Path) -> io::Result<GitLine> { line_in(folder, folder) }
    fn line_in(folder: &Path, top: &Path) -> io::Result<GitLine> { read(folder, top, Instant::now() + LONG, &mut vec![]) }
    /// The name of a file for the shell that git runs programs with.
    fn name(f: &Path) -> String { f.display().to_string().replace('\\', "/") }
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
        assert_eq!(line_in(&here.join("part of it"), &here).unwrap(), says(1, 2, 1), "a project that is a part of a repository");
        assert!(line(&here.join("part of it")).is_err(), "nobody said yes to all of it");
        run(&here, &["checkout", "-q", "--detach"]);
        assert_eq!(line(&here).unwrap(), says(3, 0, 0));
    }

    #[test]
    fn a_branch_that_follows_none_counts_what_no_server_has() {
        let t = copies();
        let here = t.path().join("here");
        run(&here, &["checkout", "-q", "-b", "side"]);
        assert_eq!(line(&here).unwrap(), says(0, 0, 0));
        commit(&here, "two");
        commit(&here, "three");
        assert_eq!(line(&here).unwrap(), says(0, 2, 0));
        run(&here, &["remote", "remove", "origin"]);
        assert_eq!(line(&here).unwrap(), says(0, 0, 0), "nowhere to push to");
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
        (Git::with(Box::new(move |p, l| { tx.send((p, l)).ok(); }), Pace { most: LONG, rest: Duration::from_millis(1), times: 0, files, again: LONG }), rx)
    }

    #[test]
    fn git_runs_only_where_the_user_said_yes() {
        let t = copies();
        let (here, other, id, quiet) = (t.path().join("here"), t.path().join("other"), ProjectId::new(), ProjectId::new());
        // A repository can name a program for `git status`: it would leave this file.
        let trap = t.path().join("it ran");
        for f in [&here, &other] {
            fs::write(f.join(".gitattributes"), "* filter=trap\n").unwrap();
            run(f, &["config", "filter.trap.clean", &format!("cat; echo x > '{}'", name(&trap))]);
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
    fn a_repository_the_user_said_nothing_about_is_not_used_by_a_trick() {
        let t = copies();
        let (here, trusted) = (t.path().join("here"), t.path().join("trusted"));
        let sub = here.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::create_dir(&trusted).unwrap();
        // A link in a trusted folder that leads out of it.
        let link = trusted.join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&sub, &link).unwrap();
        #[cfg(windows)]
        assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).args([&link, &sub]).stdin(Stdio::null()).output().unwrap().status.success());
        assert!(link.is_dir() && line_in(&link, &trusted).is_err());
        // One that is no repository, which git passes over.
        fs::create_dir(sub.join(".git")).unwrap();
        assert!(line(&sub).is_err());
        fs::remove_dir(sub.join(".git")).unwrap();
        // One that says its files are in the trusted folder.
        run(&here, &["config", "core.worktree", "../sub"]);
        assert!(line(&sub).is_err());
        assert!(line_in(&sub, &here).is_ok(), "the trick doesn't work, so the line before proves nothing");
    }

    #[test]
    fn it_looks_again_only_when_something_changed() {
        let t = copies();
        let (here, a, b) = (t.path().join("here"), ProjectId::new(), ProjectId::new());
        let projects = known(&[(a, &here, true, false), (b, t.path(), true, false)]);
        let (mut git, rx) = looker(LONG);
        let mut one = chat(a, vec![], 1);
        git.look(&with(projects.clone(), vec![one.clone()]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (a, Some(says(0, 0, 0))));
        fs::write(here.join("new"), "").unwrap();
        git.look(&with(projects.clone(), vec![one.clone(), chat(b, vec![], 1)]));
        assert!(rx.recv_timeout(Duration::from_millis(1500)).is_err(), "nothing happened in a chat that works here");
        one.changed = 2;
        git.look(&with(projects.clone(), vec![one.clone()]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (a, Some(says(1, 0, 0))));
        // A chat of another project that works here too.
        fs::write(here.join("newer"), "").unwrap();
        git.look(&with(projects, vec![one, chat(b, vec![here.clone()], 3)]));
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
        // One that is only here, pushed to a server that is new, pushed without following, and then told to follow one that is behind.
        run(&here, &["checkout", "-q", "-b", "side"]);
        commit(&here, "three");
        until(Some(says(0, 1, 0)));
        run(t.path(), &["init", "-q", "--bare", "new"]);
        run(&here, &["remote", "add", "new", "../new"]);
        run(&here, &["push", "-q", "new", "side"]);
        until(Some(says(0, 0, 0)));
        commit(&here, "four");
        until(Some(says(0, 1, 0)));
        run(&here, &["push", "-q", "origin", "side"]);
        until(Some(says(0, 0, 0)));
        run(&here, &["branch", "-q", "--set-upstream-to=origin/main"]);
        until(Some(says(0, 2, 0)));
        fs::rename(here.join(".git"), here.join("away")).unwrap();
        until(None);
    }

    /// The branch begins to follow one of a server just after git was asked which it follows. That was missed for good: "not seen" (once, on a busy PC).
    #[test]
    fn a_change_while_it_looks_is_seen_too() {
        let t = copies();
        let here = t.path().join("here");
        run(&here, &["checkout", "-q", "-b", "side"]);
        let (dot, mut marks, mut asked) = (repository(&here, &here).unwrap(), vec![], 0);
        let alone = agree(&mut marks, || {
            let said = places(&here, &dot, Instant::now() + LONG)?;
            assert!(said.1 || asked > 0);
            if asked == 0 { run(&here, &["branch", "-q", "--set-upstream-to=origin/main"]); }
            asked += 1;
            Ok(said)
        }).unwrap();
        assert!(!alone && marks.iter().all(|(f, seen)| mark(f) == *seen));
        // The next time the files are known, and git is asked once.
        asked = 0;
        agree(&mut marks, || { asked += 1; places(&here, &dot, Instant::now() + LONG) }).unwrap();
        assert_eq!(asked, 1);
    }

    #[test]
    fn a_git_that_hangs_is_given_up() {
        let t = copies();
        let here = t.path().join("here");
        fs::write(here.join(".gitattributes"), "* filter=slow\n").unwrap();
        let (started, late) = (t.path().join("started"), t.path().join("late"));
        fs::write(here.join("one"), "ONE").unwrap();
        // On a busy PC git may take longer than that to get so far that it hangs: then with more time.
        for most in [3, 6, 12, 24] {
            let over = Duration::from_secs(most + 2);
            run(&here, &["config", "filter.slow.clean", &format!("echo x > '{}'; sleep {}; echo x > '{}'", name(&started), most + 2, name(&late))]);
            let began = Instant::now();
            assert_eq!(read(&here, &here, began + Duration::from_secs(most), &mut vec![]).unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert!(began.elapsed() < over, "{:?}", began.elapsed());
            if !started.exists() { continue; }
            std::thread::sleep(over);
            assert!(!late.exists(), "what git started went on");
            return;
        }
        panic!("nothing hung");
    }

    #[test]
    fn one_that_hangs_holds_up_no_other_and_is_tried_again() {
        let t = copies();
        let (here, other, a, b) = (t.path().join("here"), t.path().join("other"), ProjectId::new(), ProjectId::new());
        fs::write(here.join(".gitattributes"), "* filter=slow\n").unwrap();
        let once = name(&t.path().join("once"));
        run(&here, &["config", "filter.slow.clean", &format!("if [ ! -e '{once}' ]; then echo x > '{once}'; sleep 30; fi; cat")]);
        fs::write(here.join("one"), "ONE").unwrap();
        let (tx, rx) = channel();
        let mut git = Git::with(Box::new(move |p, l| { tx.send((p, l)).ok(); }), Pace { most: Duration::from_secs(4), rest: Duration::from_millis(1), times: 0, files: LONG, again: Duration::from_millis(100) });
        git.look(&known(&[(a, &here, true, false), (b, &other, true, false)]));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (b, Some(says(0, 0, 0))));
        assert_eq!(rx.recv_timeout(LONG).unwrap(), (a, Some(says(2, 0, 0))));
    }

    #[test]
    fn what_is_wanted_follows_from_projects_and_chats() {
        let root = if cfg!(windows) { Path::new("C:\\Work") } else { Path::new("/Work") };
        let (all, shop, part, a, b, c) = (root.join("All"), root.join("Shop"), root.join("All/x/Part"), ProjectId::new(), ProjectId::new(), ProjectId::new());
        let k = known(&[(a, &all, true, true), (b, &shop, true, false), (c, &part, true, false)]);
        let quiet = wanted(&k);
        assert_eq!(quiet.iter().map(|(id, w)| (*id, &w.top)).collect::<BTreeMap<_, _>>(), [(b, &shop), (c, &all)].into());
        assert_eq!(wanted(&known(&[(a, &all, false, false), (c, &part, true, false)]))[&c].top, part, "the one above isn't trusted");
        // Windows doesn't tell capitals apart.
        let shop = if cfg!(windows) { PathBuf::from("c:/work/shop") } else { shop };
        let mut one = chat(a, vec![shop], 5);
        let before = wanted(&with(k.clone(), vec![one.clone()]));
        assert!(before[&b] != quiet[&b] && before[&c] == quiet[&c]);
        // The clock was set back: its time stands still.
        one.state = loaf_core::status::ChatState::Working;
        assert!(wanted(&with(k, vec![one]))[&b] != before[&b]);
    }
}
