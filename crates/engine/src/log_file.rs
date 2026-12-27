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

fn add_to(path: &PathBuf) -> io::Result<File> { File::options().create(true).append(true).open(path) }

impl Write for LogFile {
    /// Called with whole lines.
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        if self.len > self.big {
            // When it can't be done now, because another program holds the file, it goes on in the old one, and is tried again only after as much again.
            self.len = 0;
            if std::fs::rename(&self.path, self.path.with_extension("old.log")).is_ok() && let Ok(new) = add_to(&self.path) { self.file = new; }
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
}
