//! The log of one run: one [`Record`] per line, counted from 1 without gaps.

use crate::start::{make_folder, with_mode};
use loaf_core::{Millis, keeper::{Record, Said}};
use serde::Serialize;
use std::{fs::{File, OpenOptions}, io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write}, path::Path, sync::{Arc, atomic::{AtomicU64, Ordering::SeqCst}}, time::{SystemTime, UNIX_EPOCH}};

/// Of every how-manieth record the place in the file is remembered.
const MARK_EVERY: u64 = 256;

pub(crate) fn now() -> Millis { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis) }

pub(crate) struct Log {
    file: File,
    /// Shared with the readers: they never look at a piece that a failed write left behind it.
    len: Arc<AtomicU64>,
    last: u64,
    marks: Vec<u64>,
    /// A write failed, so there may be a piece of a record at the end.
    torn: bool,
    /// Every write stops after so many bytes, as on a full disk.
    #[cfg(test)]
    pub(crate) fail_after: Option<usize>,
}

impl Log {
    /// Fails when the file is there already: a log belongs to one run and is never written over.
    pub fn create(path: &Path) -> io::Result<Self> {
        if let Some(folder) = path.parent() { make_folder(folder)?; }
        let file = with_mode(OpenOptions::new().write(true).create_new(true), 0o600).open(path)?;
        Ok(Self { file, len: Arc::default(), last: 0, marks: vec![], torn: false, #[cfg(test)] fail_after: None })
    }

    /// The position it got. After an error, for example a full disk, nothing of it stays and it can be tried again.
    pub fn push(&mut self, what: &Said) -> io::Result<u64> { self.push_at(what, now()) }
    /// With the time when it happened, for one that may have had to wait.
    pub fn push_at(&mut self, what: &Said, at: Millis) -> io::Result<u64> {
        #[derive(Serialize)]
        struct Line<'a> { pos: u64, at: Millis, what: &'a Said }
        if self.torn {
            let len = self.len.load(SeqCst);
            self.file.set_len(len)?;
            self.file.seek(SeekFrom::Start(len))?;
            self.torn = false;
        }
        let mut line = serde_json::to_vec(&Line { pos: self.last + 1, at, what })?;
        line.push(b'\n');
        self.torn = true;
        #[cfg(test)]
        if let Some(n) = self.fail_after { self.file.write_all(&line[..n])?; return Err(io::ErrorKind::StorageFull.into()); }
        self.file.write_all(&line)?;
        self.torn = false;
        if self.last.is_multiple_of(MARK_EVERY) { self.marks.push(self.len.load(SeqCst)); }
        self.len.fetch_add(line.len() as u64, SeqCst);
        self.last += 1;
        Ok(self.last)
    }

    pub fn last(&self) -> u64 { self.last }

    /// A known place at or before this position: where in the file, and which record starts there.
    fn mark(&self, pos: u64) -> (u64, u64) {
        let i = (pos.max(1) - 1) / MARK_EVERY;
        let i = i.min((self.marks.len() as u64).saturating_sub(1));
        (self.marks.get(i as usize).copied().unwrap_or(0), i * MARK_EVERY + 1)
    }

    /// Reads this log from a position on while it is being written.
    pub fn reader(&self, path: &Path, from: u64) -> Result<Reader, LogError> { Reader::open_at(path, self.mark(from), from, Some(self.len.clone())) }
}

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Not the end of the log, but a bad place in the middle.
    #[error("the log is damaged at record {pos}: {why}")]
    Damaged { pos: u64, why: String },
}

struct Upto { file: File, at: u64, len: Option<Arc<AtomicU64>> }
impl Read for Upto {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        let room = self.len.as_ref().map_or(u64::MAX, |l| l.load(SeqCst).saturating_sub(self.at)).min(to.len() as u64) as usize;
        let n = self.file.read(&mut to[..room])?;
        self.at += n as u64;
        Ok(n)
    }
}

/// Reads a log. For the engine: only when the keeper is gone, or it could meet a record that the keeper takes back after a failed
/// write. While the keeper lives, its log is read through the pipe.
pub struct Reader { from: BufReader<Upto>, line: Vec<u8>, next: u64 }

impl Reader {
    /// From this position on; 0 and 1 both mean everything.
    pub fn open(path: &Path, from: u64) -> Result<Self, LogError> { Self::open_at(path, (0, 1), from, None) }

    fn open_at(path: &Path, (offset, pos): (u64, u64), from: u64, len: Option<Arc<AtomicU64>>) -> Result<Self, LogError> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut r = Self { from: BufReader::with_capacity(64 << 10, Upto { file, at: offset, len }), line: vec![], next: pos };
        while r.next < from && r.next()?.is_some() {}
        Ok(r)
    }

    /// The position of the record that comes next.
    pub fn at(&self) -> u64 { self.next }

    /// `None`: there is no more, for now. A half-written record at the end, left by a crash, counts as not there.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<Record>, LogError> {
        // What was read of an unfinished line stays for the next time.
        self.from.read_until(b'\n', &mut self.line)?;
        if self.line.last() != Some(&b'\n') { return Ok(None); }
        let line = std::mem::take(&mut self.line);
        let why = match serde_json::from_slice::<Record>(&line) {
            Ok(r) if r.pos == self.next => { self.next += 1; return Ok(Some(r)); }
            Ok(r) => format!("record {} stands there", r.pos),
            // After a power cut the end can be rubbish. It is only the end if no record comes behind it.
            Err(_) if !self.more_behind()? => { self.line = line; self.line.pop(); return Ok(None); }
            Err(e) => e.to_string(),
        };
        Err(LogError::Damaged { pos: self.next, why })
    }

    fn more_behind(&mut self) -> io::Result<bool> {
        let mut line = vec![];
        loop {
            line.clear();
            if self.from.read_until(b'\n', &mut line)? == 0 { return Ok(false); }
            if serde_json::from_slice::<Record>(&line).is_ok() { return Ok(true); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(i: u64) -> Said { Said::In { line: format!("line {i} \u{e9}\"\\"), cut: false } }
    fn filled(n: u64) -> (tempfile::TempDir, std::path::PathBuf, Log) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a").join("run.log");
        let mut log = Log::create(&path).unwrap();
        for i in 1..=n { assert_eq!(log.push(&said(i)).unwrap(), i); }
        (dir, path, log)
    }
    fn all(path: &Path, from: u64) -> Vec<u64> {
        let mut r = Reader::open(path, from).unwrap();
        std::iter::from_fn(|| r.next().unwrap()).map(|r| { assert_eq!(r.what, said(r.pos)); r.pos }).collect()
    }
    fn add(path: &Path, bytes: &[u8]) { OpenOptions::new().append(true).open(path).unwrap().write_all(bytes).unwrap(); }

    #[test]
    fn every_place_can_be_found_again() {
        let (_dir, path, log) = filled(700);
        for from in [0, 1, 2, 256, 257, 258, 513, 700, 701] {
            assert_eq!(all(&path, from), (from.max(1)..=700).collect::<Vec<_>>());
            let mut r = log.reader(&path, from).unwrap();
            assert_eq!(r.next().unwrap().map(|r| r.pos), (from <= 700).then_some(from.max(1)));
        }
        assert_eq!(log.mark(600), (log.marks[2], 513));
        assert!(Log::create(&path).is_err(), "a log must never be written over");
    }

    #[test]
    fn a_half_record_at_the_end_is_not_there() {
        for end in [&b"{\"pos\":4,\"at\":1,\"wh"[..], b"\0\0\0\0", b"\0\0\0\n\0\0", b"{\"pos\":4,\n"] {
            let (_dir, path, log) = filled(3);
            drop(log);
            add(&path, end);
            assert_eq!(all(&path, 1), [1, 2, 3]);
        }
    }

    #[test]
    fn a_record_that_is_still_being_written_comes_when_it_is_whole() {
        let (_dir, path, log) = filled(1);
        drop(log);
        let line = serde_json::to_vec(&Record { pos: 2, at: 0, what: said(2) }).unwrap();
        let mut r = Reader::open(&path, 2).unwrap();
        add(&path, &line[..9]);
        assert_eq!(r.next().unwrap(), None);
        add(&path, &line[9..]);
        assert_eq!(r.next().unwrap(), None);
        add(&path, b"\n");
        assert_eq!(r.next().unwrap().unwrap().pos, 2);
    }

    #[test]
    fn a_hole_in_the_middle_is_an_error() {
        let (_dir, path, log) = filled(1);
        drop(log);
        add(&path, b"rubbish\n");
        add(&path, &serde_json::to_vec(&Record { pos: 2, at: 0, what: said(2) }).unwrap());
        add(&path, b"\n");
        assert!(matches!(Reader::open(&path, 2).unwrap().next(), Err(LogError::Damaged { pos: 2, .. })));
        let (_dir, path, log) = filled(1);
        drop(log);
        add(&path, &serde_json::to_vec(&Record { pos: 3, at: 0, what: said(3) }).unwrap());
        add(&path, b"\n");
        assert!(matches!(Reader::open(&path, 2).unwrap().next(), Err(LogError::Damaged { pos: 2, .. })));
    }

    #[test]
    fn a_full_disk_leaves_no_half_record() {
        let (_dir, path, mut log) = filled(2);
        let mut reader = log.reader(&path, 2).unwrap();
        log.fail_after = Some(50);
        // What is tried first isn't what is written in the end.
        assert!(log.push(&said(33_333)).is_err() && log.push(&said(33_333)).is_err());
        assert_eq!((reader.next().unwrap().map(|r| r.pos), reader.next().unwrap()), (Some(2), None));
        log.fail_after = None;
        assert_eq!((log.push(&said(3)).unwrap(), log.push(&said(4)).unwrap(), log.last()), (3, 4, 4));
        assert_eq!(reader.next().unwrap().map(|r| r.what), Some(said(3)));
        assert_eq!(all(&path, 1), [1, 2, 3, 4]);
    }
}
