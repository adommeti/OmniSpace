//! Shared benchmark harness for the 2M-row fixture (TEST_STRATEGY.md §5, §6).
//!
//! Three separate benchmarks describe "the 2M fixture": the `query_bench`
//! example, the ignored `two_million_row_fixture_answers_the_explorer_request_set_bounded`
//! query test, and the ignored `two_million_record_mock_scan_streams_with_flat_memory`
//! pipeline test. Before this module each picked its own seed (2026 / 7 / 1) and
//! its own batch size (5000 / 2000 / 2000), so their numbers described three
//! *different* databases and could not be compared or added up. Everything that
//! defines "which database" now lives here, and all three import it.
//!
//! The module carries no dependency on `db`, `query` or `scan` — it is pure
//! measurement plumbing, so an integration test can use it without dragging the
//! example's imports along.
//!
//! ## Running
//!
//! ```text
//! cargo run --release --example query_bench
//! OMNISPACE_BENCH_SAMPLES=50 OMNISPACE_BENCH_JSON=bench.json \
//!     cargo run --release --example query_bench
//! ```
//!
//! Environment:
//! * `OMNISPACE_BENCH_DIR` — where the generated database lives (default
//!   `$CARGO_MANIFEST_DIR/target/fixtures`). ~600 MiB at 2M rows.
//! * `OMNISPACE_BENCH_SAMPLES` — measured runs per query (default 20).
//! * `OMNISPACE_BENCH_JSON` — write the machine-readable report here.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// The one seed every 2M-row benchmark uses.
///
/// The generator is deterministic in the seed alone (proven by
/// `deterministic_and_consistent_with_manifest`), so the seed *is* the identity
/// of the database: its size distribution, its owner skew, its directory
/// fan-out and therefore how many rows every benchmark query touches. Two
/// benchmarks on two seeds produce two unrelated numbers that merely look
/// comparable. Keep this constant fixed; changing it invalidates every recorded
/// figure in `docs/BENCHMARKS.md`, which is why [`fixture_path`] stamps the seed
/// into the filename.
pub const BENCH_SEED: u64 = 2026;

/// Records per batch handed to the sink, for every benchmark.
///
/// This is deliberately the production default (`ScanResourceConfig::batch_size`
/// in `src/scan/config.rs`), not a number tuned to make the benchmark look
/// good. A benchmark run at a batch size the product never ships measures a
/// configuration nobody will experience — larger batches trade memory for
/// fewer transactions, and the shipped trade-off is the one worth tracking.
pub const BENCH_BATCH_SIZE: usize = 2_000;

/// Default measured runs per query when `OMNISPACE_BENCH_SAMPLES` is unset.
const DEFAULT_SAMPLES: usize = 20;

/// Directory holding generated fixture databases.
///
/// `OMNISPACE_BENCH_DIR` wins so a run can put ~600 MiB somewhere other than the
/// build tree; otherwise `target/fixtures/`, which is git-ignored.
pub fn bench_dir() -> PathBuf {
    match std::env::var_os("OMNISPACE_BENCH_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("fixtures"),
    }
}

/// Path of the cached fixture database for `rows` total rows.
///
/// The seed is part of the filename on purpose. The old name was
/// `bench-{rows}.db`, so changing the seed silently reused the previous seed's
/// database — the run reported new-seed numbers measured against old-seed data,
/// with nothing on screen to say so. A seed change now simply misses the cache.
pub fn fixture_path(rows: u64) -> PathBuf {
    bench_dir().join(format!("bench-{rows}-s{BENCH_SEED}.db"))
}

/// Scan id stored inside (and used to locate) the fixture database.
///
/// Matches [`fixture_path`]'s file stem so a locator that maps
/// `scan_id -> <dir>/<scan_id>.db` and one that returns a fixed path both reach
/// the same file.
pub fn scan_id_for(rows: u64) -> String {
    format!("bench-{rows}-s{BENCH_SEED}")
}

/// Measured runs per query, from `OMNISPACE_BENCH_SAMPLES` (min 1).
///
/// A warmup run is expected to be executed and *excluded* by the caller: the
/// first execution of a query pays for page-cache misses and SQLite statement
/// preparation, which is a real cost but not the steady-state cost this
/// benchmark tracks.
pub fn sample_count() -> usize {
    std::env::var("OMNISPACE_BENCH_SAMPLES")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(DEFAULT_SAMPLES)
        .max(1)
}

/// A collected set of measurements in one unit.
///
/// Percentiles use the **nearest-rank** method: the p-th percentile is the value
/// at 1-based rank `ceil(p/100 × N)` of the ascending-sorted samples. It returns
/// an actual observed sample rather than interpolating between two, which is the
/// honest choice at the sample counts used here.
///
/// Be careful reading p95. At the default N=20 the p95 is simply the 19th of 20
/// sorted samples — it is the second-worst run, not a converged tail estimate.
/// Treat it as "a slow run looked like this" and raise `OMNISPACE_BENCH_SAMPLES`
/// if the tail is what you actually care about.
#[derive(Debug, Clone, Default)]
pub struct Samples {
    values: Vec<f64>,
}

impl Samples {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a duration, stored as milliseconds.
    pub fn record(&mut self, d: Duration) {
        self.values.push(d.as_secs_f64() * 1_000.0);
    }

    /// Record a raw value for non-duration units (rows/s, MB/s, bytes).
    pub fn record_value(&mut self, v: f64) {
        self.values.push(v);
    }

    pub fn count(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    fn sorted(&self) -> Vec<f64> {
        let mut v = self.values.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        v
    }

    /// Nearest-rank percentile. `p` in 0.0..=100.0.
    fn percentile(&self, p: f64) -> f64 {
        let sorted = self.sorted();
        if sorted.is_empty() {
            return f64::NAN;
        }
        let n = sorted.len();
        // 1-based rank, clamped into 1..=n; index is rank - 1.
        let rank = ((p / 100.0) * n as f64).ceil().max(1.0);
        let idx = (rank as usize).min(n) - 1;
        sorted.get(idx).copied().unwrap_or(f64::NAN)
    }

    pub fn p50(&self) -> f64 {
        self.percentile(50.0)
    }

    pub fn p95(&self) -> f64 {
        self.percentile(95.0)
    }

    pub fn min(&self) -> f64 {
        self.sorted().first().copied().unwrap_or(f64::NAN)
    }

    pub fn max(&self) -> f64 {
        self.sorted().last().copied().unwrap_or(f64::NAN)
    }

    pub fn mean(&self) -> f64 {
        if self.values.is_empty() {
            return f64::NAN;
        }
        self.values.iter().sum::<f64>() / self.values.len() as f64
    }
}

/// Resident set size of this process, in bytes.
///
/// Returns `None` wherever a trustworthy number cannot be obtained, and never
/// estimates one. The crate sets `unsafe_code = "deny"` at package level, which
/// covers examples and tests too, so `task_info` / `GetProcessMemoryInfo` are
/// out of reach; on unix this shells out to `ps -o rss=` (KiB) instead, which
/// costs a fork per call but adds no dependency and no `unsafe`. On Windows
/// there is no equivalent no-unsafe route, so memory is reported as unmeasured
/// rather than guessed.
///
/// Note this is process RSS, so it includes the SQLite page cache and the
/// allocator's retained arenas — it is the working set a user's machine sees,
/// which is what `PRD.md` §"~500 MB" is about, not a measure of live Rust heap.
#[cfg(unix)]
pub fn rss_bytes() -> Option<u64> {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let kib: u64 = text.trim().parse().ok()?;
    Some(kib.saturating_mul(1024))
}

#[cfg(not(unix))]
pub fn rss_bytes() -> Option<u64> {
    // No unsafe-free path to GetProcessMemoryInfo. Unmeasured beats fabricated.
    None
}

/// Print a loud warning when the binary was built without optimisation.
///
/// A debug build of this code is roughly an order of magnitude slower and the
/// ratios between queries shift as well, so debug numbers are not merely scaled
/// — they rank the queries differently. Returns `true` when the build is a
/// release build.
pub fn assert_release_build() -> bool {
    if cfg!(debug_assertions) {
        eprintln!("###############################################################");
        eprintln!("## WARNING: debug build. These numbers are MEANINGLESS.      ##");
        eprintln!("## Re-run with --release before recording anything.          ##");
        eprintln!("###############################################################");
        false
    } else {
        true
    }
}

/// The machine and build a report was produced on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchEnvironment {
    pub os: String,
    pub arch: String,
    /// `std::thread::available_parallelism`, or `null` if it could not be read.
    pub cpus: Option<usize>,
    /// `rustc --version` of the compiler on PATH. The repo pins the toolchain
    /// (`rust-toolchain.toml`, ADR-011) and rustup honours that pin for both the
    /// build and this call, so under rustup it is the compiler that built this
    /// binary. A non-rustup cargo can make the two differ.
    pub rustc: Option<String>,
    /// `"release"` or `"debug"`, inferred from `debug_assertions`.
    pub profile: String,
    pub fixture_rows: u64,
    pub seed: u64,
    pub batch_size: usize,
    pub samples_per_measurement: usize,
    /// False when [`rss_bytes`] cannot produce a number on this platform.
    pub rss_available: bool,
}

impl BenchEnvironment {
    pub fn detect(fixture_rows: u64) -> Self {
        Self {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            cpus: std::thread::available_parallelism().ok().map(|n| n.get()),
            rustc: rustc_version(),
            profile: if cfg!(debug_assertions) {
                "debug".to_string()
            } else {
                "release".to_string()
            },
            fixture_rows,
            seed: BENCH_SEED,
            batch_size: BENCH_BATCH_SIZE,
            samples_per_measurement: sample_count(),
            rss_available: rss_bytes().is_some(),
        }
    }
}

fn rustc_version() -> Option<String> {
    let out = std::process::Command::new("rustc")
        .arg("--version")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// One named measurement, summarised.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub name: String,
    pub unit: String,
    pub n: usize,
    pub p50: f64,
    pub p95: f64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A full benchmark run: what machine, and what it measured.
///
/// Serialises to JSON so a CI job can diff runs instead of a human eyeballing
/// stdout (TEST_STRATEGY.md §"regression thresholds or dedicated benchmark
/// jobs"). It also deserialises, so a saved report can be read back and
/// compared against another one — see [`crate::fixtures::bench_compare`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchReport {
    pub environment: BenchEnvironment,
    pub measurements: Vec<Measurement>,
}

impl BenchReport {
    pub fn new(fixture_rows: u64) -> Self {
        Self {
            environment: BenchEnvironment::detect(fixture_rows),
            measurements: Vec::new(),
        }
    }

    /// Summarise a sample set under `name`.
    pub fn push(&mut self, name: &str, unit: &str, samples: &Samples) {
        self.push_noted(name, unit, samples, None);
    }

    pub fn push_noted(&mut self, name: &str, unit: &str, samples: &Samples, note: Option<&str>) {
        self.measurements.push(Measurement {
            name: name.to_string(),
            unit: unit.to_string(),
            n: samples.count(),
            p50: samples.p50(),
            p95: samples.p95(),
            min: samples.min(),
            max: samples.max(),
            mean: samples.mean(),
            note: note.map(str::to_string),
        });
    }

    /// Record a one-shot number (a fixture build, an RSS reading) where p50/p95
    /// are the value itself and `n` is 1. Kept in the same list so the JSON has
    /// one shape, but `n: 1` marks it as un-sampled.
    pub fn push_single(&mut self, name: &str, unit: &str, value: f64, note: Option<&str>) {
        let mut s = Samples::new();
        s.record_value(value);
        self.push_noted(name, unit, &s, note);
    }

    /// Print the measurement table to stdout.
    pub fn print_table(&self) {
        println!(
            "\n{:<58} {:>11} {:>11} {:>11} {:>4}  unit",
            "measurement", "p50", "p95", "max", "n"
        );
        println!("{}", "-".repeat(112));
        for m in &self.measurements {
            println!(
                "{:<58} {:>11.2} {:>11.2} {:>11.2} {:>4}  {}",
                m.name, m.p50, m.p95, m.max, m.n, m.unit
            );
            if let Some(note) = &m.note {
                println!("{:61}note: {note}", "");
            }
        }
    }

    /// Write the JSON report to `OMNISPACE_BENCH_JSON` if that variable is set.
    /// Returns the path written, or `None` when unset. Errors are reported on
    /// stderr rather than propagated: failing to write the report must not
    /// invalidate a benchmark run that already completed.
    pub fn write_json_if_requested(&self) -> Option<PathBuf> {
        let path = PathBuf::from(std::env::var_os("OMNISPACE_BENCH_JSON")?);
        match serde_json::to_string_pretty(self) {
            Ok(json) => match std::fs::write(&path, json) {
                Ok(()) => Some(path),
                Err(e) => {
                    eprintln!("could not write {}: {e}", path.display());
                    None
                }
            },
            Err(e) => {
                eprintln!("could not serialise bench report: {e}");
                None
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_percentiles_return_observed_samples() {
        let mut s = Samples::new();
        for v in 1..=100 {
            s.record_value(f64::from(v));
        }
        assert_eq!(s.count(), 100);
        // Nearest rank: p50 -> rank 50, p95 -> rank 95 (1-based).
        assert_eq!(s.p50(), 50.0);
        assert_eq!(s.p95(), 95.0);
        assert_eq!(s.min(), 1.0);
        assert_eq!(s.max(), 100.0);
        assert_eq!(s.mean(), 50.5);
    }

    #[test]
    fn percentiles_of_one_sample_are_that_sample_and_never_panic() {
        let mut s = Samples::new();
        s.record(Duration::from_millis(7));
        assert_eq!(s.p50(), 7.0);
        assert_eq!(s.p95(), 7.0);
        assert_eq!(s.min(), s.max());

        // Empty is NaN, not a panic and not a fabricated zero.
        let empty = Samples::new();
        assert!(empty.p50().is_nan());
        assert!(empty.is_empty());
    }

    #[test]
    fn the_fixture_path_carries_the_seed_so_a_seed_change_misses_the_cache() {
        let path = fixture_path(2_000_001);
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(name, format!("bench-2000001-s{BENCH_SEED}.db"));
        // The scan id is the stem, so both locator styles find the same file.
        assert_eq!(format!("{}.db", scan_id_for(2_000_001)), name);
    }

    #[test]
    fn sample_count_is_at_least_one() {
        // Reads the ambient environment; whatever it is, it is usable.
        assert!(sample_count() >= 1);
    }

    #[test]
    fn a_report_round_trips_through_json() {
        let mut report = BenchReport::new(3);
        let mut single = Samples::new();
        single.record_value(1.5);
        report.push_noted("x", "ms", &single, None);
        let mut noted = Samples::new();
        noted.record_value(2.0);
        noted.record_value(4.0);
        report.push_noted("y", "rows/s", &noted, Some("n"));

        let json = serde_json::to_string(&report).unwrap();
        let round_tripped: BenchReport = serde_json::from_str(&json).unwrap();
        assert_eq!(report, round_tripped);
    }
}
