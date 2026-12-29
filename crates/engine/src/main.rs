//! `loaf-engine`: runs the chats without a window. Its settings are in `loaf_engine::Options`; it logs to `engine.log` in its data folder.
#![windows_subsystem = "windows"]

mod log_file;

fn main() -> anyhow::Result<()> {
    // Without a window nobody sees the error itself.
    run().inspect_err(|e| { tracing::error!("the engine can't run: {e:#}"); loaf_engine::tell(e); })
}

fn run() -> anyhow::Result<()> {
    let o = loaf_engine::Options::from_env()?;
    loaf_keeper::make_folder(&o.data)?;
    let file = log_file::LogFile::open(o.data.join("engine.log"))?;
    let level = tracing_subscriber::EnvFilter::try_from_env("LOAF_LOG").unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt().with_env_filter(level).with_ansi(false).with_writer(std::sync::Mutex::new(file)).init();
    loaf_engine::run(o)
}
