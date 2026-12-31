//! Opening: look first, change later. Nothing is written to a file before it is known to be ours, whole, and not newer than this app.

use crate::{Error, Result, Store, line};
use rusqlite::{Connection, ErrorCode, OpenFlags, Transaction, TransactionBehavior, backup::Backup, config::DbConfig};
use std::{cell::Cell, ffi::OsString, fs::{self, File, OpenOptions, TryLockError}, io::{self, Read}, path::{Path, PathBuf}, time::{Duration, Instant}};

/// Brings the tables from one version to the next.
pub(crate) type Step = fn(&Connection) -> Result<()>;

/// Step 0 makes version 1, step 1 makes version 2 of it, and so on. Only ever add to the end. Also add a (maybe empty) step when a type of
/// `loaf-core` changes so that an older app can't read what a newer one saved: the number is what makes the older app refuse the file.
pub(crate) const STEPS: &[Step] = &[|c| Ok(c.execute_batch(include_str!("schema.sql"))?), |c| Ok(c.execute_batch(TWO)?), |c| Ok(c.execute_batch(THREE)?)];

/// `end_seq`: the last event that ended something the user may want to know of. `seen_seq`: the user has seen all up to here. `paused`: 1 = messages are held,
/// 2 = and a turn was stopped for it, 3 = and that turn still goes on, so it has to be stopped yet, 4 = 3 in a chat that was at 2.
const TWO: &str = "
    ALTER TABLE projects ADD COLUMN place INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE projects ADD COLUMN removed INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE chats ADD COLUMN end_seq INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE chats ADD COLUMN seen_seq INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE chats ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;";

/// `stop`: the id of the stop that is meant for the turn that goes on, until that turn has ended. With `paused` 3 or 4 it is that of the pause, else the user's.
const THREE: &str = "
    ALTER TABLE chats ADD COLUMN stop BLOB;
    UPDATE chats SET stop = randomblob(16) WHERE paused > 2;";

/// "Loaf", in the file's header.
const OURS: i32 = 0x4C6F_6166;

/// How long the whole file is looked through at the start: about half a GB. Damage further on shows when that part is read, and from then on
/// nothing is written any more.
const PATIENCE: Duration = Duration::from_secs(3);

pub(crate) fn open(file: &Path, steps: &[Step]) -> Result<Store> {
    if let Some(folder) = file.parent() { make_folder(folder)?; }
    let lock = lock(file)?;
    if !file.try_exists()? { make(file, steps)?; }
    let conn = check(file, steps.len() as i64, PATIENCE);
    // Also one that is damaged or newer: what it says can still be read. Not a file of another program.
    if !matches!(conn, Err(Error::NotOurs)) { only_ours(file, steps.len()); }
    let conn = conn?;
    really_write(&conn)?;
    let version = version(&conn)?;
    if version < steps.len() as i64 {
        copy(&conn, file, version)?;
        change(&conn, steps, version)?;
    }
    // Now it is ours to write.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "journal_size_limit", 64 << 20)?;
    let mode: String = conn.pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))?;
    if mode != "wal" { return Err(Error::Refused(format!("the history file can't be used here (journal mode {mode})"))); }
    conn.set_prepared_statement_cache_capacity(64);
    let mut store = Store { conn, file: file.into(), broken: Cell::new(false), _lock: lock };
    line::renew(&mut store)?;
    Ok(store)
}

/// A saved message must also survive a power cut, so the system is told to really write it. A Mac does that only when asked for `fullfsync`;
/// elsewhere that changes nothing.
fn really_write(conn: &Connection) -> Result<()> {
    conn.pragma_update(None, "synchronous", "FULL")?;
    Ok(conn.pragma_update(None, "fullfsync", true)?)
}

/// The history is for this user only. On Windows the user's own folder sees to that; on Mac and Linux others can often look into it, so each
/// file says so itself. What SQLite puts beside a file gets the rights of that file.
fn new_file() -> OpenOptions {
    let mut o = File::options();
    o.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o
}

/// One that is there already stays as it is: it may be the user's choice.
fn make_folder(folder: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(folder)
}

/// What others may read, such as files put back from a backup, is closed to them, the copies of older versions too. A disk that knows no rights
/// can still be used.
#[cfg(unix)]
fn only_ours(file: &Path, known: usize) {
    use std::os::unix::fs::PermissionsExt;
    let copies = (1..=known).map(|v| beside(file, &format!(".v{v}")));
    for f in ["", "-wal", "-shm", ".lock"].map(|end| beside(file, end)).into_iter().chain(copies) {
        let done = fs::metadata(&f).and_then(|m| if m.permissions().mode() & 0o077 == 0 { Ok(()) } else { fs::set_permissions(&f, fs::Permissions::from_mode(0o600)) });
        if let Err(e) = done && e.kind() != io::ErrorKind::NotFound { tracing::warn!(file = %f.display(), "others may be able to read this file: {e}"); }
    }
}
#[cfg(not(unix))]
fn only_ours(_: &Path, _: usize) {}

fn beside(file: &Path, end: &str) -> PathBuf {
    let mut name: OsString = file.into();
    name.push(end);
    name.into()
}

/// A second engine would read on from the same place, so only one may have the file.
fn lock(file: &Path) -> Result<File> {
    let lock = new_file().open(beside(file, ".lock"))?;
    for _ in 0..40 {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            // The system may take a moment to let go of what a dead engine held.
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(25)),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Err(Error::InUse)
}

/// Made under another name first, so a file with the real name is always whole. That is why an empty one means damage.
fn make(file: &Path, steps: &[Step]) -> Result<()> {
    let wal = beside(file, "-wal");
    if wal.try_exists()? && fs::metadata(&wal)?.len() > 0 {
        return Err(Error::Damaged(format!("{} is gone, but the last changes to it are still in {}", file.display(), wal.display())));
    }
    let new = fresh(file, ".new")?;
    let conn = Connection::open(&new)?;
    really_write(&conn)?;
    change(&conn, steps, 0)?;
    conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
    conn.close().map_err(|(_, e)| e)?;
    Ok(fs::rename(new, file)?)
}

/// An empty file to build something in; what an earlier try left there goes.
fn fresh(file: &Path, end: &str) -> Result<PathBuf> {
    clear(file, end)?;
    let new = beside(file, end);
    new_file().open(&new)?;
    Ok(new)
}
fn clear(file: &Path, end: &str) -> Result<()> {
    let new = beside(file, end);
    for f in [new.clone(), beside(&new, "-wal"), beside(&new, "-shm"), beside(&new, "-journal")] {
        match fs::remove_file(f) { Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()), _ => {} }
    }
    Ok(())
}

fn check(file: &Path, known: i64, patience: Duration) -> Result<Connection> {
    let mut head = Vec::new();
    File::open(file)?.take(100).read_to_end(&mut head)?;
    if head.is_empty() { return Err(Error::Damaged("it is empty".into())); }
    if head.len() < 100 || !head.starts_with(b"SQLite format 3\0") { return Err(Error::Damaged("its beginning is not that of a database".into())); }

    let mut conn = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    // Else closing it again would already move the last changes of an earlier run into the file.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    let ours: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if ours != OURS { return Err(Error::NotOurs); }
    let version = version(&conn)?;
    if version > known { return Err(Error::Newer { file: version, known }); }
    if version < 1 { return Err(Error::Damaged("its version is missing".into())); }
    let from = Instant::now();
    conn.progress_handler(10_000, Some(move || from.elapsed() > patience))?;
    let found = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get::<_, String>(0));
    conn.progress_handler(0, None::<fn() -> bool>)?;
    match found {
        Ok(found) if found == "ok" => {}
        Ok(found) => return Err(Error::Damaged(found)),
        Err(e) if e.sqlite_error_code() == Some(ErrorCode::OperationInterrupted) => tracing::info!(file = %file.display(), "too big to check all of it at the start"),
        Err(e) => return Err(e.into()),
    }
    Ok(conn)
}

fn version(conn: &Connection) -> Result<i64> { Ok(conn.pragma_query_value(None, "user_version", |r| r.get(0))?) }

/// The file as it is, beside it as `<file>.v<version>`. One from an earlier try is replaced only when the new copy is complete.
fn copy(conn: &Connection, file: &Path, version: i64) -> Result<()> {
    let new = fresh(file, ".copy")?;
    let made = (|| {
        let mut to = Connection::open(&new)?;
        really_write(&to)?;
        Backup::new(conn, &mut to)?.run_to_completion(4096, Duration::ZERO, None)?;
        to.close().map_err(|(_, e)| e)?;
        Ok(fs::rename(&new, beside(file, &format!(".v{version}")))?)
    })();
    // Half a copy on a full disk only makes things worse.
    if made.is_err() { let _ = clear(file, ".copy"); }
    made
}

/// All steps and the new number at once, or nothing.
fn change(conn: &Connection, steps: &[Step], from: i64) -> Result<()> {
    // A step may have to build a table anew, and what points to it must not be deleted by that. Checked at the end instead.
    conn.pragma_update(None, "foreign_keys", false)?;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    for step in &steps[from as usize..] { step(&tx)?; }
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? { return Err(Error::Refused("the change of the history file left loose ends, so it was undone".into())); }
    tx.pragma_update(None, "application_id", OURS)?;
    tx.pragma_update(None, "user_version", steps.len() as i64)?;
    Ok(tx.commit()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NewChat, Writer, full_disk};
    use loaf_core::{event::EventBody, ids::*};
    use std::collections::BTreeMap;

    const NEXT: &[Step] = &[STEPS[0], STEPS[1], STEPS[2], |c| Ok(c.execute_batch("ALTER TABLE projects ADD COLUMN colour TEXT NOT NULL DEFAULT 'none'; CREATE TABLE extra (x);")?)];
    const BAD: &[Step] = &[STEPS[0], STEPS[1], STEPS[2], |c| Ok(c.execute_batch("CREATE TABLE extra (x); DELETE FROM events; INSERT INTO nowhere VALUES (1);")?)];
    const LOOSE: &[Step] = &[STEPS[0], STEPS[1], STEPS[2], |c| Ok(c.execute_batch("DELETE FROM projects")?)];

    fn fill(w: &Writer, text: &str) -> Result<ChatId> {
        let chat = NewChat { id: ChatId::new(), project: w.project_for(Path::new(r"C:\work\demo"))?.id, agent: "fake".into(), at: 1 };
        w.add_chat(&chat)?;
        w.add_events(chat.id, 1, vec![EventBody::Unknown { line: text.repeat(3000) }, EventBody::Closed])?;
        Ok(chat.id)
    }
    /// Without what only helps SQLite: an empty `-wal` is one it made just now.
    fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir).unwrap().map(|f| f.unwrap()).map(|f| (f.file_name().into_string().unwrap(), fs::read(f.path()).unwrap())).filter(|(name, _)| !name.ends_with("-shm") && !name.ends_with(".lock")).filter(|(name, held)| !(name.ends_with("-wal") && held.is_empty())).collect()
    }
    fn lines(s: &Store, c: ChatId) -> usize { s.history(c, None, 10).unwrap().0.len() }

    /// A folder with a file of the version of now, as an engine leaves it that was ended by force: the last changes are still beside it.
    fn old() -> (tempfile::TempDir, PathBuf, ChatId) {
        let (from, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let file = from.path().join("l.db");
        let mut s = open(&file, STEPS).unwrap();
        let c = s.write(|w| fill(w, "hello")).unwrap();
        for f in ["l.db", "l.db-wal"] { fs::copy(from.path().join(f), dir.path().join(f)).unwrap(); }
        assert!(fs::metadata(dir.path().join("l.db-wal")).unwrap().len() > 0);
        let file = dir.path().join("l.db");
        (dir, file, c)
    }

    #[test]
    fn a_copy_is_made_before_the_tables_change() {
        let (dir, file, c) = old();
        let s = open(&file, NEXT).unwrap();
        assert_eq!((lines(&s, c), version(&s.conn).unwrap()), (2, 4));
        drop(s);
        assert_eq!(files(dir.path()).into_keys().collect::<Vec<_>>(), ["l.db", "l.db.v3"]);
        // The old app refuses the new file and leaves it alone, and can go on with the copy.
        let before = files(dir.path());
        assert!(matches!(open(&file, STEPS), Err(Error::Newer { file: 4, known: 3 })));
        assert!(files(dir.path()) == before);
        let copy = open(&beside(&file, ".v3"), STEPS).unwrap();
        assert_eq!((lines(&copy, c), version(&copy.conn).unwrap()), (2, 3));
        // No change, no copy.
        drop(copy);
        fs::remove_file(beside(&file, ".v3")).unwrap();
        drop(open(&file, NEXT).unwrap());
        assert!(!files(dir.path()).contains_key("l.db.v3"));
    }

    #[test]
    fn a_file_of_version_1_keeps_its_projects_and_shows_no_old_chat_as_new() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("l.db");
        let (chat, projects) = (ChatId::new(), [ProjectId::new(), ProjectId::new()]);
        let s = open(&file, &STEPS[..1]).unwrap();
        for p in projects { s.conn.execute("INSERT INTO projects VALUES (?1, 'demo', ?2, ?2, 1)", (p.0.as_bytes(), p.to_string())).unwrap(); }
        s.conn.execute("INSERT INTO chats (id, project, agent, made, changed, line) VALUES (?, ?, 'fake', 1, 1, '{}')", (chat.0.as_bytes(), projects[0].0.as_bytes())).unwrap();
        for (seq, e) in [EventBody::TurnStarted, EventBody::TurnEnded { end: loaf_core::event::TurnEnd::Finished, need: None }].iter().enumerate() {
            s.conn.execute("INSERT INTO events (chat, seq, at, body) VALUES (?, ?, 1, ?)", (chat.0.as_bytes(), seq as i64 + 1, serde_json::to_string(e).unwrap())).unwrap();
        }
        drop(s);
        let s = open(&file, STEPS).unwrap();
        assert_eq!(s.projects().unwrap().iter().map(|p| (p.id, p.trusted, p.removed)).collect::<Vec<_>>(), projects.map(|p| (p, true, false)));
        let line = s.chat(chat).unwrap().unwrap().line;
        assert_eq!((line.state, line.unseen, line.paused), (loaf_core::status::ChatState::Done, false, false));
    }

    /// An engine of before was to stop its turn, and the next one still does.
    #[test]
    fn a_paused_chat_of_version_2_still_has_its_turn_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("l.db");
        let s = open(&file, &STEPS[..2]).unwrap();
        s.conn.execute("INSERT INTO projects (id, name, folder, folder_key) VALUES (zeroblob(16), 'demo', 'd', 'd')", []).unwrap();
        let chats: Vec<_> = (0..5).map(|paused| (ChatId::new(), paused)).collect();
        for (c, paused) in &chats { s.conn.execute("INSERT INTO chats (id, project, agent, made, changed, line, paused) VALUES (?, zeroblob(16), 'fake', 1, 1, '{}', ?)", (c.0.as_bytes(), *paused)).unwrap(); }
        drop(s);
        let s = open(&file, STEPS).unwrap();
        for (c, paused) in chats { let c = s.chat(c).unwrap().unwrap(); assert_eq!((c.to_stop, c.stop.is_some()), (paused > 2, paused > 2), "{paused}"); }
    }

    #[test]
    fn what_is_saved_is_really_written() {
        let dir = tempfile::tempdir().unwrap();
        let s = open(&dir.path().join("l.db"), STEPS).unwrap();
        let is = |what| s.conn.pragma_query_value(None, what, |r| r.get::<_, i64>(0)).unwrap();
        assert_eq!((is("synchronous"), is("fullfsync")), (2, 1));
    }

    #[cfg(unix)]
    #[test]
    fn only_this_user_can_read_it() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |f: &Path| fs::metadata(f).unwrap().permissions().mode() & 0o777;
        let all = |dir: &Path| fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).map(|f| (f.file_name().unwrap().to_str().unwrap().to_owned(), mode(&f))).collect::<BTreeMap<_, _>>();
        let top = tempfile::tempdir().unwrap();
        let dir = top.path().join("a").join("b");
        let file = dir.join("l.db");
        let mut s = open(&file, STEPS).unwrap();
        s.write(|w| fill(w, "hello")).unwrap();
        assert_eq!((mode(&dir), mode(dir.parent().unwrap())), (0o700, 0o700));
        let want = |names: &[&str]| names.iter().map(|n| (n.to_string(), 0o600)).collect::<BTreeMap<_, _>>();
        assert_eq!(all(&dir), want(&["l.db", "l.db-shm", "l.db-wal", "l.db.lock"]));
        drop(s);
        // Put back from a backup, with its last changes beside it, in a folder of the user's; and the copy before the tables change.
        let (dir, file, _) = old();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        let loose = |dir: &Path| for f in all(dir).keys() { fs::set_permissions(dir.join(f), fs::Permissions::from_mode(0o644)).unwrap(); };
        loose(dir.path());
        let s = open(&file, NEXT).unwrap();
        assert_eq!((all(dir.path()), mode(dir.path())), (want(&["l.db", "l.db-shm", "l.db-wal", "l.db.lock", "l.db.v3"]), 0o755));
        drop(s);
        // The copy of the older version and the lock too, and files this app doesn't open: one that is newer, and one that is damaged.
        loose(dir.path());
        drop(open(&file, NEXT).unwrap());
        assert_eq!(all(dir.path()), want(&["l.db", "l.db.lock", "l.db.v3"]));
        for (damaged, why) in [(false, "newer"), (true, "damaged")] {
            if damaged { fs::write(&file, "not a database").unwrap(); }
            loose(dir.path());
            assert!(open(&file, STEPS).is_err());
            assert!(all(dir.path()).values().all(|m| *m == 0o600), "{why}: {:?}", all(dir.path()));
        }
    }

    #[test]
    fn a_change_that_fails_leaves_the_old_file() {
        for steps in [BAD, LOOSE] {
            let (_dir, file, c) = old();
            assert!(open(&file, steps).is_err());
            let s = open(&file, STEPS).unwrap();
            assert_eq!((lines(&s, c), version(&s.conn).unwrap()), (2, 3));
            assert_eq!(s.projects().unwrap().len(), 1);
        }
    }

    #[test]
    fn a_full_disk_while_the_tables_change_leaves_the_old_file() {
        let mut fails = 0;
        for left in (0..).map(|i| i * 40_000) {
            let (dir, file, c) = old();
            let before = files(dir.path());
            full_disk::after(Some(left));
            let got = open(&file, NEXT);
            full_disk::after(None);
            match got {
                Ok(s) => { assert_eq!((lines(&s, c), version(&s.conn).unwrap()), (2, 4)); break; }
                Err(e) => assert!(matches!(e, Error::DiskFull), "{left}: {e}"),
            }
            fails += 1;
            // Nothing half is left behind; the copy is there only if it is whole.
            let now = files(dir.path());
            assert_eq!(now["l.db"], before["l.db"], "{left}");
            assert!(now.keys().all(|k| ["l.db", "l.db-wal", "l.db.v3"].contains(&k.as_str())), "{left}: {:?}", now.keys());
            if now.contains_key("l.db.v3") { assert_eq!(lines(&open(&beside(&file, ".v3"), STEPS).unwrap(), c), 2); }
            assert_eq!(lines(&open(&file, STEPS).unwrap(), c), 2);
        }
        assert!(fails > 2, "only {fails}");
    }

    #[test]
    fn a_file_too_big_to_check_at_once_is_opened_all_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("l.db");
        let mut s = open(&file, STEPS).unwrap();
        s.write(|w| { for i in 0..3000 { w.set_setting(&format!("key{i}"), &"x".repeat(500))?; } Ok(()) }).unwrap();
        drop(s);
        let from = Instant::now();
        let conn = check(&file, STEPS.len() as i64, Duration::ZERO).unwrap();
        assert!(from.elapsed() < Duration::from_secs(2));
        // And it can be used as always.
        assert_eq!(conn.query_row("SELECT count(*) FROM settings", [], |r| r.get::<_, i64>(0)).unwrap(), 3000);
    }

    #[test]
    fn one_bad_spot_closes_neither_the_file_nor_the_chat() {
        let (_dir, file, bad) = old();
        let mut s = open(&file, STEPS).unwrap();
        let good = s.write(|w| fill(w, "hello")).unwrap();
        let said = |c, t: &str| (c, vec![EventBody::MessageAdded { message: MessageId::new(), text: t.into(), attachments: vec![] }]);
        s.write(|w| { for (c, e) in [said(bad, "needle one"), said(good, "needle two")] { w.add_events(c, 2, e)?; } Ok(()) }).unwrap();
        s.write(|w| {
            w.run("UPDATE big SET data = x'00' WHERE pos IN (SELECT pos FROM events WHERE chat = ?)", [bad.0.as_bytes()])?;
            w.run("UPDATE events SET body = '{\"kind\":\"from the future\"}' WHERE chat = ? AND seq = 3", [bad.0.as_bytes()])?;
            w.run("UPDATE about SET value = 0", [])
        }).unwrap();
        drop(s);
        let s = open(&file, STEPS).unwrap();
        let bodies = s.history(bad, None, 10).unwrap().0;
        assert!(matches!((&bodies[0].body, &bodies[1].body, &bodies[2].body), (EventBody::Notice { .. }, EventBody::Closed, EventBody::Notice { .. })), "{bodies:?}");
        assert_eq!(s.search("needle", None, 10).unwrap().len(), 2);
        assert_eq!(s.messages(loaf_core::event::MessageState::Waiting).unwrap().iter().map(|m| m.chat).collect::<Vec<_>>(), [good]);
        assert_eq!(s.chats().unwrap().len(), 2);
    }

    #[test]
    fn a_run_or_an_answer_that_cannot_be_read_is_not_quietly_missing() {
        let (_dir, file, c) = old();
        let mut s = open(&file, STEPS).unwrap();
        s.write(|w| {
            w.run("INSERT INTO runs (id, chat, spec, log, pipe, started) VALUES (zeroblob(16), ?, '{}', 'l', 'p', 1)", [c.0.as_bytes()])?;
            w.run("INSERT INTO asks VALUES (?, 'a', 'given', '{}', '{}')", [c.0.as_bytes()])
        }).unwrap();
        assert!(matches!(s.open_runs(), Err(Error::Unreadable(_))));
        assert!(matches!(s.answers_given(), Err(Error::Unreadable(_))));
    }

    #[test]
    fn lines_are_made_again_when_their_rules_change() {
        let (_dir, file, c) = old();
        let mut s = open(&file, STEPS).unwrap();
        let line = s.chat(c).unwrap().unwrap();
        // One this app can't read is made from the events at once.
        s.write(|w| w.run("UPDATE chats SET line = '{\"status\":1}'", [])).unwrap();
        assert_eq!(s.chat(c).unwrap().unwrap(), line);
        // One that can be read, but follows older rules, at the next start.
        s.write(|w| { w.run("UPDATE chats SET line = ?", [serde_json::to_string(&line::Line::default()).unwrap()])?; w.run("UPDATE about SET value = 0", []) }).unwrap();
        assert_ne!(s.chat(c).unwrap().unwrap(), line);
        drop(s);
        assert_eq!(open(&file, STEPS).unwrap().chat(c).unwrap().unwrap(), line);
    }
}
