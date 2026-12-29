//! Mac and Linux: a Unix socket in `~/.loafinity`, a folder only this user can enter.
//!
//! - Not in a temporary folder: Mac clears old files there and Linux clears `XDG_RUNTIME_DIR` at logout, while a chat may live for weeks.
//! - A socket's path may be only about 104 bytes, so the file is called after a hash of the name.
//! - A killed listener leaves its socket file. Beside it is a file that a listener keeps locked; the system lets go of the lock when the
//!   program ends, however it ends. Whoever has the lock is the only one, and may remove what is left.
//! - A program that forks without starting another one takes a copy of the lock along: it must close it, or the name stays taken.
//! - A Mac can't make a connection that is closed to new programs from its first instant. One that is started by another thread just then
//!   gets a copy, and then the other side doesn't see this one end. Who starts programs that live longer must close all but their own files.

use crate::{Reader, Writer, check, halves};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError},
    io::{self, ErrorKind},
    os::unix::{ffi::OsStrExt, fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt}},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    time::{Instant, Interval, MissedTickBehavior, interval, sleep},
};

/// How long `bind` waits for those who only look whether someone listens. They need an instant, unless they are frozen just then.
const LOOKERS: Duration = Duration::from_secs(5);
/// What a killed listener left is removed when it is older. A young one may be a listener that is just starting.
const OLD: Duration = Duration::from_secs(60 * 60);
/// How often a listener looks whether its files are still there.
const LOOK: Duration = if cfg!(test) { Duration::from_millis(50) } else { Duration::from_secs(10) };

fn me() -> u32 { unsafe { libc::geteuid() } }

fn err(kind: ErrorKind, text: impl Into<String>) -> io::Error { io::Error::new(kind, text.into()) }

fn about(path: &Path, e: io::Error) -> io::Error { err(e.kind(), format!("{}: {e}", path.display())) }

/// The same for all programs of this user, whatever `HOME` says in one of them: else a listener that is there would not be found.
fn folder() -> io::Result<PathBuf> {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    if let Some(f) = FOLDER.get() { return Ok(f.clone()); }
    // Only a user the system has no entry for, as in some containers, is asked for `HOME`.
    let home = match home_of(me())? { Some(h) => Some(h), None => std::env::home_dir() };
    // Without a home it isn't known whether someone listens, so this may not be `NotFound`.
    let home = home.filter(|h| h.is_absolute()).ok_or_else(|| err(ErrorKind::Unsupported, "this user has no home folder"))?;
    Ok(FOLDER.get_or_init(|| home.join(".loafinity")).clone())
}

/// The home folder in the system's list of users. `None`: it isn't in there.
fn home_of(user: u32) -> io::Result<Option<PathBuf>> {
    let mut room = vec![0; 1 << 10];
    loop {
        let (mut entry, mut found) = (std::mem::MaybeUninit::<libc::passwd>::uninit(), std::ptr::null_mut());
        // SAFETY: `room` is as long as it says, and `found` leads to `entry` or nowhere. The text lies in `room`.
        match unsafe { libc::getpwuid_r(user, entry.as_mut_ptr(), room.as_mut_ptr(), room.len(), &mut found) } {
            0 if found.is_null() => return Ok(None),
            // Other ways to say the same.
            libc::ENOENT | libc::ESRCH => return Ok(None),
            0 => return Ok(Some(PathBuf::from(std::ffi::OsStr::from_bytes(unsafe { std::ffi::CStr::from_ptr((*found).pw_dir) }.to_bytes())))),
            libc::ERANGE if room.len() < 1 << 20 => room.resize(room.len() * 4, 0),
            libc::EINTR => {}
            e => return Err(err(ErrorKind::Other, format!("the system doesn't say where this user's home folder is: {}", io::Error::from_raw_os_error(e)))),
        }
    }
}

/// The folder is there, and it is this user's.
fn is_our_folder(folder: &Path) -> io::Result<fs::Metadata> {
    let m = fs::symlink_metadata(folder).map_err(|e| about(folder, e))?;
    if !m.is_dir() { return Err(err(ErrorKind::NotADirectory, format!("{} is not a folder", folder.display()))); }
    if m.uid() != me() { return Err(err(ErrorKind::PermissionDenied, format!("{} belongs to another user", folder.display()))); }
    Ok(m)
}

/// Makes the folder if needed, and closes it to everyone else.
fn make_folder(folder: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(folder) { Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(about(folder, e)), _ => {} }
    if is_our_folder(folder)?.mode() & 0o077 != 0 { fs::set_permissions(folder, Permissions::from_mode(0o700)).map_err(|e| about(folder, e))?; }
    Ok(())
}

/// The files of one name.
struct Files { socket: PathBuf, lock: PathBuf }

impl Files {
    /// Never change it: listeners live on through an update of the app, and the new version must find them. FNV-1a of 128 bits, folded
    /// into 80: short, to leave room for a long home folder, and still never the same for two names.
    fn of(folder: &Path, name: &str) -> Self {
        let hash = name.bytes().fold(0x6c62272e07bb014262b821756295c58d_u128, |h, b| (h ^ u128::from(b)).wrapping_mul(0x0000000001000000000000000000013b));
        let socket = folder.join(format!("{:020x}", (hash ^ (hash >> 80)) & ((1 << 80) - 1)));
        Self { lock: socket.with_extension("lock"), socket }
    }

    /// Those of a lock file that `of` named. Nobody says that nothing else is ever put in the folder.
    fn of_lock(lock: PathBuf) -> Option<Self> {
        let name = lock.file_name()?.to_str()?.strip_suffix(".lock")?;
        let ours = name.len() == 20 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        ours.then(|| Self { socket: lock.with_extension(""), lock })
    }

    /// Whether someone has the lock. It is only looked at, with a lock that others can have at the same time.
    fn are_held(&self) -> io::Result<bool> {
        match File::open(&self.lock) {
            Ok(f) => match f.try_lock_shared() { Ok(()) => Ok(false), Err(TryLockError::WouldBlock) => Ok(true), Err(TryLockError::Error(e)) => Err(about(&self.lock, e)) },
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(about(&self.lock, e)),
        }
    }
}

/// A name that is ours alone until this is dropped. Only who has this removes a file of that name, so nobody loses one that is in use.
struct Held { files: Files, lock: File }

impl Held {
    fn take(files: Files) -> io::Result<Self> {
        let until = Instant::now() + LOOKERS;
        loop {
            let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(&files.lock).map_err(|e| about(&files.lock, e))?;
            match lock.try_lock() {
                Ok(()) if is_at(&lock, &files.lock)? => return Ok(Self { files, lock }),
                // The one before removed the file after we opened it. A lock on it is worth nothing: the next one makes a new file.
                Ok(()) => continue,
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(e)) => return Err(about(&files.lock, e)),
            }
            match lock.try_lock_shared() {
                // Held only by someone who looks.
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Err(err(ErrorKind::AddrInUse, "someone already listens under this name")),
                Err(TryLockError::Error(e)) => return Err(about(&files.lock, e)),
            }
            drop(lock);
            if Instant::now() > until { return Err(err(ErrorKind::ResourceBusy, format!("{} stays locked", files.lock.display()))); }
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // They are someone else's when somebody emptied the folder and another listener came.
        if is_at(&self.lock, &self.files.lock).unwrap_or(false) {
            // The lock last: once it is gone from the folder, both may be someone else's.
            remove_socket(&self.files.socket).ok();
            fs::remove_file(&self.files.lock).ok();
        }
        // Closing isn't enough while a program that is just being started has a copy.
        self.lock.unlock().ok();
    }
}

/// Only a socket: anything else there was not made by us.
fn remove_socket(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_socket() => fs::remove_file(path).map_err(|e| about(path, e)),
        Ok(_) => Err(err(ErrorKind::AlreadyExists, format!("{} is not a socket", path.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(about(path, e)),
    }
}

/// Whether `file` is what `path` leads to now.
fn is_at(file: &File, path: &Path) -> io::Result<bool> {
    let ours = file.metadata()?;
    match fs::symlink_metadata(path) {
        Ok(m) => Ok((m.dev(), m.ino()) == (ours.dev(), ours.ino())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(about(path, e)),
    }
}

/// Removes what killed listeners left. Every chat has a name of its own, so nobody else would ever come across it.
fn sweep(folder: &Path) {
    for e in fs::read_dir(folder).into_iter().flatten().flatten() {
        let Some(files) = Files::of_lock(e.path()) else { continue };
        if !e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > OLD)) { continue; }
        let Ok(lock) = OpenOptions::new().read(true).write(true).open(&files.lock) else { continue };
        if lock.try_lock().is_ok() { drop(Held { files, lock }); }
    }
}

/// Whether the program at the other end is this user's.
fn is_ours(s: &UnixStream) -> io::Result<bool> { Ok(s.peer_cred()?.uid() == me()) }

pub struct Listener { name: String, held: Held, socket: UnixListener, look: Interval }

impl Listener {
    /// Fails when someone already listens under this name, so there can't be two engines, or a stranger in between.
    pub fn bind(name: &str) -> io::Result<Self> {
        check(name)?;
        let folder = folder()?;
        make_folder(&folder)?;
        let held = Held::take(Files::of(&folder, name))?;
        let socket = open(&held)?;
        sweep(&folder);
        let mut look = interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Delay);
        Ok(Self { name: name.into(), held, socket, look })
    }

    /// Somebody may have emptied the folder while a chat goes on for weeks. Without its files a listener is taken for gone, so it makes them again.
    fn repair(&mut self) -> io::Result<()> {
        if !is_at(&self.held.lock, &self.held.files.lock)? {
            let folder = folder()?;
            make_folder(&folder)?;
            // Fails when another one has the name by now.
            let held = Held::take(Files::of(&folder, &self.name))?;
            self.socket = open(&held)?;
            self.held = held;
        } else if !self.held.files.socket.try_exists()? {
            self.socket = open(&self.held)?;
        }
        Ok(())
    }

    /// The next one who connects. May be dropped halfway without losing anyone.
    pub async fn accept(&mut self) -> io::Result<(Reader, Writer)> {
        let (s, _) = loop {
            tokio::select! {
                biased;
                s = self.socket.accept() => break s?,
                // What fails now is tried again at the next look.
                _ = self.look.tick() => { self.repair().ok(); }
            }
        };
        if !is_ours(&s)? { return Err(err(ErrorKind::PermissionDenied, "another user of this computer tried to connect")); }
        Ok(halves(s))
    }
}

/// Opens the door of a name we have. What is still there was left by a killed one: nobody else can listen on it.
fn open(held: &Held) -> io::Result<UnixListener> {
    let path = &held.files.socket;
    remove_socket(path)?;
    UnixListener::bind(path).map_err(|e| about(path, e))
}

/// Connects, and waits up to `patience` for someone to listen. `NotFound` means that nobody does; every other error leaves that open.
pub async fn connect(name: &str, patience: Duration) -> io::Result<(Reader, Writer)> {
    check(name)?;
    let folder = folder()?;
    let files = Files::of(&folder, name);
    let end = Instant::now() + patience;
    loop {
        match try_connect(&folder, &files).await {
            Ok(s) => return Ok(halves(s)),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ResourceBusy) && Instant::now() < end => sleep(Duration::from_millis(15)).await,
            Err(e) => return Err(e),
        }
    }
}

async fn try_connect(folder: &Path, files: &Files) -> io::Result<UnixStream> {
    is_our_folder(folder)?;
    let tried = match UnixStream::connect(&files.socket).await { Ok(s) => is_ours(&s).map(|ours| (s, ours)), Err(e) => Err(e) };
    match tried {
        Ok((s, true)) => Ok(s),
        Ok(_) => Err(err(ErrorKind::PermissionDenied, "another user of this computer listens under this name")),
        // A Mac says "refused" also when too many wait at the door, and a listener that is just starting has no socket yet. `ConnectionReset`: it ended
        // with us at the door. The lock knows.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset) && !files.are_held()? => Err(err(ErrorKind::NotFound, "nobody listens under this name")),
        // `WouldBlock`: too many wait, on Linux. `NotConnected`: it hung up before we could ask whose it is.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::WouldBlock | ErrorKind::NotConnected) => Err(err(ErrorKind::ResourceBusy, format!("someone listens under this name but lets nobody in: {e}"))),
        Err(e) => Err(about(&files.socket, e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::fd::AsRawFd, sync::Barrier, time::SystemTime};

    fn name() -> String { format!("loaf-test-{}", uuid::Uuid::new_v4()) }
    fn files(name: &str) -> Files { Files::of(&folder().unwrap(), name) }

    /// What a killed listener leaves: a socket nobody listens on, and a lock nobody holds.
    fn leave(name: &str, age: Duration) -> Files {
        let f = files(name);
        make_folder(&folder().unwrap()).unwrap();
        drop(std::os::unix::net::UnixListener::bind(&f.socket).unwrap());
        File::create(&f.lock).unwrap().set_modified(SystemTime::now() - age).unwrap();
        f
    }

    #[test]
    fn a_name_always_gets_the_same_file() {
        // Known answers for FNV-1a.
        // From the known answers of FNV-1a for these two.
        assert_eq!(Files::of(Path::new("/x"), "").socket, Path::new("/x/014262b84d1745bbc236"));
        assert_eq!(Files::of(Path::new("/x"), "a").socket, Path::new("/x/8caf7891f9588523e67e"));
        assert_eq!(Files::of(Path::new("/x"), "a").lock, Path::new("/x/8caf7891f9588523e67e.lock"));
    }

    #[tokio::test]
    async fn the_longest_name_fits_and_nothing_stays() {
        let n = "n".repeat(200 - 36) + &uuid::Uuid::new_v4().to_string();
        let l = Listener::bind(&n).unwrap();
        let f = files(&n);
        assert!(f.socket.exists() && f.lock.exists());
        drop(l);
        assert!(!f.socket.exists() && !f.lock.exists());
    }

    /// Many start at once over what a killed one left: one gets the name, and can be reached.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_at_once_over_a_leftover_is_one() {
        for _ in 0..200 {
            let n = name();
            leave(&n, Duration::ZERO);
            let (start, here) = (Barrier::new(9), tokio::runtime::Handle::current());
            let all: Vec<_> = std::thread::scope(|s| {
                let bind = || { let _in = here.enter(); start.wait(); Listener::bind(&n) };
                let all: Vec<_> = (0..8).map(|_| s.spawn(bind)).collect();
                // One that looks all the while keeps nobody out.
                s.spawn(|| { start.wait(); for _ in 0..50 { files(&n).are_held().unwrap(); } });
                all.into_iter().map(|t| t.join().unwrap()).collect()
            });
            assert!(all.iter().filter_map(|l| l.as_ref().err()).all(|e| e.kind() == ErrorKind::AddrInUse), "{:?}", all.iter().filter_map(|l| l.as_ref().err()).collect::<Vec<_>>());
            assert_eq!(all.iter().filter(|l| l.is_ok()).count(), 1);
            connect(&n, Duration::ZERO).await.unwrap();
        }
    }

    /// An engine that is killed with someone at its door is gone, as any other: whoever connects waits for the next one, and doesn't give up.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_listener_that_goes_while_one_connects_is_only_gone() {
        let n = name();
        let over = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let all: Vec<_> = (0..4).map(|_| { let (n, over) = (n.clone(), over.clone()); tokio::spawn(async move {
            let (mut inside, mut other) = (0, vec![]);
            while !over.load(std::sync::atomic::Ordering::SeqCst) {
                match connect(&n, Duration::ZERO).await { Ok(_) => inside += 1, Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ResourceBusy) => {} Err(e) => other.push(e.to_string()) }
            }
            (inside, other)
        }) }).collect();
        for _ in 0..3000 { drop(Listener::bind(&n).unwrap()); tokio::task::yield_now().await; }
        over.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut inside = 0;
        for t in all { let (i, other) = t.await.unwrap(); inside += i; assert!(other.is_empty(), "{} times, first: {}", other.len(), other[0]); }
        assert!(inside > 0, "nobody was ever at the door");
    }

    /// The name goes from hand to hand while many want it: never two have it, also not when one removes the files as another opens them.
    #[test]
    fn a_name_that_changes_hands_is_never_held_twice() {
        let n = name();
        make_folder(&folder().unwrap()).unwrap();
        let (holders, had) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
        use std::sync::atomic::Ordering::SeqCst;
        // Not so many tries: on a busy PC all of them can fall in the time that one has it.
        let began = Instant::now();
        std::thread::scope(|s| for _ in 0..8 {
            s.spawn(|| while had.load(SeqCst) < 1000 && began.elapsed() < Duration::from_secs(60) {
                let Ok(h) = Held::take(files(&n)) else { std::thread::yield_now(); continue };
                assert_eq!(holders.fetch_add(1, SeqCst), 0);
                had.fetch_add(1, SeqCst);
                std::thread::yield_now();
                holders.fetch_sub(1, SeqCst);
                drop(h);
            });
        });
        assert!(had.into_inner() >= 1000);
        assert!(!files(&n).lock.exists());
    }

    #[tokio::test]
    async fn old_leftovers_go_and_nothing_else() {
        let (old, young, live) = (leave(&name(), 2 * OLD), leave(&name(), Duration::ZERO), name());
        let _live = Listener::bind(&live).unwrap();
        let live_files = files(&live);
        File::options().write(true).open(&live_files.lock).unwrap().set_modified(SystemTime::now() - 2 * OLD).unwrap();
        // Such as the history, when somebody keeps it in this folder; and a file that only looks like a socket of ours.
        let strange = ["db", "db.lock"].map(|end| folder().unwrap().join(format!("{}.{end}", name())));
        let odd = files(&name());
        for f in strange.iter().chain([&odd.socket, &odd.lock]) { File::create(f).unwrap().set_modified(SystemTime::now() - 2 * OLD).unwrap(); }
        let _other = Listener::bind(&name()).unwrap();
        assert!(strange.iter().all(|f| f.exists()) && odd.socket.exists());
        for f in strange.iter().chain([&odd.socket]) { fs::remove_file(f).unwrap(); }
        assert!(!old.socket.exists() && !old.lock.exists());
        assert!(young.socket.exists() && young.lock.exists());
        connect(&live, Duration::ZERO).await.unwrap();
        for f in [young.socket, young.lock] { fs::remove_file(f).unwrap(); }
    }

    #[tokio::test]
    async fn a_listener_makes_its_files_again() {
        let n = name();
        let mut l = Listener::bind(&n).unwrap();
        let f = files(&n);
        for lost in [vec![&f.socket], vec![&f.lock], vec![&f.socket, &f.lock]] {
            for l in lost { fs::remove_file(l).unwrap(); }
            let (a, b) = tokio::join!(l.accept(), async { while !(f.socket.exists() && f.lock.exists()) { sleep(Duration::from_millis(5)).await; } connect(&n, Duration::from_secs(5)).await });
            a.unwrap().1.send(&1).await.unwrap();
            assert_eq!(b.unwrap().0.next::<i32>().await.unwrap(), Some(1));
            assert_eq!(Listener::bind(&n).err().unwrap().kind(), ErrorKind::AddrInUse);
        }
    }

    /// Its files were removed and another one took the name: that one stays reachable.
    #[tokio::test]
    async fn one_that_lost_its_name_leaves_the_next_alone() {
        let n = name();
        let mut old = Listener::bind(&n).unwrap();
        for f in [files(&n).socket, files(&n).lock] { fs::remove_file(f).unwrap(); }
        let _new = Listener::bind(&n).unwrap();
        assert!(tokio::time::timeout(4 * LOOK, old.accept()).await.is_err());
        drop(old);
        connect(&n, Duration::ZERO).await.unwrap();
        assert!(Listener::bind(&n).is_err());
    }

    #[test]
    fn the_home_folder_is_the_systems_answer() {
        assert!(home_of(me()).unwrap().unwrap().is_dir());
        assert_eq!(home_of(3_999_999_999).unwrap(), None);
    }

    /// The engine takes `NotFound` for a keeper that is gone. One that lets nobody in is not gone.
    #[tokio::test]
    async fn a_full_doorway_is_not_nobody() {
        let n = name();
        let l = Listener::bind(&n).unwrap();
        assert_eq!(unsafe { libc::listen(l.socket.as_raw_fd(), 1) }, 0);
        let mut waiting = Vec::new();
        let e = loop {
            assert!(waiting.len() < 100, "the door never fills up");
            match connect(&n, Duration::ZERO).await { Ok(c) => waiting.push(c), Err(e) => break e }
        };
        assert_eq!(e.kind(), ErrorKind::ResourceBusy, "{e}");
        fs::remove_file(files(&n).socket).unwrap();
        assert_eq!(connect(&n, Duration::ZERO).await.err().unwrap().kind(), ErrorKind::ResourceBusy);
    }

    #[test]
    fn the_folder_is_closed_to_others() {
        let dir = std::env::temp_dir().join(name());
        make_folder(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        make_folder(&dir).unwrap();
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        let link = dir.join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert_eq!(make_folder(&link).unwrap_err().kind(), ErrorKind::NotADirectory);
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Something of the system's own stands in for a stranger. Not as root, who is the system.
    #[tokio::test]
    async fn a_stranger_is_noticed() {
        assert_ne!(me(), 0, "run the tests as a normal user");
        assert_eq!(make_folder(Path::new("/usr")).unwrap_err().kind(), ErrorKind::PermissionDenied);
        let theirs = ["/run/dbus/system_bus_socket", "/var/run/mDNSResponder"].into_iter().find(|p| Path::new(p).exists()).expect("no socket of the system's own");
        assert!(!is_ours(&UnixStream::connect(theirs).await.unwrap()).unwrap());
        let (a, _b) = UnixStream::pair().unwrap();
        assert!(is_ours(&a).unwrap());
    }
}
