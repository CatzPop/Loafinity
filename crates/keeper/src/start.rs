//! For the engine: starting a keeper so that it lives on without the engine.

use crate::{launch::launch, spawn::may_run, together::Together};
use loaf_core::keeper::KeeperSpec;
use std::{env::consts::EXE_SUFFIX, fs::{self, DirBuilder, OpenOptions}, hash::Hasher, io::{self, Write}, path::{Path, PathBuf, absolute}};

/// Puts a copy of the keeper's program in `folder`, once per version, and gives its path. On Windows a running keeper keeps its file
/// locked, so it runs from the copy and the app itself can be replaced. Copies of other versions go; on Windows not those a keeper still runs from.
/// Elsewhere that one runs on without its file.
pub fn place(folder: &Path, program: &Path) -> io::Result<PathBuf> {
    let bytes = fs::read(program)?;
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(&bytes);
    let name = format!("loaf-keeper-{:016x}{EXE_SUFFIX}", hash.finish());
    let copy = folder.join(&name);
    make_folder(folder)?;
    if fs::read(&copy).ok().as_ref() != Some(&bytes) || !may_run(&copy) {
        // First under another name, so a half copy is never started.
        let half = folder.join(format!("{name}.{}.tmp", std::process::id()));
        write_new(&half, &bytes, 0o700).and_then(|()| fs::rename(&half, &copy)).inspect_err(|_| { fs::remove_file(&half).ok(); })?;
    }
    for e in fs::read_dir(folder)?.flatten() {
        let other = e.file_name();
        if other.to_string_lossy().starts_with("loaf-keeper-") && other != *name { fs::remove_file(e.path()).ok(); }
    }
    Ok(copy)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Started {
    pub pid: u32,
    /// `false`: whatever started the engine may take the keeper down with it, and the system doesn't let us prevent it.
    pub free: bool,
}

/// How an engine starts its keepers: the program, usually from [`place`], and what their agents share.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program { pub path: PathBuf, pub together: Option<Together> }
impl Program {
    /// As [`start`] does.
    pub fn start(&self, spec: &Path) -> io::Result<Started> { launch(&absolute(&self.path)?, &absolute(spec)?, self.together.as_ref()) }
}

/// Starts a keeper with a [`loaf_core::keeper::KeeperSpec`] in a file. The keeper deletes the file once it has read it, because it can hold keys.
///
/// Then connect to its pipe. When nobody answers there and there is no log either, [`why_not_started`] tells more.
pub fn start(program: &Path, spec: &Path) -> io::Result<Started> { launch(&absolute(program)?, &absolute(spec)?, None) }

/// Writes the file for [`start`] so that no other user can read it at any time.
pub fn write_spec(file: &Path, spec: &KeeperSpec) -> io::Result<()> { write_new(file, &serde_json::to_vec(spec)?, 0o600) }

/// In place of what is there. `mode`: who may do what with it on Mac and Linux, from its first instant; on Windows the folder decides.
pub(crate) fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    match fs::remove_file(path) { Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e), _ => {} }
    with_mode(OpenOptions::new().write(true).create_new(true), mode).open(path)?.write_all(bytes)
}

pub(crate) fn with_mode(o: &mut OpenOptions, mode: u32) -> &mut OpenOptions {
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(o, mode);
    #[cfg(windows)]
    let _ = mode;
    o
}

/// Those it makes are closed to other users.
pub(crate) fn make_folder(path: &Path) -> io::Result<()> {
    let mut b = DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.recursive(true).create(path)
}

pub(crate) fn failed_file(spec: &Path) -> PathBuf { spec.with_extension("failed") }

/// What a keeper left behind that couldn't even begin its log.
pub fn why_not_started(spec: &Path) -> Option<String> { fs::read_to_string(failed_file(spec)).ok() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_per_version() {
        let dir = tempfile::tempdir().unwrap();
        let (exe, bin) = (dir.path().join("k.exe"), dir.path().join("bin"));
        fs::write(&exe, "one").unwrap();
        let one = place(&bin, &exe).unwrap();
        assert_eq!((fs::read_to_string(&one).unwrap(), place(&bin, &exe).unwrap()), ("one".into(), one.clone()));
        fs::write(&one, "damaged").unwrap();
        assert_eq!(fs::read_to_string(place(&bin, &exe).unwrap()).unwrap(), "one");
        fs::write(&exe, "two").unwrap();
        let two = place(&bin, &exe).unwrap();
        assert!(two != one && !one.exists());
        assert_eq!(fs::read_dir(&bin).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_may_run_and_the_rest_is_for_this_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let (exe, bin, spec) = (dir.path().join("k"), dir.path().join("bin"), dir.path().join("spec"));
        fs::write(&exe, "one").unwrap();
        let copy = place(&bin, &exe).unwrap();
        assert_eq!((mode(&bin), mode(&copy)), (0o700, 0o700));
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(mode(&place(&bin, &exe).unwrap()), 0o700, "one that may not run is made again");
        // Also over one that others could read.
        fs::write(&spec, "").unwrap();
        fs::set_permissions(&spec, fs::Permissions::from_mode(0o644)).unwrap();
        let s = KeeperSpec { run: loaf_core::ids::RunId::new(), chat: loaf_core::ids::ChatId::new(), launch: Default::default(), log: dir.path().join("logs").join("log"), pipe: "none".into() };
        write_spec(&spec, &s).unwrap();
        assert_eq!((mode(&spec), serde_json::from_slice::<KeeperSpec>(&fs::read(&spec).unwrap()).unwrap()), (0o600, s.clone()));
        crate::log::Log::create(&s.log).unwrap();
        assert_eq!((mode(&s.log), mode(s.log.parent().unwrap())), (0o600, 0o700));
    }
}
