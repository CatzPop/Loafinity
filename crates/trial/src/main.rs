//! `cargo build -p loaf-trial --bins --examples`, then `target/debug/loaf-trial --runs 500 --jobs 8`. A failed run names its number:
//! `--from <number> --runs 1 --times 20` plays the same plan again.

use clap::Parser;

#[derive(Parser)]
struct Cli {
    /// The first run; its number is the seed of its plan
    #[arg(long, default_value_t = 0)]
    from: u64,
    #[arg(long, default_value_t = 100)]
    runs: u64,
    /// So many side by side
    #[arg(long, default_value_t = 4)]
    jobs: usize,
    /// Each run so many times: a plan is the same each time, the timing isn't
    #[arg(long, default_value_t = 1)]
    times: u64,
    /// Writes there what never came up, a line each. For runs in parts: what is missing in each part is missing in all
    #[arg(long)]
    missing: Option<std::path::PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let c = Cli::parse();
    let programs = std::env::current_exe()?.with_file_name("examples");
    let report = loaf_trial::run(&programs, (0..c.times).flat_map(|_| c.from..c.from + c.runs).collect(), c.jobs);
    println!("{report}");
    if let Some(file) = c.missing { std::fs::write(file, report.missing().into_iter().map(|m| m + "\n").collect::<String>())?; }
    let missing = if c.runs >= 500 { report.missing() } else { vec![] };
    if !missing.is_empty() { println!("never came up: {missing:?}"); }
    std::process::exit(i32::from(!(report.failed.is_empty() && missing.is_empty())));
}
