//! Logical-volume enumeration ("what drives exist to point a scan at").
//!
//! Real Win32 enumeration lives in [`win32_volumes`] (Windows only, and the
//! only `unsafe` in this module — see ADR-005 for why unsafe stays isolated
//! to narrowly scoped adapters). Everywhere else there is deliberately no
//! enumerator: non-Windows is a development platform only (ADR-005), and
//! fabricating `C:`/`D:` here would make the Settings UI lie about what the
//! machine actually has.

#[cfg(windows)]
mod win32_volumes;

use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::AppResult;

/// Upper bound on how long one enumeration or lookup waits for the OS to
/// answer for a drive. The Win32 volume calls have no timeout of their own,
/// and a mapped drive whose server is unreachable can block them for the SMB
/// timeout (tens of seconds) — long enough to freeze the location picker.
/// Drives still unanswered at the deadline are reported as
/// [`unavailable_volume`] rather than awaited. Same non-Windows
/// reachability note as [`kind_for_drive_type`].
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Coarse classification of a logical drive, mirrored by the TypeScript
/// `VolumeKind` in `src/lib/tauri/dto/locations.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VolumeKind {
    Fixed,
    Removable,
    Mapped,
    Optical,
    Unknown,
}

/// A single logical drive as reported by `list_volumes` (PRD FR-101/FR-102).
/// Mirrors the TypeScript `VolumeInfo` in `src/lib/tauri/dto/locations.ts`
/// field-for-field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VolumeInfo {
    /// Root path, e.g. `C:\`.
    pub root_path: String,
    /// Single ASCII drive letter, e.g. `C`.
    pub drive_letter: String,
    pub kind: VolumeKind,
    /// Volume label; empty (not `None`) when unset.
    pub label: String,
    /// e.g. `NTFS`, `exFAT`; unset when not discoverable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem: Option<String>,
    /// `null` over the wire when unknown — distinct from "known to be zero".
    pub capacity_bytes: Option<u64>,
    pub free_bytes: Option<u64>,
    /// UNC target for mapped drives (`DRIVE_REMOTE`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_path: Option<String>,
    /// False when media is absent (empty optical drive) or a mapped drive is
    /// disconnected. `label`/`filesystem`/`capacity_bytes`/`free_bytes` are
    /// then best-effort and typically empty/`None`.
    pub ready: bool,
}

/// Map a raw `GetDriveTypeW` result to [`VolumeKind`]. Pure and testable on
/// every platform — the Win32 call itself is Windows-only, but the mapping
/// table is not.
///
/// `DRIVE_UNKNOWN` (0), `DRIVE_NO_ROOT_DIR` (1) and `DRIVE_RAMDISK` (6, only
/// ever returned via `SetVolumeMountPoint` combined with `GetDriveType`
/// documentation caveats) all collapse to [`VolumeKind::Unknown`]: none of
/// them describe a drive kind users should be offered as a scan target.
///
/// Only [`win32_volumes`] (Windows-only) calls this outside tests, so on
/// other platforms the plain `lib` target sees it as unreachable; it is
/// still compiled and exercised by the tests below on every platform.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn kind_for_drive_type(raw: u32) -> VolumeKind {
    match raw {
        3 => VolumeKind::Fixed,
        2 => VolumeKind::Removable,
        4 => VolumeKind::Mapped,
        5 => VolumeKind::Optical,
        _ => VolumeKind::Unknown,
    }
}

/// Build the canonical `X:\` root path and single-character drive letter for
/// an ASCII letter. Used by both the Windows enumerator and
/// [`volume_for_letter`]. Same non-Windows reachability note as
/// [`kind_for_drive_type`] above.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn root_path_for_letter(letter: char) -> (String, String) {
    let upper = letter.to_ascii_uppercase();
    (format!("{upper}:\\"), upper.to_string())
}

/// The entry reported for a drive whose probe did not answer within the
/// deadline: present (its letter is in `GetLogicalDrives`), but nothing else
/// about it is known. `ready: false` is what the UI and `validate_location`
/// already treat as "cannot scan this right now".
pub(crate) fn unavailable_volume(letter: char) -> VolumeInfo {
    let (root_path, drive_letter) = root_path_for_letter(letter);
    VolumeInfo {
        root_path,
        drive_letter,
        kind: VolumeKind::Unknown,
        label: String::new(),
        filesystem: None,
        capacity_bytes: None,
        free_bytes: None,
        remote_path: None,
        ready: false,
    }
}

/// Run `probe` for every letter concurrently, one worker thread each, and
/// wait at most `timeout` in total for the answers. Letters whose worker has
/// not reported by the deadline come back as [`unavailable_volume`]; their
/// threads are left to finish (and be discarded) on their own, since a
/// blocked Win32 call cannot be cancelled. Results keep the order of
/// `letters`. Platform-neutral so the deadline logic is tested on every
/// platform, even though only the Windows enumerator calls it in production.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn probe_within_deadline<F>(
    letters: &[char],
    timeout: Duration,
    probe: F,
) -> Vec<VolumeInfo>
where
    F: Fn(char) -> VolumeInfo + Send + Sync + 'static,
{
    let probe = Arc::new(probe);
    let deadline = Instant::now() + timeout;
    let receivers: Vec<(char, mpsc::Receiver<VolumeInfo>)> = letters
        .iter()
        .map(|&letter| {
            let (tx, rx) = mpsc::channel();
            let probe = Arc::clone(&probe);
            thread::spawn(move || {
                // The receiver is gone if we answered after the deadline;
                // the result is simply discarded then.
                let _ = tx.send(probe(letter));
            });
            (letter, rx)
        })
        .collect();
    receivers
        .into_iter()
        .map(|(letter, rx)| {
            let remaining = deadline.saturating_duration_since(Instant::now());
            rx.recv_timeout(remaining)
                .unwrap_or_else(|_| unavailable_volume(letter))
        })
        .collect()
}

/// All logical drives, ordered by drive letter ascending.
///
/// On Windows this walks `GetLogicalDrives()` and probes each present letter
/// (see [`win32_volumes`]). Per-drive probe failures (no media, a
/// disconnected mapped drive) are reported as `ready: false` entries, not
/// enumeration failures — only a failure of `GetLogicalDrives` itself is
/// surfaced as `Err`. Drives are probed concurrently and the whole call
/// returns within about [`PROBE_TIMEOUT`]; a drive still blocking the OS at
/// that point (a mapped drive to an unreachable server) is reported as
/// [`unavailable_volume`].
///
/// On non-Windows platforms this always returns an empty list (ADR-005):
/// there is no honest logical-drive concept to report here.
#[cfg(windows)]
pub fn list_volumes() -> AppResult<Vec<VolumeInfo>> {
    win32_volumes::list_volumes()
}

/// Non-Windows: no logical drives exist to enumerate (ADR-005). Always
/// `Ok(vec![])` — never fabricated `C:`/`D:` entries.
#[cfg(not(windows))]
pub fn list_volumes() -> AppResult<Vec<VolumeInfo>> {
    Ok(Vec::new())
}

/// Single volume by ASCII drive letter (case-insensitive). `Ok(None)` when no
/// such drive is present.
#[cfg(windows)]
pub fn volume_for_letter(letter: char) -> AppResult<Option<VolumeInfo>> {
    win32_volumes::volume_for_letter(letter)
}

/// Non-Windows: never `Some` (ADR-005) — see [`list_volumes`].
#[cfg(not(windows))]
pub fn volume_for_letter(_letter: char) -> AppResult<Option<VolumeInfo>> {
    Ok(None)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn sample() -> VolumeInfo {
        VolumeInfo {
            root_path: "C:\\".to_string(),
            drive_letter: "C".to_string(),
            kind: VolumeKind::Fixed,
            label: String::new(),
            filesystem: None,
            capacity_bytes: None,
            free_bytes: None,
            remote_path: None,
            ready: true,
        }
    }

    #[test]
    fn kind_maps_documented_drive_types() {
        assert_eq!(kind_for_drive_type(3), VolumeKind::Fixed);
        assert_eq!(kind_for_drive_type(2), VolumeKind::Removable);
        assert_eq!(kind_for_drive_type(4), VolumeKind::Mapped);
        assert_eq!(kind_for_drive_type(5), VolumeKind::Optical);
        // DRIVE_UNKNOWN, DRIVE_NO_ROOT_DIR, DRIVE_RAMDISK, and anything else
        // undocumented all collapse to Unknown.
        for raw in [0u32, 1, 6, 42] {
            assert_eq!(kind_for_drive_type(raw), VolumeKind::Unknown, "raw={raw}");
        }
    }

    #[test]
    fn kind_serialises_lowercase() {
        let cases = [
            (VolumeKind::Fixed, "\"fixed\""),
            (VolumeKind::Removable, "\"removable\""),
            (VolumeKind::Mapped, "\"mapped\""),
            (VolumeKind::Optical, "\"optical\""),
            (VolumeKind::Unknown, "\"unknown\""),
        ];
        for (kind, expected) in cases {
            assert_eq!(serde_json::to_string(&kind).unwrap(), expected);
        }
    }

    #[test]
    fn root_path_for_letter_uppercases_and_formats() {
        assert_eq!(
            root_path_for_letter('d'),
            ("D:\\".to_string(), "D".to_string())
        );
        assert_eq!(
            root_path_for_letter('E'),
            ("E:\\".to_string(), "E".to_string())
        );
    }

    #[test]
    fn serialises_camel_case_fields() {
        let json = serde_json::to_value(sample()).unwrap();
        assert_eq!(json["rootPath"], "C:\\");
        assert_eq!(json["driveLetter"], "C");
        assert_eq!(json["kind"], "fixed");
        assert_eq!(json["label"], "");
        assert_eq!(json["ready"], true);
    }

    #[test]
    fn none_optionals_serialise_per_field_contract() {
        let json = serde_json::to_value(sample()).unwrap();
        // filesystem/remotePath are Option<String> and omitted when None...
        assert!(json.get("filesystem").is_none());
        assert!(json.get("remotePath").is_none());
        // ...but capacityBytes/freeBytes are Option<u64> that must serialise
        // as explicit `null`, never be skipped: the frontend DTO types them
        // as `number | null`, not optional.
        assert!(json.get("capacityBytes").is_some());
        assert_eq!(json["capacityBytes"], serde_json::Value::Null);
        assert!(json.get("freeBytes").is_some());
        assert_eq!(json["freeBytes"], serde_json::Value::Null);
    }

    #[test]
    fn some_optionals_serialise_present() {
        let mut info = sample();
        info.filesystem = Some("NTFS".to_string());
        info.capacity_bytes = Some(1_000);
        info.free_bytes = Some(500);
        info.remote_path = Some("\\\\server\\share".to_string());
        let json = serde_json::to_value(info).unwrap();
        assert_eq!(json["filesystem"], "NTFS");
        assert_eq!(json["capacityBytes"], 1_000);
        assert_eq!(json["freeBytes"], 500);
        assert_eq!(json["remotePath"], "\\\\server\\share");
    }

    fn ready(letter: char) -> VolumeInfo {
        VolumeInfo {
            ready: true,
            ..unavailable_volume(letter)
        }
    }

    #[test]
    fn deadline_degrades_a_stalled_probe_and_keeps_the_others() {
        fn probe(letter: char) -> VolumeInfo {
            if letter == 'Z' {
                // Stands in for a Win32 call blocked on an unreachable server.
                std::thread::sleep(Duration::from_secs(30));
            }
            ready(letter)
        }
        let started = Instant::now();
        let volumes = probe_within_deadline(&['C', 'Z', 'D'], Duration::from_millis(200), probe);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "caller waited {:?}",
            started.elapsed()
        );
        let letters: Vec<&str> = volumes.iter().map(|v| v.drive_letter.as_str()).collect();
        assert_eq!(letters, ["C", "Z", "D"], "order follows the input");
        assert!(volumes[0].ready);
        assert!(volumes[2].ready);
        assert_eq!(volumes[1], unavailable_volume('Z'));
        assert!(!volumes[1].ready);
        assert_eq!(volumes[1].kind, VolumeKind::Unknown);
        assert_eq!(volumes[1].root_path, "Z:\\");
    }

    #[test]
    fn deadline_bounds_the_whole_batch_not_each_probe() {
        fn slow(letter: char) -> VolumeInfo {
            std::thread::sleep(Duration::from_secs(30));
            ready(letter)
        }
        let started = Instant::now();
        let volumes =
            probe_within_deadline(&['A', 'B', 'C', 'D'], Duration::from_millis(200), slow);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "caller waited {:?}",
            started.elapsed()
        );
        assert_eq!(volumes.len(), 4);
        assert!(volumes.iter().all(|v| !v.ready));
    }

    #[test]
    fn fast_probes_return_before_the_deadline() {
        let started = Instant::now();
        let volumes = probe_within_deadline(&['C'], Duration::from_secs(30), ready);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(volumes, vec![ready('C')]);
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_enumeration_is_honest_and_empty() {
        // ADR-005: no fabricated drives on a development-only platform.
        assert_eq!(list_volumes().unwrap(), Vec::new());
        assert_eq!(volume_for_letter('C').unwrap(), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_list_volumes_returns_well_formed_entries() {
        // Tolerant of CI runner variance: only shape is asserted, not which
        // drives exist.
        let volumes = list_volumes().unwrap();
        for volume in &volumes {
            assert_eq!(volume.drive_letter.chars().count(), 1);
            assert!(volume
                .drive_letter
                .chars()
                .next()
                .unwrap()
                .is_ascii_alphabetic());
            assert!(volume.root_path.ends_with(":\\"));
            assert_eq!(volume.root_path.chars().count(), 3);
        }
    }
}
