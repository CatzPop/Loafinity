//! For tests: a disk that is full after so many more bytes. It stands between SQLite and the system, and answers as SQLite's own part
//! for that system does when the disk is full. Only for the thread that asks for it, so tests can run side by side.

use rusqlite::ffi::*;
use std::{cell::Cell, ffi::{c_int, c_void}, ptr, sync::OnceLock};

thread_local! { static LEFT: Cell<Option<i64>> = const { Cell::new(None) }; }

/// The functions of one open file: SQLite sees `ours`, which must stay first, and we find the real ones behind it. On Mac and Linux a database
/// has other ones than the files beside it, because only the database is locked.
#[repr(C)]
struct Methods { ours: sqlite3_io_methods, real: *const sqlite3_io_methods }

type OpenFn = unsafe extern "C" fn(*mut sqlite3_vfs, sqlite3_filename, *mut sqlite3_file, c_int, *mut c_int) -> c_int;
static OPEN: OnceLock<OpenFn> = OnceLock::new();

/// Room for `left` more bytes from now on, or as many as there really are. Writing over what a file already holds always works.
pub(crate) fn after(left: Option<i64>) { install(); LEFT.set(left); }

fn install() {
    // SAFETY: SQLite's own table of file functions is copied, one function is replaced, and the copy lives as long as the program.
    OPEN.get_or_init(|| unsafe {
        let real = sqlite3_vfs_find(ptr::null());
        let open = (*real).xOpen.unwrap();
        let ours = Box::leak(Box::new(ptr::read(real)));
        ours.xOpen = Some(open_ours);
        ours.pNext = ptr::null_mut();
        ours.zName = c"full-disk".as_ptr();
        assert_eq!(sqlite3_vfs_register(ours, 1), SQLITE_OK);
        open
    });
}

unsafe extern "C" fn open_ours(vfs: *mut sqlite3_vfs, name: sqlite3_filename, file: *mut sqlite3_file, flags: c_int, out: *mut c_int) -> c_int {
    // SAFETY: called by SQLite with what the real function expects. The new table is never freed, so it outlives the file.
    unsafe {
        let rc = OPEN.get().unwrap()(vfs, name, file, flags, out);
        if rc == SQLITE_OK && !(*file).pMethods.is_null() {
            let real = (*file).pMethods;
            let ours = Box::leak(Box::new(Methods { ours: sqlite3_io_methods { xWrite: Some(write_ours), ..ptr::read(real) }, real }));
            (*file).pMethods = ptr::from_mut(ours).cast();
        }
        rc
    }
}

unsafe extern "C" fn write_ours(file: *mut sqlite3_file, data: *const c_void, len: c_int, at: sqlite3_int64) -> c_int {
    // SAFETY: only `open_ours` hands out this function, always in a `Methods`.
    unsafe {
        let real = &*(*(*file).pMethods.cast::<Methods>()).real;
        if let Some(left) = LEFT.get() {
            let mut size = 0;
            let rc = real.xFileSize.unwrap()(file, &mut size);
            if rc != SQLITE_OK { return rc; }
            let more = (at + i64::from(len) - size).max(0);
            if more > left { return SQLITE_FULL; }
            LEFT.set(Some(left - more));
        }
        real.xWrite.unwrap()(file, data, len, at)
    }
}

mod tests {
    use super::after;
    use crate::*;
    use loaf_core::{event::*, ids::*};

    fn said(i: usize) -> Vec<EventBody> { vec![EventBody::Text { block: "b".into(), text: format!("text {i}") }, EventBody::Unknown { line: (0..3000).map(|n| format!("{} ", n * i)).collect() }] }
    fn bodies(s: &Store, chat: ChatId) -> Vec<EventBody> { s.history(chat, None, 10_000).unwrap().0.into_iter().map(|e| e.body).collect() }

    #[test]
    fn a_full_disk_loses_nothing_that_was_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("l.db");
        // Making the file: either it is there and whole, or not there at all.
        after(Some(20_000));
        assert!(matches!(Store::open(&file), Err(Error::DiskFull)));
        assert!(!file.exists());
        after(None);
        let mut s = Store::open(&file).unwrap();
        let chat = NewChat { id: ChatId::new(), project: s.write(|w| w.project_for(Path::new(r"C:\work\demo"))).unwrap().id, agent: "fake".into(), at: 1 };
        s.write(|w| w.add_chat(&chat)).unwrap();
        let (chat, mut want, mut full) = (chat.id, vec![], 0);
        for i in 1..=60 {
            // Room for a part of it, each time a little more.
            after(Some(i as i64 * 1_500));
            let got = s.write(|w| w.add_events(chat, 2, said(i)));
            match got {
                Ok(_) => want.extend(said(i)),
                Err(e) => { full += 1; assert_eq!(e.to_string(), "the disk is full, so this was not saved"); }
            }
            assert_eq!(bodies(&s, chat), want, "{i}");
            // Now and then the engine ends on the full disk, when SQLite wants to tidy up, and starts again on it.
            if i % 7 == 0 { after(Some(0)); drop(s); s = Store::open(&file).unwrap(); assert_eq!(bodies(&s, chat), want, "{i}"); }
        }
        assert!((5..60).contains(&full), "{full}");
        // Room again: it goes on as if nothing had happened.
        after(None);
        s.write(|w| w.add_events(chat, 2, said(99))).unwrap();
        want.extend(said(99));
        drop(s);
        let s = Store::open(&file).unwrap();
        assert_eq!(bodies(&s, chat), want);
        assert_eq!(s.search("text", None, 1000).unwrap().len(), want.len() / 2);
    }
}
