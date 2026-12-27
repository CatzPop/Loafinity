//! Mac and Linux: a Unix socket in `~/.loafinity`, a folder only this user can enter.
//!
//! - Not in a temporary folder: Mac clears old files there and Linux clears `XDG_RUNTIME_DIR` at logout, while a chat may live for weeks.
//! - A socket's path may be only about 104 bytes, so the file is called after a hash of the name.
//! - A killed listener leaves its socket file. Beside it is a file that a listener keeps locked; the system lets go of the lock when the
//!   program ends, however it ends. Whoever has the lock is the only one, and may remove what is left.
//! - A program that forks without starting another one takes a copy of the lock along: it must close it, or the name stays taken.

use crate::{Reader, Writer, check, halves};
use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError},
    io::{self, ErrorKind},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    net::{UnixListener, UnixStream},
    time::{Instant, sleep},
};

/// How long `bind` waits for those who only look whether someone listens. They need an instant, unless they are frozen just then.
const LOOKERS: Duration = Duration::from_secs(5);
/// What a killed listener left is removed when it is older. A young one may be a listener that is just starting.
const OLD: Duration = Duration::from_secs(60 * 60);

fn me() -> u32 { unsafe { libc::geteuid() } }

fn err(kind: ErrorKind, text: impl Into<String>) -> io::Error { io::Error::new(kind, text.into()) }

fn about(path: &Path, e: io::Error) -> io::Error { err(e.kind(), format!("{}: {e}", path.display())) }

fn folder() -> io::Result<PathBuf> {
    // Without a home it isn't known whether someone listens, so this may not be `NotFound`.
    std::env::home_dir().filter(|h| h.is_absolute()).map(|h| h.join(".loafinity")).ok_or_else(|| err(ErrorKind::Unsupported, "this user has no home folder"))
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
    /// Never change it: listeners live on through an update of the app, and the new version must find them. FNV-1a, 128 bits.
    fn of(folder: &Path, name: &str) -> Self {
        let hash = name.bytes().fold(0x6c62272e07bb014262b821756295c58d_u128, |h, b| (h ^ u128::from(b)).wrapping_mul(0x0000000001000000000000000000013b));
        let socket = folder.join(format!("{hash:032x}"));
        Self { lock: socket.with_extension("lock"), socket }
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
        // The lock last: once it is gone from the folder, both files may be someone else's.
        fs::remove_file(&self.files.socket).ok();
        fs::remove_file(&self.files.lock).ok();
        // Closing isn't enough while a program that is just being started has a copy.
        self.lock.unlock().ok();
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
        let path = e.path();
        let old = || e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > OLD));
        if path.extension().is_none_or(|x| x != "lock") || !old() { continue; }
        let Ok(lock) = OpenOptions::new().read(true).write(true).open(&path) else { continue };
        if lock.try_lock().is_ok() && is_at(&lock, &path).unwrap_or(false) { drop(Held { files: Files { socket: path.with_extension(""), lock: path }, lock }); }
    }
}

/// Whether the program at the other end is this user's.
fn is_ours(s: &UnixStream) -> io::Result<bool> { Ok(s.peer_cred()?.uid() == me()) }

pub struct Listener { _held: Held, socket: UnixListener }

impl Listener {
    /// Fails when someone already listens under this name, so there can't be two engines, or a stranger in between.
    pub fn bind(name: &str) -> io::Result<Self> {
        check(name)?;
        let folder = folder()?;
        make_folder(&folder)?;
        let held = Held::take(Files::of(&folder, name))?;
        let path = &held.files.socket;
        match fs::remove_file(path) { Err(e) if e.kind() != ErrorKind::NotFound => return Err(about(path, e)), _ => {} }
        let socket = UnixListener::bind(path).map_err(|e| about(path, e))?;
        sweep(&folder);
        Ok(Self { _held: held, socket })
    }

    /// The next one who connects. May be dropped halfway without losing anyone.
    pub async fn accept(&mut self) -> io::Result<(Reader, Writer)> {
        let (s, _) = self.socket.accept().await?;
        if !is_ours(&s)? { return Err(err(ErrorKind::PermissionDenied, "another user of this computer tried to connect")); }
        Ok(halves(s))
    }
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
        // A Mac says "refused" also when too many wait at the door, and a listener that is just starting has no socket yet. The lock knows.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) && !files.are_held()? => Err(err(ErrorKind::NotFound, "nobody listens under this name")),
        // `WouldBlock`: too many wait, on Linux. `NotConnected`: it hung up before we could ask whose it is.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused | ErrorKind::WouldBlock | ErrorKind::NotConnected) => Err(err(ErrorKind::ResourceBusy, format!("someone listens under this name but lets nobody in: {e}"))),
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
        assert_eq!(Files::of(Path::new("/x"), "").socket, Path::new("/x/6c62272e07bb014262b821756295c58d"));
        assert_eq!(Files::of(Path::new("/x"), "a").socket, Path::new("/x/d228cb696f1a8caf78912b704e4a8964"));
        assert_eq!(Files::of(Path::new("/x"), "a").lock, Path::new("/x/d228cb696f1a8caf78912b704e4a8964.lock"));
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

    /// The name goes from hand to hand while many want it: never two have it, also not when one removes the files as another opens them.
    #[test]
    fn a_name_that_changes_hands_is_never_held_twice() {
        let n = name();
        make_folder(&folder().unwrap()).unwrap();
        let (holders, had) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
        use std::sync::atomic::Ordering::SeqCst;
        std::thread::scope(|s| for _ in 0..8 {
            s.spawn(|| for _ in 0..2000 {
                let Ok(h) = Held::take(files(&n)) else { continue };
                assert_eq!(holders.fetch_add(1, SeqCst), 0);
                had.fetch_add(1, SeqCst);
                std::thread::yield_now();
                holders.fetch_sub(1, SeqCst);
                drop(h);
            });
        });
        assert!(had.into_inner() > 100);
        assert!(!files(&n).lock.exists());
    }

    #[tokio::test]
    async fn old_leftovers_go_and_nothing_else() {
        let (old, young, live) = (leave(&name(), 2 * OLD), leave(&name(), Duration::ZERO), name());
        let _live = Listener::bind(&live).unwrap();
        let live_files = files(&live);
        File::options().write(true).open(&live_files.lock).unwrap().set_modified(SystemTime::now() - 2 * OLD).unwrap();
        let _other = Listener::bind(&name()).unwrap();
        assert!(!old.socket.exists() && !old.lock.exists());
        assert!(young.socket.exists() && young.lock.exists());
        connect(&live, Duration::ZERO).await.unwrap();
        for f in [young.socket, young.lock] { fs::remove_file(f).unwrap(); }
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
