//! Start-up recovery must only ever touch scans this process does not own
//! (PRD §12, ARCHITECTURE.md §7).
//!
//! Recovery labels non-terminal catalog rows `failed` and calls `finalize` on
//! their databases. Doing that to a *live* scan corrupts it: `finalize` builds
//! the rollups and flips `scan_metadata.state` to a terminal value, so the
//! still-growing scan starts reporting itself as complete with partial
//! aggregates, and the two writers contend for the same file.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use omnispace_lib::domain::{ScanOptions, ScanProfile, ScanTarget, TargetKind};
use omnispace_lib::fixtures::FixtureSpec;
use omnispace_lib::scan::{MockScanner, Scanner, StartScan};
use omnispace_lib::AppState;

/// Enough attempts to make the (previously ~10 %) interleaving overwhelmingly
/// likely if the catalog interlock regresses.
const ATTEMPTS: u64 = 40;

fn target(display_path: &str) -> ScanTarget {
    ScanTarget {
        internal_path: format!("\\\\?\\{display_path}"),
        display_path: display_path.into(),
        target_kind: TargetKind::LocalFolder,
        scan_profile: ScanProfile::Standard,
    }
}

#[test]
fn recovery_never_adopts_a_scan_that_is_starting_at_the_same_moment() {
    for attempt in 0..ATTEMPTS {
        let tmp = tempfile::tempdir().unwrap();
        let state = Arc::new(AppState::new(tmp.path().join("OmniSpace")).unwrap());

        // Exactly the start-up situation: recovery runs on its own thread while
        // the user starts a scan from the UI.
        let recovery = {
            let state = Arc::clone(&state);
            thread::spawn(move || state.recover_incomplete_scans().unwrap())
        };
        let started = {
            let state = Arc::clone(&state);
            thread::spawn(move || {
                let scanner: Arc<dyn Scanner> = Arc::new(
                    MockScanner::generated(FixtureSpec {
                        files: 400,
                        ..FixtureSpec::tiny(attempt)
                    })
                    .with_batch_delay(Duration::from_millis(1)),
                );
                state
                    .scans
                    .start_scan(StartScan {
                        target: target("D:\\Data"),
                        options: ScanOptions::default(),
                        display_name: "live".into(),
                        scanner,
                    })
                    .unwrap()
            })
        };

        let recovered = recovery.join().unwrap();
        let scan_id = started.join().unwrap().scan_id;
        assert!(
            !recovered.iter().any(|r| r.scan_id == scan_id),
            "attempt {attempt}: recovery adopted the live scan {scan_id} and finalized \
             the database its own writer was still committing to"
        );

        let state_after = state
            .scans
            .wait(&scan_id, Duration::from_secs(60))
            .expect("the scan finished");
        assert!(
            state_after.is_terminal(),
            "attempt {attempt}: {state_after:?}"
        );
    }
}
