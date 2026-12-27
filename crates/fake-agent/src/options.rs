//! What it is started with: as arguments, or in the environment for a test that can't choose the arguments.
//!
//! Arguments it doesn't know are ignored, because a plug-in adds the ones its real agent takes. They are written to the tally.

use crate::script::Dialect;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;

pub struct Options {
    pub dialect: Dialect,
    pub script: Option<PathBuf>,
    /// The tally, the markers of crashes and ACP's history.
    pub dir: PathBuf,
    /// Stands for the user's own folder: Claude's history goes in `.claude/projects` below it.
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub all: Vec<String>,
}

impl Options {
    pub fn from_env() -> Result<Self> { Self::read(std::env::args().skip(1).collect(), |k| std::env::var(k).ok()) }

    fn read(all: Vec<String>, env: impl Fn(&str) -> Option<String>) -> Result<Self> {
        let own = |name: &str| value(&all, &format!("--{name}")).or_else(|| env(&format!("LOAF_FAKE_{}", name.to_uppercase())));
        let dialect = match own("dialect").as_deref() {
            Some("claude") => Dialect::Claude,
            Some("acp") => Dialect::Acp,
            other => bail!("--dialect must be claude or acp, not {other:?}"),
        };
        // Never a default: a test that forgets it would write in a real folder.
        let dir = PathBuf::from(own("dir").context("--dir is missing: the folder for the tally and the history")?);
        let home = own("home").map_or_else(|| dir.join("home"), PathBuf::from);
        Ok(Self { dialect, script: own("script").map(PathBuf::from), dir, home, cwd: std::env::current_dir()?, all })
    }

    pub fn value(&self, name: &str) -> Option<String> { value(&self.all, name) }
    pub fn has(&self, name: &str) -> bool { self.all.iter().any(|a| a == name) }
}

/// `--name value` or `--name=value`.
fn value(all: &[String], name: &str) -> Option<String> {
    all.iter().enumerate().find_map(|(i, a)| if a == name { all.get(i + 1).cloned() } else { a.strip_prefix(name)?.strip_prefix('=').map(str::to_owned) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_win_over_the_environment_and_strange_ones_are_kept() {
        let all = ["--dialect=acp", "--dir", "d", "--model", "haiku"].map(String::from).to_vec();
        let o = Options::read(all, |k| (k == "LOAF_FAKE_DIALECT" || k == "LOAF_FAKE_SCRIPT").then(|| "claude".into())).unwrap();
        assert_eq!((o.dialect, o.script, o.home), (Dialect::Acp, Some("claude".into()), PathBuf::from("d").join("home")));
        assert_eq!(value(&o.all, "--model").as_deref(), Some("haiku"));
        assert!(Options::read(vec!["--dialect=acp".into()], |_| None).is_err());
    }
}
