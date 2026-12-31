//! A file that can't be read is refused with a clear reason, and stays byte for byte as it was.

mod common;
use common::*;
use loaf_store::*;
use std::{collections::BTreeMap, fs, io::{Seek, SeekFrom, Write}, path::{Path, PathBuf}, time::{Duration, Instant}};

/// A file with some history in it, closed as it should be.
fn made(dir: &Path) -> PathBuf {
    let file = dir.join(FILE);
    let mut s = Store::open(&file).unwrap();
    let c = chat(&mut s);
    for i in 0..300 { s.write(|w| w.add_events(c, i, vec![text(format!("message {i} {}", "and so on ".repeat(60)))])).unwrap(); }
    file
}
/// Everything in the folder, except what only helps SQLite and the lock.
fn files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir).unwrap().map(|f| f.unwrap()).map(|f| (f.file_name().into_string().unwrap(), f.path())).filter(|(n, _)| !n.ends_with(".lock") && !n.ends_with("-shm")).map(|(n, p)| (n, fs::read(p).unwrap())).collect()
}
fn refused(dir: &Path) -> Error {
    let before = files(dir);
    let e = Store::open(dir.join(FILE)).err().expect("should be refused");
    let after = files(dir);
    // An empty helper file may come; nothing else.
    for (name, was) in &before { assert!(after[name] == *was, "{name} was changed"); }
    for (name, now) in &after { assert!(before.contains_key(name) || (name.ends_with("-wal") && now.is_empty()), "{name} is new"); }
    e
}
fn over(file: &Path, at: u64, with: &[u8]) { let mut f = fs::File::options().write(true).open(file).unwrap(); f.seek(SeekFrom::Start(at)).unwrap(); f.write_all(with).unwrap(); }

#[test]
fn a_damaged_file_is_refused_and_left_alone() {
    type Spoil = fn(&Path, u64);
    let damage: [(&str, Spoil); 8] = [
        ("empty", |f, _| fs::write(f, []).unwrap()),
        ("only zeros", |f, len| fs::write(f, vec![0; len as usize]).unwrap()),
        ("something else", |f, _| fs::write(f, "{\"not\": \"a database\"}".repeat(50)).unwrap()),
        ("a few bytes", |f, _| fs::write(f, b"SQLite format 3\0").unwrap()),
        ("the first page", |f, _| over(f, 100, &[0xAA; 3996])),
        ("the middle", |f, len| over(f, len / 8192 * 4096, &[0xAA; 4096])),
        ("the second half is gone", |f, len| fs::File::options().write(true).open(f).unwrap().set_len(len / 2).unwrap()),
        ("the last page is gone", |f, len| fs::File::options().write(true).open(f).unwrap().set_len(len - 4096).unwrap()),
    ];
    for (what, spoil) in damage {
        let dir = tempfile::tempdir().unwrap();
        let file = made(dir.path());
        spoil(&file, fs::metadata(&file).unwrap().len());
        // Twice: the first try must not have made it look right.
        for _ in 0..2 {
            let e = refused(dir.path());
            assert!(matches!(e, Error::Damaged(_)), "{what}: {e:?}");
            assert!(e.to_string().starts_with("the history file is damaged"), "{e}");
        }
    }
}

#[test]
fn a_newer_file_and_a_file_of_another_program_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let file = made(dir.path());
    let c = rusqlite::Connection::open(&file).unwrap();
    c.pragma_update(None, "user_version", 1000).unwrap();
    c.close().unwrap();
    let e = refused(dir.path());
    assert!(matches!(e, Error::Newer { file: 1000, .. }), "{e:?}");

    let dir = tempfile::tempdir().unwrap();
    rusqlite::Connection::open(dir.path().join(FILE)).unwrap().execute_batch("CREATE TABLE theirs (x); INSERT INTO theirs VALUES (1)").unwrap();
    assert!(matches!(refused(dir.path()), Error::NotOurs));
}

#[test]
fn a_file_that_is_gone_while_its_last_changes_are_still_there_is_not_made_anew() {
    let (from, dir) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let mut s = Store::open(from.path().join(FILE)).unwrap();
    chat(&mut s);
    // What an engine leaves that is ended by force.
    fs::copy(from.path().join(format!("{FILE}-wal")), dir.path().join(format!("{FILE}-wal"))).unwrap();
    assert!(matches!(refused(dir.path()), Error::Damaged(_)));
}

#[test]
fn a_second_engine_is_kept_out() {
    let dir = tempfile::tempdir().unwrap();
    let s = Store::open(dir.path().join(FILE)).unwrap();
    assert!(matches!(Store::open(dir.path().join(FILE)), Err(Error::InUse)));
    // One that is just ending is waited for, but only a second. So here only the lock is held: to close a whole history can take longer on a busy disk.
    drop(s);
    let lock = fs::File::options().write(true).open(dir.path().join(format!("{FILE}.lock"))).unwrap();
    lock.lock().unwrap();
    let ending = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(200)); drop(lock); });
    let from = Instant::now();
    Store::open(dir.path().join(FILE)).unwrap();
    assert!(from.elapsed() > Duration::from_millis(100));
    ending.join().unwrap();
    // A whole history that is just closing: an engine asks again for as long as that takes, and then all is well.
    let s = Store::open(dir.path().join(FILE)).unwrap();
    let ending = std::thread::spawn(move || { std::thread::sleep(Duration::from_millis(200)); drop(s); });
    let by = Instant::now() + Duration::from_secs(60);
    while let Err(e) = Store::open(dir.path().join(FILE)) { assert!(matches!(e, Error::InUse) && Instant::now() < by, "{e:?}"); }
    ending.join().unwrap();
}

#[test]
fn damage_met_while_working_stops_all_writing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join(FILE);
    let mut s = Store::open(&file).unwrap();
    let c = chat(&mut s);
    // More than SQLite keeps in memory, so it has to read again.
    for i in 0..200 { s.write(|w| w.add_events(c, i, (0..20).map(|n| text(format!("{i} {n} {}", "x".repeat(4000)))).collect())).unwrap(); }
    drop(s);
    let mut s = Store::open(&file).unwrap();
    s.write(|w| w.add_events(c, 1, vec![text("the last one")])).unwrap();
    let len = fs::metadata(&file).unwrap().len();
    over(&file, 40 * 4096, &vec![0xAA; (len - 40 * 4096) as usize]);
    let before = files(dir.path());
    let e = s.events_after(c, After::Seq(0), u32::MAX).unwrap_err();
    assert!(matches!(e, Error::Damaged(_)), "{e:?}");
    assert!(matches!(s.write(|w| w.set_setting("a", &1)), Err(Error::Damaged(_))));
    drop(s);
    assert!(files(dir.path()) == before);
}
