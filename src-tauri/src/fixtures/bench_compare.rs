//! Compare two [`BenchReport`]s and flag p50 regressions.
//!
//! Two reports are only comparable when they describe the *same* database and
//! the *same* kind of build: [`compare_reports`] refuses (returns
//! [`CompareError`]) when `seed`, `batch_size`, `fixture_rows`, `os` or `arch`
//! differ between them, or when either side is not a release build
//! (`docs/BENCHMARKS.md` "Regression tracking"). `samples_per_measurement`,
//! `cpus` and `rustc` differences are recorded as notes instead — the pinned
//! toolchain bumps periodically and must not brick a scheduled comparison.
//!
//! Measurements are matched by name. A name present in the baseline but
//! missing from the candidate (or vice versa) is reported, never treated as a
//! failure: `query_bench` only emits the ingest rows when it rebuilds the
//! fixture, so a run that reuses an existing database legitimately omits them.

use std::fmt;

use super::bench::{BenchEnvironment, BenchReport, Measurement};

/// Which direction of change on a unit counts as an improvement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// A smaller number is better (durations, sizes): `ms`, `s`, `ms/file`, `MiB`.
    LowerIsBetter,
    /// A larger number is better (rates): any unit ending in `/s`.
    HigherIsBetter,
}

/// Units ending in `/s` (`rows/s`, `batches/s`, `nodes/s`, `MiB/s`) are
/// throughput, where higher is better. Everything else the harness emits
/// (`ms`, `s`, `ms/file`, `MiB`) is a cost, where lower is better.
pub fn direction_for_unit(unit: &str) -> Direction {
    if unit.ends_with("/s") {
        Direction::HigherIsBetter
    } else {
        Direction::LowerIsBetter
    }
}

/// Outcome of comparing one measurement's p50 across two reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowStatus {
    /// p50 moved in the good direction beyond the threshold.
    Improved,
    /// p50 stayed within the threshold band.
    Unchanged,
    /// p50 moved in the bad direction beyond the threshold.
    Regressed,
    /// `n == 1` on either side: a single observation, reported but never
    /// treated as a pass or a fail.
    Unsampled,
    /// The measurement exists in the baseline but not the candidate.
    MissingInCandidate,
    /// The measurement exists in the candidate but not the baseline.
    NewInCandidate,
}

/// One measurement's baseline vs. candidate comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct ComparisonRow {
    pub name: String,
    pub unit: String,
    pub baseline_p50: Option<f64>,
    pub candidate_p50: Option<f64>,
    pub delta_pct: Option<f64>,
    pub status: RowStatus,
}

/// The result of comparing two [`BenchReport`]s.
#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub threshold_pct: f64,
    pub rows: Vec<ComparisonRow>,
    pub notes: Vec<String>,
}

impl Comparison {
    /// Rows that regressed beyond the threshold.
    pub fn regressions(&self) -> impl Iterator<Item = &ComparisonRow> {
        self.rows
            .iter()
            .filter(|r| r.status == RowStatus::Regressed)
    }

    /// Whether any sampled measurement regressed beyond the threshold.
    pub fn has_regression(&self) -> bool {
        self.regressions().next().is_some()
    }

    /// Rows present on only one side.
    pub fn missing(&self) -> impl Iterator<Item = &ComparisonRow> {
        self.rows.iter().filter(|r| {
            matches!(
                r.status,
                RowStatus::MissingInCandidate | RowStatus::NewInCandidate
            )
        })
    }

    /// Print the comparison table to stdout, using the same 58-wide name
    /// column as [`BenchReport::print_table`].
    pub fn print_table(&self) {
        println!(
            "\n{:<58} {:>12} {:>12} {:>9}  status",
            "measurement", "baseline p50", "candidate p50", "delta %"
        );
        println!("{}", "-".repeat(112));
        for row in &self.rows {
            let baseline = row
                .baseline_p50
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "-".to_string());
            let candidate = row
                .candidate_p50
                .map(|v| format!("{v:.2}"))
                .unwrap_or_else(|| "-".to_string());
            let delta = row
                .delta_pct
                .map(|v| format!("{v:+.1}"))
                .unwrap_or_else(|| "-".to_string());
            println!(
                "{:<58} {:>12} {:>12} {:>9}  {:?}",
                row.name, baseline, candidate, delta, row.status
            );
        }
    }
}

/// Why two reports could not be compared.
#[derive(Debug, Clone, PartialEq)]
pub enum CompareError {
    /// A field that must match on both sides for the reports to describe the
    /// same database (or the same kind of build) does not.
    EnvironmentMismatch {
        field: &'static str,
        baseline: String,
        candidate: String,
    },
    /// One side is a debug build; its numbers are not comparable to a release
    /// build's.
    DebugProfile { which: &'static str },
    /// `threshold_pct` is not finite and positive.
    InvalidThreshold(f64),
}

impl fmt::Display for CompareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompareError::EnvironmentMismatch {
                field,
                baseline,
                candidate,
            } => write!(
                f,
                "environment mismatch on `{field}`: baseline={baseline}, candidate={candidate} — these reports do not describe the same database"
            ),
            CompareError::DebugProfile { which } => write!(
                f,
                "{which} report was built without --release; its numbers are not comparable"
            ),
            CompareError::InvalidThreshold(v) => {
                write!(f, "--threshold-pct must be a finite number > 0, got {v}")
            }
        }
    }
}

impl std::error::Error for CompareError {}

fn require_same<T: PartialEq + ToString>(
    field: &'static str,
    baseline: &T,
    candidate: &T,
) -> Result<(), CompareError> {
    if baseline == candidate {
        Ok(())
    } else {
        Err(CompareError::EnvironmentMismatch {
            field,
            baseline: baseline.to_string(),
            candidate: candidate.to_string(),
        })
    }
}

fn check_environment(
    baseline: &BenchEnvironment,
    candidate: &BenchEnvironment,
) -> Result<Vec<String>, CompareError> {
    if baseline.profile != "release" {
        return Err(CompareError::DebugProfile { which: "baseline" });
    }
    if candidate.profile != "release" {
        return Err(CompareError::DebugProfile { which: "candidate" });
    }
    require_same("seed", &baseline.seed, &candidate.seed)?;
    require_same("batch_size", &baseline.batch_size, &candidate.batch_size)?;
    require_same(
        "fixture_rows",
        &baseline.fixture_rows,
        &candidate.fixture_rows,
    )?;
    require_same("os", &baseline.os, &candidate.os)?;
    require_same("arch", &baseline.arch, &candidate.arch)?;

    let mut notes = Vec::new();
    if baseline.samples_per_measurement != candidate.samples_per_measurement {
        notes.push(format!(
            "samples_per_measurement differs: baseline={}, candidate={}",
            baseline.samples_per_measurement, candidate.samples_per_measurement
        ));
    }
    if baseline.cpus != candidate.cpus {
        notes.push(format!(
            "cpus differs: baseline={:?}, candidate={:?}",
            baseline.cpus, candidate.cpus
        ));
    }
    if baseline.rustc != candidate.rustc {
        notes.push(format!(
            "rustc differs: baseline={:?}, candidate={:?}",
            baseline.rustc, candidate.rustc
        ));
    }
    Ok(notes)
}

fn compare_measurement(
    threshold_pct: f64,
    baseline: &Measurement,
    candidate: &Measurement,
) -> ComparisonRow {
    let baseline_p50 = Some(baseline.p50);
    let candidate_p50 = Some(candidate.p50);

    if baseline.n <= 1 || candidate.n <= 1 {
        return ComparisonRow {
            name: baseline.name.clone(),
            unit: baseline.unit.clone(),
            baseline_p50,
            candidate_p50,
            delta_pct: None,
            status: RowStatus::Unsampled,
        };
    }

    if baseline.p50 == 0.0 || !baseline.p50.is_finite() || !candidate.p50.is_finite() {
        return ComparisonRow {
            name: baseline.name.clone(),
            unit: baseline.unit.clone(),
            baseline_p50,
            candidate_p50,
            delta_pct: None,
            status: RowStatus::Unchanged,
        };
    }

    let delta_pct = (candidate.p50 - baseline.p50) / baseline.p50 * 100.0;
    let status = match direction_for_unit(&baseline.unit) {
        Direction::LowerIsBetter => {
            if delta_pct > threshold_pct {
                RowStatus::Regressed
            } else if delta_pct < -threshold_pct {
                RowStatus::Improved
            } else {
                RowStatus::Unchanged
            }
        }
        Direction::HigherIsBetter => {
            if delta_pct < -threshold_pct {
                RowStatus::Regressed
            } else if delta_pct > threshold_pct {
                RowStatus::Improved
            } else {
                RowStatus::Unchanged
            }
        }
    };

    ComparisonRow {
        name: baseline.name.clone(),
        unit: baseline.unit.clone(),
        baseline_p50,
        candidate_p50,
        delta_pct: Some(delta_pct),
        status,
    }
}

/// Compare `candidate` against `baseline`, flagging any p50 that moved past
/// `threshold_pct` in the wrong direction for its unit.
///
/// Refuses (returns `Err`) when the two reports do not describe the same
/// database — see the module docs — or when `threshold_pct` is not finite and
/// positive. Otherwise always returns `Ok`, even when every measurement is
/// missing on one side; check [`Comparison::has_regression`] for pass/fail.
pub fn compare_reports(
    baseline: &BenchReport,
    candidate: &BenchReport,
    threshold_pct: f64,
) -> Result<Comparison, CompareError> {
    if !threshold_pct.is_finite() || threshold_pct <= 0.0 {
        return Err(CompareError::InvalidThreshold(threshold_pct));
    }

    let mut notes = check_environment(&baseline.environment, &candidate.environment)?;

    let mut rows = Vec::new();
    for b in &baseline.measurements {
        match candidate.measurements.iter().find(|c| c.name == b.name) {
            Some(c) => rows.push(compare_measurement(threshold_pct, b, c)),
            None => rows.push(ComparisonRow {
                name: b.name.clone(),
                unit: b.unit.clone(),
                baseline_p50: Some(b.p50),
                candidate_p50: None,
                delta_pct: None,
                status: RowStatus::MissingInCandidate,
            }),
        }
    }
    for c in &candidate.measurements {
        if !baseline.measurements.iter().any(|b| b.name == c.name) {
            rows.push(ComparisonRow {
                name: c.name.clone(),
                unit: c.unit.clone(),
                baseline_p50: None,
                candidate_p50: Some(c.p50),
                delta_pct: None,
                status: RowStatus::NewInCandidate,
            });
        }
    }

    if rows
        .iter()
        .any(|r| r.delta_pct.is_none() && matches!(r.status, RowStatus::Unchanged))
    {
        notes.push("some p50 values were not finite or the baseline p50 was 0; delta% could not be computed for those rows".to_string());
    }

    Ok(Comparison {
        threshold_pct,
        rows,
        notes,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn env() -> BenchEnvironment {
        BenchEnvironment {
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
            cpus: Some(8),
            rustc: None,
            profile: "release".to_string(),
            fixture_rows: 2_000_001,
            seed: super::super::bench::BENCH_SEED,
            batch_size: super::super::bench::BENCH_BATCH_SIZE,
            samples_per_measurement: 20,
            rss_available: false,
        }
    }

    fn m(name: &str, unit: &str, n: usize, p50: f64) -> Measurement {
        Measurement {
            name: name.to_string(),
            unit: unit.to_string(),
            n,
            p50,
            p95: p50,
            min: p50,
            max: p50,
            mean: p50,
            note: None,
        }
    }

    fn report(env: BenchEnvironment, measurements: Vec<Measurement>) -> BenchReport {
        BenchReport {
            environment: env,
            measurements,
        }
    }

    #[test]
    fn environment_mismatch_refuses_to_compare() {
        let baseline = report(env(), vec![]);

        let mut seed = env();
        seed.seed = 2027;
        assert!(matches!(
            compare_reports(&baseline, &report(seed, vec![]), 20.0),
            Err(CompareError::EnvironmentMismatch { field: "seed", .. })
        ));

        let mut rows = env();
        rows.fixture_rows = 1;
        assert!(matches!(
            compare_reports(&baseline, &report(rows, vec![]), 20.0),
            Err(CompareError::EnvironmentMismatch {
                field: "fixture_rows",
                ..
            })
        ));

        let mut batch = env();
        batch.batch_size = 1;
        assert!(matches!(
            compare_reports(&baseline, &report(batch, vec![]), 20.0),
            Err(CompareError::EnvironmentMismatch {
                field: "batch_size",
                ..
            })
        ));

        let mut os = env();
        os.os = "linux".to_string();
        assert!(matches!(
            compare_reports(&baseline, &report(os, vec![]), 20.0),
            Err(CompareError::EnvironmentMismatch { field: "os", .. })
        ));

        let mut arch = env();
        arch.arch = "aarch64".to_string();
        assert!(matches!(
            compare_reports(&baseline, &report(arch, vec![]), 20.0),
            Err(CompareError::EnvironmentMismatch { field: "arch", .. })
        ));
    }

    #[test]
    fn debug_profile_refuses_to_compare() {
        let baseline = report(env(), vec![]);
        let mut debug = env();
        debug.profile = "debug".to_string();
        assert!(matches!(
            compare_reports(&baseline, &report(debug, vec![]), 20.0),
            Err(CompareError::DebugProfile { which: "candidate" })
        ));
    }

    #[test]
    fn non_positive_threshold_is_an_error() {
        let baseline = report(env(), vec![]);
        let candidate = report(env(), vec![]);
        assert!(matches!(
            compare_reports(&baseline, &candidate, 0.0),
            Err(CompareError::InvalidThreshold(_))
        ));
        assert!(matches!(
            compare_reports(&baseline, &candidate, -5.0),
            Err(CompareError::InvalidThreshold(_))
        ));
        assert!(matches!(
            compare_reports(&baseline, &candidate, f64::NAN),
            Err(CompareError::InvalidThreshold(_))
        ));
    }

    #[test]
    fn p50_beyond_threshold_on_a_cost_unit_is_a_regression() {
        let baseline = report(env(), vec![m("q", "ms", 20, 100.0)]);
        let candidate = report(env(), vec![m("q", "ms", 20, 125.0)]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::Regressed);
        assert!(cmp.has_regression());
        assert!((cmp.rows[0].delta_pct.unwrap() - 25.0).abs() < 1e-9);
    }

    #[test]
    fn p50_within_threshold_is_unchanged() {
        let baseline = report(env(), vec![m("q", "ms", 20, 100.0)]);
        let candidate = report(env(), vec![m("q", "ms", 20, 110.0)]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::Unchanged);
        assert!(!cmp.has_regression());
    }

    #[test]
    fn throughput_units_regress_when_they_drop() {
        assert_eq!(direction_for_unit("rows/s"), Direction::HigherIsBetter);
        assert_eq!(direction_for_unit("MiB/s"), Direction::HigherIsBetter);
        assert_eq!(direction_for_unit("ms/file"), Direction::LowerIsBetter);

        let baseline = report(env(), vec![m("write", "rows/s", 20, 40_000.0)]);
        let dropped = report(env(), vec![m("write", "rows/s", 20, 30_000.0)]);
        let cmp = compare_reports(&baseline, &dropped, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::Regressed);

        let raised = report(env(), vec![m("write", "rows/s", 20, 50_000.0)]);
        let cmp = compare_reports(&baseline, &raised, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::Improved);
    }

    #[test]
    fn an_improvement_passes() {
        let baseline = report(env(), vec![m("q", "ms", 20, 100.0)]);
        let candidate = report(env(), vec![m("q", "ms", 20, 50.0)]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::Improved);
        assert!(!cmp.has_regression());
    }

    #[test]
    fn missing_measurement_warns_but_does_not_fail() {
        let baseline = report(env(), vec![m("db write throughput", "rows/s", 1, 40_000.0)]);
        let candidate = report(env(), vec![]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::MissingInCandidate);
        assert!(!cmp.has_regression());
        assert_eq!(cmp.missing().count(), 1);

        let baseline = report(env(), vec![]);
        let candidate = report(env(), vec![m("db write throughput", "rows/s", 1, 40_000.0)]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::NewInCandidate);
        assert!(!cmp.has_regression());
    }

    #[test]
    fn single_observation_rows_never_fail() {
        let baseline = report(env(), vec![m("build", "ms", 1, 10.0)]);
        let candidate = report(env(), vec![m("build", "ms", 1, 100.0)]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert_eq!(cmp.rows[0].status, RowStatus::Unsampled);
        assert!(!cmp.has_regression());
    }

    #[test]
    fn rustc_or_sample_count_differences_are_notes_not_errors() {
        let baseline = report(env(), vec![]);
        let mut candidate_env = env();
        candidate_env.samples_per_measurement = 50;
        candidate_env.rustc = Some("rustc 1.98.0".to_string());
        let candidate = report(candidate_env, vec![]);
        let cmp = compare_reports(&baseline, &candidate, 20.0).unwrap();
        assert!(!cmp.notes.is_empty());
    }
}
