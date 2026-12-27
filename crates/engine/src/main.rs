//! `loaf-engine`: runs the chats without a window. Its settings are in `loaf_engine::Options`; it logs to `engine.log` in its data folder.
#![windows_subsystem = "windows"]

fn main() -> anyhow::Result<()> {
    // Without a window nobody sees the error itself.
    run().inspect_err(|e| { tracing::error!("the engine can't run: {e:#}"); loaf_engine::tell(e); })
}

fn run() -> anyhow::Result<()> {
    let o = loaf_engine::Options::from_env()?;
    std::fs::create_dir_all(&o.data)?;
    let log = o.data.join("engine.log");
    if std::fs::metadata(&log).is_ok_and(|m| m.len() > 5 << 20) { std::fs::rename(&log, log.with_extension("old.log")).ok(); }
    let file = std::fs::File::options().create(true).append(true).open(&log)?;
    let level = tracing_subscriber::EnvFilter::try_from_env("LOAF_LOG").unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(level).with_ansi(false).with_writer(std::sync::Mutex::new(file)).init();
    loaf_engine::run(o)
}
