//! Compare two `OMNISPACE_BENCH_JSON` reports and fail on p50 regression.
//!
//! ```text
//! cargo run --release --example bench_compare -- baseline.json candidate.json
//! cargo run --release --example bench_compare -- baseline.json candidate.json --threshold-pct 10
//! ```
//!
//! Two reports are "comparable" when they describe the same fixture database
//! built the same way: same `seed`, `batch_size`, `fixture_rows`, `os`, `arch`,
//! and both built `--release`. `samples_per_measurement`, `cpus` and `rustc`
//! may differ; such differences are printed as notes rather than refused.
//! Measurements are matched by name — one present on only one side is printed
//! as missing/new, not treated as a failure. See
//! `omnispace_lib::fixtures::bench_compare` for the full comparison rules, and
//! `docs/BENCHMARKS.md` "Regression tracking" for how this fits the Windows
//! benchmark workflow.
//!
//! Exit codes:
//! * `0` — no measurement regressed beyond the threshold.
//! * `1` — at least one measurement's p50 regressed beyond the threshold.
//! * `2` — usage error, a file could not be read or parsed, or the two
//!   reports are not comparable (see above).

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use omnispace_lib::fixtures::bench::BenchReport;
use omnispace_lib::fixtures::bench_compare::{compare_reports, CompareError};

const DEFAULT_THRESHOLD_PCT: f64 = 20.0;

struct Args {
    baseline: PathBuf,
    candidate: PathBuf,
    threshold_pct: f64,
}

#[derive(Debug)]
enum CliError {
    Usage(String),
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    Compare(CompareError),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliError::Usage(msg) => write!(
                f,
                "{msg}\n\nusage: bench_compare <baseline.json> <candidate.json> [--threshold-pct N]"
            ),
            CliError::Io { path, source } => {
                write!(f, "could not read {}: {source}", path.display())
            }
            CliError::Parse { path, source } => write!(
                f,
                "could not parse {} as a bench report: {source}",
                path.display()
            ),
            CliError::Compare(e) => write!(f, "{e}"),
        }
    }
}

impl From<CompareError> for CliError {
    fn from(e: CompareError) -> Self {
        CliError::Compare(e)
    }
}

fn parse_args(mut argv: impl Iterator<Item = String>) -> Result<Args, CliError> {
    let mut positional = Vec::new();
    let mut threshold_pct = DEFAULT_THRESHOLD_PCT;
    while let Some(arg) = argv.next() {
        if arg == "--threshold-pct" {
            let value = argv
                .next()
                .ok_or_else(|| CliError::Usage("--threshold-pct needs a value".to_string()))?;
            threshold_pct = value
                .parse::<f64>()
                .map_err(|e| CliError::Usage(format!("--threshold-pct: {e}")))?;
        } else {
            positional.push(arg);
        }
    }
    if positional.len() != 2 {
        return Err(CliError::Usage(format!(
            "expected 2 positional arguments (baseline, candidate), got {}",
            positional.len()
        )));
    }
    let mut positional = positional.into_iter();
    Ok(Args {
        baseline: PathBuf::from(positional.next().unwrap_or_default()),
        candidate: PathBuf::from(positional.next().unwrap_or_default()),
        threshold_pct,
    })
}

fn load_report(path: &PathBuf) -> Result<BenchReport, CliError> {
    let text = std::fs::read_to_string(path).map_err(|source| CliError::Io {
        path: path.clone(),
        source,
    })?;
    serde_json::from_str(&text).map_err(|source| CliError::Parse {
        path: path.clone(),
        source,
    })
}

fn print_environment(label: &str, report: &BenchReport) {
    let env = &report.environment;
    println!(
        "{label}: os={} arch={} rustc={} profile={} fixture_rows={} seed={} batch_size={} samples={}",
        env.os,
        env.arch,
        env.rustc.as_deref().unwrap_or("unknown"),
        env.profile,
        env.fixture_rows,
        env.seed,
        env.batch_size,
        env.samples_per_measurement,
    );
}

struct RunOutcome {
    regressions: usize,
    threshold_pct: f64,
}

fn run(args: Args) -> Result<RunOutcome, CliError> {
    let baseline = load_report(&args.baseline)?;
    let candidate = load_report(&args.candidate)?;

    print_environment("baseline ", &baseline);
    print_environment("candidate", &candidate);

    let comparison = compare_reports(&baseline, &candidate, args.threshold_pct)?;
    comparison.print_table();
    if !comparison.notes.is_empty() {
        println!("\nnotes:");
        for note in &comparison.notes {
            println!("  - {note}");
        }
    }

    Ok(RunOutcome {
        regressions: comparison.regressions().count(),
        threshold_pct: comparison.threshold_pct,
    })
}

fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };

    match run(args) {
        Ok(outcome) if outcome.regressions > 0 => {
            println!(
                "\nREGRESSION: {} measurement(s) slower than {}% vs baseline",
                outcome.regressions, outcome.threshold_pct
            );
            ExitCode::from(1)
        }
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}
