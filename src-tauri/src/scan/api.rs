//! Request/response DTOs for the `scans` command family and the logic behind
//! `start_scans` (target validation, option resolution, saved locations).
//! Mirrors `src/lib/tauri/dto/scans.ts`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::db::SavedLocationRow;
use crate::domain::{
    PerformancePreset, ReparsePolicy, ScanOptions, ScanProfile, ScanTarget, TargetKind,
};
use crate::error::{AppError, AppResult};

use super::factory::ScannerFactory;
use super::orchestrator::{ScanManager, StartScan};
use super::time::now_ms;

/// Longest path accepted (Windows extended-length limit).
pub const MAX_TARGET_PATH_CHARS: usize = 32_767;
pub const MAX_TARGETS_PER_REQUEST: usize = 32;
pub const MAX_EXCLUSIONS: usize = 200;
pub const MAX_DISPLAY_NAME_CHARS: usize = 120;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanTargetRequest {
    pub display_path: String,
    pub target_kind: TargetKind,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub save_location: bool,
}

/// User-facing options (the orchestrator owns batch/worker knobs).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanOptionsRequest {
    pub profile: ScanProfile,
    pub collect_owner: bool,
    pub collect_allocated_size: bool,
    pub collect_reparse_metadata: bool,
    pub collect_file_identity: bool,
    pub reparse_policy: ReparsePolicy,
    pub performance_preset: PerformancePreset,
    #[serde(default)]
    pub exclusions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScansRequest {
    pub targets: Vec<ScanTargetRequest>,
    pub options: ScanOptionsRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedScan {
    pub scan_id: crate::domain::ScanId,
    pub display_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RejectedScanTarget {
    pub display_path: String,
    pub error: AppError,
}

/// Per-target outcome: some targets can start while others are rejected.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartScansResponse {
    pub started: Vec<StartedScan>,
    pub rejected: Vec<RejectedScanTarget>,
}

// ---------------------------------------------------------------------------
// Validation / resolution
// ---------------------------------------------------------------------------

/// Syntactic validation of a target path. Existence/reachability is checked
/// by the platform scanner (Windows phase); here we only refuse input that
/// could never be a Windows path or that would blow up storage.
pub fn validate_display_path(path: &str) -> AppResult<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(AppError::validation(
            "INVALID_TARGET_PATH",
            "Path must not be empty",
        ));
    }
    if trimmed.chars().count() > MAX_TARGET_PATH_CHARS {
        return Err(AppError::validation(
            "INVALID_TARGET_PATH",
            "Path is longer than the Windows extended-length limit",
        ));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(AppError::validation(
            "INVALID_TARGET_PATH",
            "Path contains control characters",
        ));
    }
    let is_drive = {
        let b = trimmed.as_bytes();
        b.len() >= 2
            && b[0].is_ascii_alphabetic()
            && b[1] == b':'
            && (b.len() == 2 || b[2] == b'\\')
    };
    let is_unc =
        trimmed.starts_with("\\\\") && trimmed.len() > 2 && !trimmed[2..].starts_with('\\');
    if !is_drive && !is_unc {
        return Err(AppError::validation(
            "INVALID_TARGET_PATH",
            "Path must be a drive path (D:\\Data) or a UNC path (\\\\server\\share)",
        )
        .with_path(trimmed.to_string()));
    }
    Ok(trimmed.to_string())
}

/// Long-path-safe internal form. `\\?\` prefixes local paths; UNC paths become
/// `\\?\UNC\server\share`. Verified semantics belong to the Windows phase; this
/// only builds the string.
pub fn internal_path_for(display_path: &str) -> String {
    if display_path.starts_with("\\\\?\\") {
        return display_path.to_string();
    }
    if let Some(rest) = display_path.strip_prefix("\\\\") {
        return format!("\\\\?\\UNC\\{rest}");
    }
    let mut p = display_path.to_string();
    if p.len() == 2 {
        // `D:` alone means the drive root, never the process CWD on that drive.
        p.push('\\');
    }
    format!("\\\\?\\{p}")
}

/// `D:\Data` → `Data (D:)`, `D:\` → `D:`, `\\fs01\eng` → `eng (\\fs01)`.
pub fn default_display_name(display_path: &str) -> String {
    let trimmed = display_path.trim_end_matches('\\');
    if trimmed.len() <= 2 {
        return display_path.trim_end_matches('\\').to_string();
    }
    let mut parts = trimmed.split('\\').filter(|s| !s.is_empty());
    let first = parts.next().unwrap_or(trimmed).to_string();
    let rest: Vec<&str> = parts.collect();
    if let Some(last) = rest.last() {
        if display_path.starts_with("\\\\") {
            format!("{last} (\\\\{first})")
        } else {
            format!("{last} ({first})")
        }
    } else {
        first
    }
}

/// Resolve user-facing options into the orchestrator's `ScanOptions`.
pub fn resolve_options(
    req: &ScanOptionsRequest,
    max_workers_per_scan: usize,
) -> AppResult<ScanOptions> {
    if req.exclusions.len() > MAX_EXCLUSIONS {
        return Err(AppError::validation(
            "TOO_MANY_EXCLUSIONS",
            format!("At most {MAX_EXCLUSIONS} exclusions are supported"),
        ));
    }
    let worker_budget = match req.performance_preset {
        PerformancePreset::Low => 1,
        PerformancePreset::Balanced => max_workers_per_scan.div_ceil(2).max(1),
        PerformancePreset::Maximum => max_workers_per_scan.max(1),
    };
    let (collect_owner, collect_allocated_size, collect_reparse_metadata, collect_file_identity) =
        match req.profile {
            ScanProfile::Quick => (false, false, false, false),
            ScanProfile::Standard => (false, true, true, true),
            ScanProfile::Admin => (true, true, true, true),
            ScanProfile::Custom => (
                req.collect_owner,
                req.collect_allocated_size,
                req.collect_reparse_metadata,
                req.collect_file_identity,
            ),
        };
    Ok(ScanOptions {
        collect_owner,
        collect_allocated_size,
        collect_reparse_metadata,
        collect_file_identity,
        reparse_policy: req.reparse_policy,
        performance_preset: req.performance_preset,
        batch_size: ScanOptions::default().batch_size,
        worker_budget,
        exclusions: req
            .exclusions
            .iter()
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .collect(),
    })
}

/// Start every target in the request. Targets are independent: a rejected one
/// never prevents the others from starting.
pub fn start_scans(
    manager: &Arc<ScanManager>,
    scanners: &dyn ScannerFactory,
    request: &StartScansRequest,
) -> AppResult<StartScansResponse> {
    if request.targets.is_empty() {
        return Err(AppError::validation(
            "NO_TARGETS",
            "At least one target is required",
        ));
    }
    if request.targets.len() > MAX_TARGETS_PER_REQUEST {
        return Err(AppError::validation(
            "TOO_MANY_TARGETS",
            format!("At most {MAX_TARGETS_PER_REQUEST} targets per request"),
        ));
    }
    let options = resolve_options(&request.options, manager.config().max_workers_per_scan)?;
    let mut response = StartScansResponse::default();

    for target_req in &request.targets {
        let result = start_one(
            manager,
            scanners,
            target_req,
            &request.options.profile,
            &options,
        );
        match result {
            Ok(started) => response.started.push(started),
            Err(error) => response.rejected.push(RejectedScanTarget {
                display_path: target_req.display_path.clone(),
                error,
            }),
        }
    }
    Ok(response)
}

fn start_one(
    manager: &Arc<ScanManager>,
    scanners: &dyn ScannerFactory,
    req: &ScanTargetRequest,
    profile: &ScanProfile,
    options: &ScanOptions,
) -> AppResult<StartedScan> {
    let display_path = validate_display_path(&req.display_path)?;
    let display_name = match req.display_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => {
            if name.chars().count() > MAX_DISPLAY_NAME_CHARS || name.chars().any(char::is_control) {
                return Err(AppError::validation(
                    "INVALID_DISPLAY_NAME",
                    format!("Display name must be at most {MAX_DISPLAY_NAME_CHARS} printable characters"),
                ));
            }
            name.to_string()
        }
        _ => default_display_name(&display_path),
    };
    let target = ScanTarget {
        internal_path: internal_path_for(&display_path),
        display_path: display_path.clone(),
        target_kind: req.target_kind,
        scan_profile: *profile,
    };
    let scanner = scanners.create(&target, options)?;
    let summary = manager.start_scan(StartScan {
        target: target.clone(),
        options: options.clone(),
        display_name: display_name.clone(),
        scanner,
    })?;

    if req.save_location {
        // Best effort: a saved-location failure must not undo a started scan.
        let _ = save_location(manager, &target, &display_name, profile, options);
    }

    Ok(StartedScan {
        scan_id: summary.scan_id,
        display_path,
    })
}

fn save_location(
    manager: &Arc<ScanManager>,
    target: &ScanTarget,
    display_name: &str,
    profile: &ScanProfile,
    options: &ScanOptions,
) -> AppResult<()> {
    let catalog = manager
        .catalog()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = now_ms();
    let row = match catalog.find_saved_location_by_path(&target.display_path)? {
        Some(mut existing) => {
            existing.last_scanned_at = Some(now);
            existing
        }
        None => SavedLocationRow {
            location_id: format!("loc-{now:x}"),
            display_name: display_name.to_string(),
            display_path: target.display_path.clone(),
            target_kind: target.target_kind,
            pinned: false,
            default_profile: *profile,
            default_exclusions: options.exclusions.clone(),
            last_scanned_at: Some(now),
            access: "unknown".into(),
            created_at: now,
        },
    };
    catalog.upsert_saved_location(&row)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn validates_path_shapes() {
        assert_eq!(validate_display_path("  D:\\Data ").unwrap(), "D:\\Data");
        assert_eq!(validate_display_path("D:").unwrap(), "D:");
        assert_eq!(
            validate_display_path("\\\\fs01\\eng").unwrap(),
            "\\\\fs01\\eng"
        );
        for bad in [
            "",
            "   ",
            "Data",
            "/usr/local",
            "\\\\\\x",
            "D:\\a\u{0}b",
            "1:\\x",
        ] {
            assert_eq!(
                validate_display_path(bad).unwrap_err().code,
                "INVALID_TARGET_PATH",
                "{bad:?}"
            );
        }
        let long = format!("D:\\{}", "x".repeat(MAX_TARGET_PATH_CHARS));
        assert_eq!(
            validate_display_path(&long).unwrap_err().code,
            "INVALID_TARGET_PATH"
        );
    }

    #[test]
    fn internal_paths_and_names() {
        assert_eq!(internal_path_for("D:\\Data"), "\\\\?\\D:\\Data");
        assert_eq!(internal_path_for("D:"), "\\\\?\\D:\\");
        assert_eq!(internal_path_for("\\\\fs01\\eng"), "\\\\?\\UNC\\fs01\\eng");
        assert_eq!(internal_path_for("\\\\?\\D:\\x"), "\\\\?\\D:\\x");
        assert_eq!(default_display_name("D:\\Data"), "Data (D:)");
        assert_eq!(default_display_name("D:\\"), "D:");
        assert_eq!(default_display_name("D:"), "D:");
        assert_eq!(default_display_name("\\\\fs01\\eng\\src"), "src (\\\\fs01)");
        assert_eq!(default_display_name("\\\\fs01\\eng"), "eng (\\\\fs01)");
    }

    #[test]
    fn resolves_profiles_and_presets() {
        let base = ScanOptionsRequest {
            profile: ScanProfile::Quick,
            collect_owner: true,
            collect_allocated_size: true,
            collect_reparse_metadata: true,
            collect_file_identity: true,
            reparse_policy: ReparsePolicy::Never,
            performance_preset: PerformancePreset::Maximum,
            exclusions: vec![" *.tmp ".into(), "".into()],
        };
        let quick = resolve_options(&base, 4).unwrap();
        assert!(!quick.collect_owner && !quick.collect_allocated_size);
        assert_eq!(quick.worker_budget, 4);
        assert_eq!(quick.exclusions, vec!["*.tmp".to_string()]);

        let admin = resolve_options(
            &ScanOptionsRequest {
                profile: ScanProfile::Admin,
                performance_preset: PerformancePreset::Low,
                ..base.clone()
            },
            4,
        )
        .unwrap();
        assert!(admin.collect_owner);
        assert_eq!(admin.worker_budget, 1);

        let custom = resolve_options(
            &ScanOptionsRequest {
                profile: ScanProfile::Custom,
                collect_owner: false,
                performance_preset: PerformancePreset::Balanced,
                ..base.clone()
            },
            4,
        )
        .unwrap();
        assert!(!custom.collect_owner && custom.collect_allocated_size);
        assert_eq!(custom.worker_budget, 2);

        let too_many = ScanOptionsRequest {
            exclusions: vec!["x".into(); MAX_EXCLUSIONS + 1],
            ..base
        };
        assert_eq!(
            resolve_options(&too_many, 4).unwrap_err().code,
            "TOO_MANY_EXCLUSIONS"
        );
    }
}
