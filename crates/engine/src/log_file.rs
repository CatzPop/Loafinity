//! The engine's own log, `engine.log`. When it is big it becomes `engine.old.log`, also while the engine runs: that can be for months.

use std::{fs::File, io::{self, Write}, path::PathBuf};

const BIG: u64 = 5 << 20;

pub struct LogFile { path: PathBuf, file: File, len: u64, big: u64 }

impl LogFile {
    pub fn open(path: PathBuf) -> io::Result<Self> { Self::up_to(path, BIG) }
    fn up_to(path: PathBuf, big: u64) -> io::Result<Self> {
        let file = add_to(&path)?;
        let len = file.metadata()?.len();
        Ok(Self { path, file, len, big })
    }
}

/// A new one is for this user only.
fn add_to(path: &PathBuf) -> io::Result<File> {
    let mut o = File::options();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.create(true).append(true).open(path)
}

impl Write for LogFile {
    /// Called with whole lines.
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if self.len > self.big {
            // Asked of the file itself: another engine, that takes over or ends again, may have put it aside just now.
            let big = std::fs::metadata(&self.path).is_ok_and(|m| m.len() > self.big);
            let stays = big && std::fs::rename(&self.path, self.path.with_extension("old.log")).is_err();
            // What can't be done now, because another program holds the file, is tried again only after as much again.
            self.len = 0;
            if let Ok(new) = add_to(&self.path) {
                if !stays { self.len = new.metadata().map_or(0, |m| m.len()); }
                self.file = new;
            }
        }
        let n = self.file.write(line)?;
        self.len += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> { self.file.flush() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_never_grows_without_end_and_the_newest_lines_are_there() {
        let dir = tempfile::tempdir().unwrap();
        let (path, old) = (dir.path().join("engine.log"), dir.path().join("engine.old.log"));
        std::fs::write(&path, "x".repeat(200)).unwrap();
        let mut log = LogFile::up_to(path.clone(), 100).unwrap();
        for i in 0..1000 {
            log.write_all(format!("line {i}\n").as_bytes()).unwrap();
            assert!(std::fs::metadata(&path).unwrap().len() <= 120, "at line {i}");
        }
        let all = std::fs::read_to_string(&old).unwrap() + &std::fs::read_to_string(&path).unwrap();
        let first: usize = all.lines().next().unwrap().strip_prefix("line ").unwrap().parse().unwrap();
        assert!(first < 995 && all.lines().eq((first..1000).map(|i| format!("line {i}"))), "{all}");
    }

    #[test]
    fn two_engines_do_not_throw_away_what_was_just_put_aside() {
        let dir = tempfile::tempdir().unwrap();
        let (path, old) = (dir.path().join("engine.log"), dir.path().join("engine.old.log"));
        let mut first = LogFile::up_to(path.clone(), 100).unwrap();
        first.write_all("x".repeat(200).as_bytes()).unwrap();
        let mut second = LogFile::up_to(path.clone(), 100).unwrap();
        second.write_all(b"second\n").unwrap();
        first.write_all(b"first\n").unwrap();
        assert_eq!((std::fs::read_to_string(&old).unwrap().len(), std::fs::read_to_string(&path).unwrap().as_str()), (200, "second\nfirst\n"));
    }

    /// It was put aside, and a new one couldn't be made at once.
    #[test]
    fn a_log_that_is_gone_is_made_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("engine.log");
        let mut log = LogFile::up_to(path.clone(), 100).unwrap();
        log.write_all("x".repeat(200).as_bytes()).unwrap();
        std::fs::rename(&path, dir.path().join("engine.old.log")).unwrap();
        log.write_all(b"new\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
    }
}
