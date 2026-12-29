//! What the agents of an engine share, so that together they leave enough of the PC to the user.

use crate::{job::all_memory, procs::my_beginning};
use std::{fs, path::Path};

/// What all agents of an engine share, also after it was started again (but see [`Together::job`]): the job goes on as long as one of its keepers does.
///
/// Mac and Linux have no such job. There each agent runs below normal priority. On Linux the user's systemd holds the limit where it can: `service` in
/// `unix/launch.rs`. A Mac has nothing for that. What it doesn't hold is in `docs/design.md`, "Keepers on Mac and Linux".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Together { pub name: String, /** In bytes, all of them together. The newest keeper's counts. */ pub memory: u64, /** Its process, and when that began: the system gives out the number again. */ pub engine: String }

impl Together {
    /// For this program, an engine that keeps its history in `data`. Another folder, another job.
    pub fn new(data: &Path, memory: u64) -> Self {
        // However it is written. The sum is written out here, because another version of the engine must come to the same name: Rust's own may change.
        let data = fs::canonicalize(data).unwrap_or_else(|_| data.into()).to_string_lossy().into_owned();
        // Elsewhere `Work` and `work` can be two folders.
        let data = if cfg!(windows) { data.to_lowercase() } else { data };
        let sum = data.bytes().fold(0xcbf2_9ce4_8422_2325, |h: u64, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
        Self { name: format!("loaf-agents-{sum:016x}"), memory, engine: format!("{}-{}", std::process::id(), my_beginning().unwrap_or(0)) }
    }
    /// The job's name. `held`: the keeper is in a job itself. The first one of these puts the shared job inside of that, for good, and whoever joins it
    /// would end with that job. So the free ones stay among themselves, and so do the held ones of each engine: only those are in the same jobs for sure.
    /// The price: when a held engine starts again, its new agents have a limit of their own beside that of the old ones, until those end.
    /// Nobody can tell whether the new engine is in the same jobs as the old one, and a chat that ends with a stranger is worse than too much memory.
    pub fn job(&self, held: bool) -> String { if held { format!("{}-{}", self.name, self.engine) } else { self.name.clone() } }
}

/// Three quarters of the PC's memory, and at least 4 GB.
pub fn usual_memory() -> u64 { (all_memory() / 4 * 3).max(4 << 30) }

#[cfg(test)]
mod tests {
    use super::*;

    /// Else a chat could come into the jobs of an engine that ended long ago, and end with them.
    #[test]
    fn a_held_engine_shares_with_no_other() {
        let t = Together::new("x".as_ref(), 1);
        assert_eq!(t, Together::new("x".as_ref(), 1), "all its keepers are told the same");
        let (pid, time) = t.engine.split_once('-').unwrap();
        assert_eq!(pid.parse(), Ok(std::process::id()));
        assert!(time.parse::<u64>().unwrap() > 0);
        let later = Together { engine: format!("{pid}-{time}1"), ..t.clone() };
        assert!(later.job(true) != t.job(true) && later.job(false) == t.job(false));
    }

    #[test]
    fn one_name_per_folder() {
        let dir = tempfile::tempdir().unwrap();
        let name = |p: &str| Together::new(p.as_ref(), 1).name;
        let path = dir.path().to_str().unwrap();
        #[cfg(windows)]
        {
            assert_eq!(name(path), name(&path.to_uppercase()));
            assert_eq!(name(path), name(&format!("{path}\\.\\")));
            // Never changes: an engine of another version must find the job of the one before.
            assert_eq!(name(r"no:such\Folder"), "loaf-agents-44cf37cccf04d401");
        }
        assert_eq!(name(path), name(&format!("{path}/./")));
        assert_ne!(name(path), name(&format!("{path}/other")));
        assert!(usual_memory() >= 4 << 30);
    }
}
