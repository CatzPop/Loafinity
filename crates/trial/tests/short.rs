//! The short crash trial, about a minute: the check of every step that changes the engine, the keeper or a plug-in.

#[test]
fn nothing_is_lost_and_nothing_comes_twice() {
    let programs = std::path::Path::new(env!("CARGO_BIN_EXE_loaf-trial")).with_file_name("examples");
    let report = loaf_trial::run(&programs, (0..36).collect(), 6);
    assert!(report.failed.is_empty(), "{report}");
}
