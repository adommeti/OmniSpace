# PR 1 — Operation defaults and per-share quarantine roots — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Let a user configure file-operation defaults (collision policy, archive folder, copy/move destination) and a per-share SMB quarantine table in Settings; have those defaults prefill the per-operation prompt in `SelectionOperations` (quarantine shows one row per share, submits one plan per share); and land the Rust `pick_destination` command + `pickDestination` wrapper that the Settings cards use for their **Edit…** buttons. Spec: `docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md` sections 1, 2 and the picker command from section 3. GitHub issue #8.

**Architecture:** New fields live inside the existing `AppSettings` blob (`app.settings` catalog row) with `serde(default)`; no DB migration, `version` stays `1`. Validation is lenient-and-normalising in `AppSettings::validated` (coerce/drop, never reject the row). Two new Rust commands in `commands/operations.rs`: `resolve_quarantine_roots` (pure resolver over display paths + configured shares, thin command that reads paths from the scan DB) and `pick_destination` (native dialog on the already-initialised `tauri_plugin_dialog`, `None` on cancel, start directory from a pure `start_dir` function). Frontend mirrors the DTOs, adds typed command wrappers, extends the mock backend for parity, adds two Settings cards modelled on `PerformanceCard`, and prefills the prompt in `SelectionOperations`. PR 2 wires **Edit…** into the operations prompt; not done here.

**Tech Stack:** Rust (Tauri 2, serde, rusqlite via `ScanDb`, `tauri_plugin_dialog::DialogExt`), TypeScript strict + React 19 + TanStack Query, shadcn/ui (`Card`, `Input`, `Label`, `Button`, `RadioGroup`), vitest + RTL, `cargo test`.

---

## File structure

| Action | Path                                                          | Responsibility                                                                                                                                                                              |
| ------ | ------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Modify | `src-tauri/src/commands/settings.rs`                          | `OperationDefaults`, `SmbQuarantineSettings`, `ShareQuarantine` structs; `AppSettings` gains two `serde(default)` fields; `validated()` coerce/drop rules; tests                            |
| Modify | `src-tauri/src/commands/operations.rs`                        | `QuarantineRootEntry`, pure `resolve_roots`, `display_paths` scan-DB reader, `resolve_quarantine_roots` command; `DestinationPickKind`, pure `start_dir`, `pick_destination` command; tests |
| Modify | `src-tauri/src/commands/mod.rs`                               | Register the two new commands; update the module doc list                                                                                                                                   |
| Modify | `src/lib/tauri/dto/settings.ts`                               | `OperationDefaults`, `SmbQuarantineSettings`, `ShareQuarantine` interfaces; `DEFAULT_APP_SETTINGS` extended                                                                                 |
| Modify | `src/lib/tauri/dto/operations.ts`                             | `QuarantineRootEntry`, `DestinationPickKind`                                                                                                                                                |
| Modify | `src/lib/tauri/index.ts`                                      | Export the new types                                                                                                                                                                        |
| Modify | `src/lib/tauri/invoke.ts`                                     | `COMMANDS.resolveQuarantineRoots`, `COMMANDS.pickDestination`                                                                                                                               |
| Modify | `src/lib/tauri/commands/operations.ts`                        | `resolveQuarantineRoots`, `pickDestination` wrappers                                                                                                                                        |
| Modify | `src/lib/backend/types.ts`                                    | Add both methods to `OmniSpaceBackend`                                                                                                                                                      |
| Modify | `src/lib/backend/tauri.ts`                                    | Wire both wrappers                                                                                                                                                                          |
| Modify | `src/lib/backend/mock/index.ts`                               | `clampSettings` normalises the new fields; `resolveQuarantineRoots`; `pickDestination` scripted via `MockBackendOptions.pickDestination`                                                    |
| Create | `src/lib/backend/__tests__/mock-operation-defaults.test.ts`   | Mock parity: settings normalisation, root resolution, picker cancel                                                                                                                         |
| Modify | `src/features/operations/hooks.ts`                            | `useResolveQuarantineRoots`, `usePickDestination`                                                                                                                                           |
| Create | `src/features/settings/components/OperationsCard.tsx`         | "File operations" card                                                                                                                                                                      |
| Create | `src/features/settings/components/SmbQuarantineCard.tsx`      | "SMB quarantine" card with inline table and dropped-entries status line                                                                                                                     |
| Modify | `src/features/settings/SettingsPage.tsx`                      | Place the two cards after Performance, before AI provider                                                                                                                                   |
| Create | `src/features/settings/__tests__/operation-defaults.test.tsx` | RTL tests for both cards                                                                                                                                                                    |
| Modify | `src/features/operations/components/SelectionOperations.tsx`  | Prefill copy/move/archive from settings; quarantine per-share rows; one plan per share; plan collision policy from settings                                                                 |
| Modify | `src/features/operations/__tests__/operations.test.tsx`       | Prefill and per-share tests                                                                                                                                                                 |
| Modify | `UX_SPEC.md`                                                  | New `## 18. Settings` section                                                                                                                                                               |

Commands to know (from `CONTRIBUTING.md` / `package.json`):

- Full gate: `pnpm check`
- One Rust test filter: `cd src-tauri && cargo test -p omnispace <filter>` (the workspace has a helper crate; `-p omnispace` scopes to the app crate). Clippy: `cargo clippy --workspace --all-targets -- -D warnings`. Format: `cargo fmt --all`.
- One vitest file: `pnpm vitest run <path>`
- Lint/typecheck: `pnpm lint`, `pnpm typecheck`, `pnpm format` (prettier write) / `pnpm format:check`.

Conventions enforced: clippy denies `unwrap_used`/`expect_used` outside `#[cfg(test)]` (test modules carry `#[allow(clippy::unwrap_used)]`); TS strict, named exports, interfaces; tests in `__tests__/`; feature code never imports `@tauri-apps/api` directly.

---

### Task 1: Rust settings DTO — new structs, `serde(default)`, validation rules

**Files:**

- Modify: `src-tauri/src/commands/settings.rs` (structs after `PerformanceSettings` impl at line 99; `AppSettings` at lines 103–132; tests module at line 205)
- Test: `src-tauri/src/commands/settings.rs` (inline `mod tests`)

- [ ] **Step 1: Write the failing tests**

Append inside `mod tests` in `src-tauri/src/commands/settings.rs` (after `serde_is_camel_case_and_matches_ts_field_names`):

```rust
    #[test]
    fn a_row_without_the_operation_fields_still_decodes_to_defaults() {
        // A row written by a build before these fields existed.
        let json = serde_json::json!({
            "version": 1,
            "scanDefaults": {
                "profile": "standard",
                "collectOwner": false,
                "reparsePolicy": "never",
                "performancePreset": "balanced",
                "exclusions": [],
                "rememberLocations": true,
            },
            "performance": {
                "globalScanConcurrency": 4,
                "metadataWorkers": 8,
                "ownerWorkers": 2,
                "localHashWorkers": 4,
                "networkHashWorkers": 2,
            },
        });
        let settings: AppSettings = serde_json::from_value(json).unwrap();
        assert_eq!(settings.operations, OperationDefaults::default());
        assert_eq!(settings.smb_quarantine, SmbQuarantineSettings::default());
        assert_eq!(settings.operations.collision_policy, CollisionPolicy::Skip);
        assert_eq!(settings.operations.archive_folder, None);
        assert_eq!(settings.operations.copy_move_destination, None);
        assert!(settings.smb_quarantine.shares.is_empty());
    }

    #[test]
    fn operation_defaults_round_trip_through_the_db() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("OmniSpace");
        let mut settings = AppSettings::default();
        settings.operations.collision_policy = CollisionPolicy::KeepBoth;
        settings.operations.archive_folder = Some("D:\\Archives".to_string());
        settings.operations.copy_move_destination = Some("\\\\fs01\\eng\\staging".to_string());
        settings.smb_quarantine.shares = vec![ShareQuarantine {
            share: "\\\\fs01\\eng".to_string(),
            root: "\\\\fs01\\eng\\.omnispace-quarantine".to_string(),
        }];
        update(&AppState::new(root.clone()).unwrap(), settings.clone()).unwrap();
        let fetched = get(&AppState::new(root).unwrap()).unwrap();
        assert_eq!(fetched.operations, settings.operations);
        assert_eq!(fetched.smb_quarantine, settings.smb_quarantine);
    }

    #[test]
    fn overwrite_is_never_a_default() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        settings.operations.collision_policy = CollisionPolicy::Overwrite;
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(updated.operations.collision_policy, CollisionPolicy::Skip);
    }

    #[test]
    fn relative_default_folders_become_none() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        settings.operations.archive_folder = Some("archives".to_string());
        settings.operations.copy_move_destination = Some("  ".to_string());
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(updated.operations.archive_folder, None);
        assert_eq!(updated.operations.copy_move_destination, None);

        let mut settings = AppSettings::default();
        settings.operations.archive_folder = Some("D:\\Archives".to_string());
        settings.operations.copy_move_destination = Some("\\\\fs01\\eng\\staging".to_string());
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(updated.operations.archive_folder.as_deref(), Some("D:\\Archives"));
        assert_eq!(
            updated.operations.copy_move_destination.as_deref(),
            Some("\\\\fs01\\eng\\staging")
        );
    }

    #[test]
    fn share_entries_are_normalised_dropped_and_deduplicated() {
        let tmp = tempfile::tempdir().unwrap();
        let mut settings = AppSettings::default();
        settings.smb_quarantine.shares = vec![
            // Kept, share lowercased.
            ShareQuarantine {
                share: "\\\\FS01\\Eng".to_string(),
                root: "\\\\fs01\\eng\\q-first".to_string(),
            },
            // Dropped: root is on a different share.
            ShareQuarantine {
                share: "\\\\fs02\\home$".to_string(),
                root: "\\\\fs01\\eng\\.omnispace-quarantine".to_string(),
            },
            // Dropped: root is not absolute.
            ShareQuarantine {
                share: "\\\\fs03\\finance".to_string(),
                root: "quarantine".to_string(),
            },
            // Dropped: share is not a UNC share.
            ShareQuarantine {
                share: "D:\\".to_string(),
                root: "D:\\q".to_string(),
            },
            // Duplicate of the first share: last wins, position of the first kept.
            ShareQuarantine {
                share: "\\\\fs01\\eng\\".to_string(),
                root: "\\\\FS01\\ENG\\q-last".to_string(),
            },
            ShareQuarantine {
                share: "\\\\fs03\\finance".to_string(),
                root: "\\\\fs03\\finance\\.omnispace-quarantine".to_string(),
            },
        ];
        let updated = update(&state(&tmp), settings).unwrap();
        assert_eq!(
            updated.smb_quarantine.shares,
            vec![
                ShareQuarantine {
                    share: "\\\\fs01\\eng".to_string(),
                    root: "\\\\FS01\\ENG\\q-last".to_string(),
                },
                ShareQuarantine {
                    share: "\\\\fs03\\finance".to_string(),
                    root: "\\\\fs03\\finance\\.omnispace-quarantine".to_string(),
                },
            ]
        );
    }

    #[test]
    fn full_path_detection_is_platform_independent() {
        assert!(is_full_path("D:\\Archives"));
        assert!(is_full_path("d:/archives"));
        assert!(is_full_path("\\\\fs01\\eng\\q"));
        assert!(is_full_path("/var/tmp"));
        assert!(!is_full_path("archives"));
        assert!(!is_full_path(""));
        assert!(!is_full_path("   "));
        assert!(!is_full_path("D:archives"));
    }

    #[test]
    fn new_fields_serialise_camel_case() {
        let json = serde_json::to_value(AppSettings::default()).unwrap();
        let operations = &json["operations"];
        assert_eq!(operations["collisionPolicy"], "skip");
        assert!(operations.get("archiveFolder").is_some());
        assert!(operations.get("copyMoveDestination").is_some());
        assert!(json["smbQuarantine"]["shares"].as_array().unwrap().is_empty());
    }
```

Also change the existing test `client_supplied_version_is_normalised_to_one` nothing — it already omits the new fields and must keep passing (that is what `serde(default)` buys).

- [ ] **Step 2: Run the tests — expect compile failure**

```
cd src-tauri && cargo test -p omnispace commands::settings
```

Expected: compile errors `cannot find type OperationDefaults`, `no field operations on AppSettings`, `cannot find function is_full_path`.

- [ ] **Step 3: Implement the structs and validation**

In `src-tauri/src/commands/settings.rs`, change the imports at the top to:

```rust
use serde::{Deserialize, Serialize};
use std::path::Path;
use tauri::State;

use crate::app_state::AppState;
use crate::domain::{CollisionPolicy, PerformancePreset, ReparsePolicy, ScanProfile};
use crate::error::{AppError, AppResult};
use crate::operations::quarantine::share_of;
```

Insert after the `impl PerformanceSettings { ... }` block (after line 99):

```rust
/// Defaults that prefill an operation prompt (spec §1). The prompt still
/// opens; nothing here is a destination the user did not see.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationDefaults {
    /// Never `Overwrite`: `validated` coerces it to `Skip`. Overwrite stays a
    /// per-item choice in the preview.
    #[serde(default)]
    pub collision_policy: CollisionPolicy,
    /// Absolute folder, or `None` for "always ask".
    #[serde(default)]
    pub archive_folder: Option<String>,
    /// Absolute folder, or `None` for "always ask".
    #[serde(default)]
    pub copy_move_destination: Option<String>,
}

impl Default for OperationDefaults {
    fn default() -> Self {
        Self {
            collision_policy: CollisionPolicy::Skip,
            archive_folder: None,
            copy_move_destination: None,
        }
    }
}

/// One share → its quarantine folder (PRD FR-905 same-share preference).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareQuarantine {
    /// `\\server\share`, lowercase after `validated`.
    pub share: String,
    /// Absolute path on that share.
    pub root: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmbQuarantineSettings {
    #[serde(default)]
    pub shares: Vec<ShareQuarantine>,
}

/// A full path on either platform: UNC, drive-rooted (`D:\` or `D:/`), or
/// POSIX-absolute. `Path::is_absolute` alone says `false` for `D:\x` on macOS,
/// where the tests and the developer build run, so the drive form is checked
/// by hand.
fn is_full_path(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("\\\\") || Path::new(trimmed).is_absolute() {
        return true;
    }
    let mut chars = trimmed.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(drive), Some(':'), Some('\\' | '/')) if drive.is_ascii_alphabetic()
    )
}

fn full_path_or_none(value: Option<String>) -> Option<String> {
    value.filter(|v| is_full_path(v)).map(|v| v.trim().to_string())
}

impl OperationDefaults {
    pub fn validated(self) -> Self {
        Self {
            collision_policy: match self.collision_policy {
                CollisionPolicy::Overwrite => CollisionPolicy::Skip,
                other => other,
            },
            archive_folder: full_path_or_none(self.archive_folder),
            copy_move_destination: full_path_or_none(self.copy_move_destination),
        }
    }
}

impl SmbQuarantineSettings {
    /// Normalise each `share` to lowercase `\\server\share`; drop entries whose
    /// share is not a UNC share, whose root is not a full path, or whose root
    /// is not on that share; collapse duplicate shares (last wins, first
    /// position kept). The row is never rejected as a whole.
    pub fn validated(self) -> Self {
        let mut shares: Vec<ShareQuarantine> = Vec::with_capacity(self.shares.len());
        for entry in self.shares {
            let Some(share) = share_of(entry.share.trim()) else {
                continue;
            };
            let root = entry.root.trim().to_string();
            if !is_full_path(&root) || share_of(&root).as_deref() != Some(share.as_str()) {
                continue;
            }
            match shares.iter_mut().find(|s| s.share == share) {
                Some(existing) => existing.root = root,
                None => shares.push(ShareQuarantine { share, root }),
            }
        }
        Self { shares }
    }
}
```

Change `AppSettings` and its `Default`/`validated`:

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// Schema version of this DTO. Private so only this module can construct
    /// one, and always written as `1` regardless of what a client supplies.
    version: u8,
    pub scan_defaults: ScanDefaultSettings,
    pub performance: PerformanceSettings,
    /// Added after v1 shipped; `default` keeps older rows decoding (spec §1
    /// decision 3). `version` stays 1.
    #[serde(default)]
    pub operations: OperationDefaults,
    #[serde(default)]
    pub smb_quarantine: SmbQuarantineSettings,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            version: 1,
            scan_defaults: ScanDefaultSettings::default(),
            performance: PerformanceSettings::default(),
            operations: OperationDefaults::default(),
            smb_quarantine: SmbQuarantineSettings::default(),
        }
    }
}

impl AppSettings {
    /// Force the schema version to `1`, clamp performance values, coerce the
    /// operation defaults and drop invalid share entries, so neither a hostile
    /// client nor a stale on-disk row can hand the UI something the type
    /// system already promises is valid.
    fn validated(mut self) -> Self {
        self.version = 1;
        self.performance = self.performance.validated();
        self.operations = self.operations.validated();
        self.smb_quarantine = self.smb_quarantine.validated();
        self
    }
}
```

Note: `share_of("\\\\fs01\\eng\\")` returns `Some("\\\\fs01\\eng")` because empty segments are filtered; `share_of("D:\\")` returns `None`, which is what drops the non-UNC row.

Note on `CollisionPolicy`: it already derives `Default` (`#[default] Skip`) and serde `rename_all = "camelCase"` in `src-tauri/src/domain/operations.rs` line 90; it is re-exported via `crate::domain`.

- [ ] **Step 4: Run the tests — expect pass**

```
cd src-tauri && cargo test -p omnispace commands::settings
```

Expected: all tests in `commands::settings::tests` pass, including the seven new ones. Then:

```
cd src-tauri && cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
```

Expected: clean.

- [ ] **Step 5: Commit**

```
git add src-tauri/src/commands/settings.rs
git commit -m "feat(settings): store operation defaults and per-share quarantine roots"
```

---

### Task 2: `resolve_quarantine_roots` — pure resolver, scan-DB reader, thin command

**Files:**

- Modify: `src-tauri/src/commands/operations.rs` (imports lines 8–16; new section after `delete` at line 70; command after `delete_operation` at line 161; new `mod tests`)
- Test: `src-tauri/src/commands/operations.rs` (inline `mod tests`)

Design note: the spec writes the signature as `resolve_quarantine_roots(scan_id, node_ids)`. `SelectionOperations` receives `OperationItemRef[]`, which PR 3's duplicate selection lets span scans, and the frontend must split the selection per share to submit one plan per share. So the command takes `items: Vec<OperationItemRef>` and every entry carries the `items` that belong to it. Same information, no second round trip, and `resolve_items` in `operations/plan.rs` already groups by scan the same way.

- [ ] **Step 1: Write the failing tests**

Append to `src-tauri/src/commands/operations.rs`:

```rust
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::commands::settings::ShareQuarantine;
    use crate::db::{NewScan, ScanDb, ScanWriter};
    use crate::domain::{NodeId, ScanControl, ScanId, ScanProfile, ScanState, TargetKind};
    use crate::fixtures::{generate, FixtureSpec};

    fn share(share: &str, root: &str) -> ShareQuarantine {
        ShareQuarantine {
            share: share.to_string(),
            root: root.to_string(),
        }
    }

    fn item(scan: &str, node: i64) -> OperationItemRef {
        OperationItemRef {
            scan_id: ScanId::new(scan),
            node_id: NodeId(node),
        }
    }

    #[test]
    fn a_configured_share_returns_its_root_and_the_rest_are_suggested() {
        let paths = vec![
            (item("s1", 1), "\\\\FS01\\Eng\\projects\\a.txt".to_string()),
            (item("s1", 2), "\\\\fs01\\eng\\projects\\b.txt".to_string()),
            (item("s2", 3), "\\\\fs02\\home$\\u\\c.txt".to_string()),
            (item("s3", 4), "C:\\data\\d.txt".to_string()),
            (item("s3", 5), "C:\\other\\e.txt".to_string()),
        ];
        let shares = vec![share("\\\\fs01\\eng", "\\\\fs01\\eng\\q")];
        let roots = resolve_roots(paths, &shares);
        assert_eq!(roots.len(), 3);

        assert_eq!(roots[0].share.as_deref(), Some("\\\\fs01\\eng"));
        assert_eq!(roots[0].root, "\\\\fs01\\eng\\q");
        assert!(!roots[0].suggested);
        assert_eq!(roots[0].items, vec![item("s1", 1), item("s1", 2)]);

        assert_eq!(roots[1].share.as_deref(), Some("\\\\fs02\\home$"));
        assert_eq!(roots[1].root, "\\\\fs02\\home$\\.omnispace-quarantine");
        assert!(roots[1].suggested);
        assert_eq!(roots[1].items, vec![item("s2", 3)]);

        // A local drive has no share; it is grouped by its suggested root.
        assert_eq!(roots[2].share, None);
        assert_eq!(roots[2].root, "C:\\.omnispace-quarantine");
        assert!(roots[2].suggested);
        assert_eq!(roots[2].items, vec![item("s3", 4), item("s3", 5)]);
    }

    #[test]
    fn two_local_drives_are_two_rows() {
        let paths = vec![
            (item("s1", 1), "C:\\a.txt".to_string()),
            (item("s1", 2), "D:\\b.txt".to_string()),
        ];
        let roots = resolve_roots(paths, &[]);
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].root, "C:\\.omnispace-quarantine");
        assert_eq!(roots[1].root, "D:\\.omnispace-quarantine");
    }

    #[test]
    fn no_items_means_no_rows() {
        assert!(resolve_roots(Vec::new(), &[]).is_empty());
    }

    fn state_with_scan(id: &str) -> (tempfile::TempDir, AppState) {
        let tmp = tempfile::tempdir().unwrap();
        let state = AppState::new(tmp.path().join("OmniSpace")).unwrap();
        let spec = FixtureSpec::tiny(7);
        let scan_id = ScanId::new(id);
        let db = ScanDb::create(
            state.dirs.scan_db(&scan_id).unwrap(),
            &NewScan {
                scan_id: scan_id.clone(),
                root_display_path: spec.root_display_path.clone(),
                root_internal_path: format!("\\\\?\\{}", spec.root_display_path),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Admin,
                started_at: 1_000,
                filesystem_type: Some("NTFS".into()),
                volume_identity: None,
            },
        )
        .unwrap();
        let mut writer = ScanWriter::new(db).unwrap();
        generate(&spec, &mut writer, 97, &ScanControl::new()).unwrap();
        writer.finalize(ScanState::Completed, 2_000).unwrap();
        (tmp, state)
    }

    #[test]
    fn the_command_body_reads_display_paths_from_the_scan_db() {
        // FixtureSpec::tiny roots at D:\Data, so every node lands on drive D.
        let (_tmp, state) = state_with_scan("scan-q");
        let roots = quarantine_roots(&state, vec![item("scan-q", 1), item("scan-q", 2)]).unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].share, None);
        assert_eq!(roots[0].root, "D:\\.omnispace-quarantine");
        assert!(roots[0].suggested);
        assert_eq!(roots[0].items, vec![item("scan-q", 1), item("scan-q", 2)]);
    }

    #[test]
    fn an_unknown_node_is_refused_not_dropped() {
        let (_tmp, state) = state_with_scan("scan-q");
        let err = quarantine_roots(&state, vec![item("scan-q", 9_999_999)]).unwrap_err();
        assert_eq!(err.code, "NODE_NOT_FOUND");
    }

    #[test]
    fn an_unknown_scan_is_refused() {
        let (_tmp, state) = state_with_scan("scan-q");
        let err = quarantine_roots(&state, vec![item("scan-missing", 1)]).unwrap_err();
        assert_eq!(err.code, "SCAN_DB_NOT_FOUND");
    }
}
```

`ScanDb::open_read_only` maps a missing file to `SCAN_DB_NOT_FOUND` (`db_error` in `src-tauri/src/db/scan_db.rs` line 506), which is what `an_unknown_scan_is_refused` asserts.

- [ ] **Step 2: Run — expect compile failure**

```
cd src-tauri && cargo test -p omnispace commands::operations
```

Expected: `cannot find function resolve_roots`, `cannot find function quarantine_roots`, `OperationItemRef` not in scope.

- [ ] **Step 3: Implement**

Change the imports at the top of `src-tauri/src/commands/operations.rs` to:

```rust
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::app_state::AppState;
use crate::commands::settings::ShareQuarantine;
use crate::db::{CatalogOperationItem, ScanDb};
use crate::domain::{NodeId, OperationId, ScanId};
use crate::error::{AppError, AppResult};
use crate::operations::api::OperationCapabilities;
use crate::operations::quarantine::{share_of, suggested_root};
use crate::operations::{OperationItemRef, OperationPlan, OperationPreview, OperationRecord};
use crate::query::{Page, PageRequest};
```

(`OperationItemRef` is re-exported from `crate::operations` via `pub use plan::{OperationItemRef, ...}` at `src-tauri/src/operations/mod.rs` line 41.)

Insert after `pub fn delete(...)` (after line 70), before the "Tauri command wrappers" banner:

```rust
// ---------------------------------------------------------------------------
// Quarantine roots per share (spec §2)
// ---------------------------------------------------------------------------

/// One quarantine prompt row: the items on one share (or one local drive) and
/// the root they would go to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuarantineRootEntry {
    /// `\\server\share` (lowercase), or `None` for a local drive.
    pub share: Option<String>,
    pub root: String,
    /// `true` when no Settings entry covers this share and `root` is
    /// `quarantine::suggested_root`; the prompt tags such rows.
    pub suggested: bool,
    pub items: Vec<OperationItemRef>,
}

/// Group `(item, display path)` pairs by share, or by suggested root for a
/// local drive, in first-seen order. A share with a Settings entry gets that
/// root; every other group gets the suggestion, marked as such.
pub fn resolve_roots(
    paths: Vec<(OperationItemRef, String)>,
    shares: &[ShareQuarantine],
) -> Vec<QuarantineRootEntry> {
    let mut out: Vec<(String, QuarantineRootEntry)> = Vec::new();
    for (item, path) in paths {
        let share = share_of(&path);
        let suggestion = suggested_root(&path);
        let key = share.clone().unwrap_or_else(|| suggestion.clone());
        if let Some((_, entry)) = out.iter_mut().find(|(k, _)| *k == key) {
            entry.items.push(item);
            continue;
        }
        let configured = share
            .as_deref()
            .and_then(|s| shares.iter().find(|e| e.share == s))
            .map(|e| e.root.clone());
        let entry = QuarantineRootEntry {
            share,
            suggested: configured.is_none(),
            root: configured.unwrap_or(suggestion),
            items: vec![item],
        };
        out.push((key, entry));
    }
    out.into_iter().map(|(_, entry)| entry).collect()
}

/// `display_path` of each item, read from the scan database that indexed it.
/// Refuses an unknown scan or node rather than dropping it (same stance as
/// `operations::plan::resolve_items`).
fn display_paths(
    state: &AppState,
    items: Vec<OperationItemRef>,
) -> AppResult<Vec<(OperationItemRef, String)>> {
    let mut by_scan: Vec<(ScanId, Vec<OperationItemRef>)> = Vec::new();
    for item in items {
        match by_scan.iter_mut().find(|(id, _)| *id == item.scan_id) {
            Some((_, list)) => list.push(item),
            None => by_scan.push((item.scan_id.clone(), vec![item])),
        }
    }
    let mut out = Vec::new();
    for (scan_id, list) in by_scan {
        let db = ScanDb::open_read_only(state.dirs.scan_db(&scan_id)?)?;
        let mut stmt = db
            .connection()
            .prepare("SELECT display_path FROM nodes WHERE id = ?1")?;
        for item in list {
            let node_id: NodeId = item.node_id;
            let mut rows = stmt.query([node_id.0])?;
            let row = rows.next()?.ok_or_else(|| {
                AppError::validation("NODE_NOT_FOUND", "That item is not in this scan")
                    .with_details(node_id.to_string())
            })?;
            let display_path: String = row.get(0)?;
            out.push((item, display_path));
        }
    }
    Ok(out)
}

pub fn quarantine_roots(
    state: &AppState,
    items: Vec<OperationItemRef>,
) -> AppResult<Vec<QuarantineRootEntry>> {
    let shares = crate::commands::settings::get(state)?.smb_quarantine.shares;
    let paths = display_paths(state, items)?;
    Ok(resolve_roots(paths, &shares))
}
```

Append after `delete_operation`:

```rust
/// Which quarantine root each share in the selection would use (spec §2).
/// Read-only: nothing is planned or previewed here.
#[tauri::command]
pub async fn resolve_quarantine_roots(
    state: State<'_, AppState>,
    items: Vec<OperationItemRef>,
) -> AppResult<Vec<QuarantineRootEntry>> {
    blocking(&state, move |s| quarantine_roots(s, items)).await
}
```

If `rusqlite` errors do not convert into `AppError` with `?` here, look at how `read_node` in `src-tauri/src/operations/plan.rs` (line 263) handles it — it uses plain `?` on `prepare`/`query`/`get`, so the `From<rusqlite::Error>` impl exists and the code above compiles as written.

- [ ] **Step 4: Run — expect pass**

```
cd src-tauri && cargo test -p omnispace commands::operations
cd src-tauri && cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
```

Expected: 6 new tests pass; clippy clean.

- [ ] **Step 5: Commit**

```
git add src-tauri/src/commands/operations.rs
git commit -m "feat(operations): resolve quarantine roots per share for a selection"
```

---

### Task 3: `pick_destination` command and pure `start_dir`

**Files:**

- Modify: `src-tauri/src/commands/operations.rs` (imports; new section before the command wrappers; new command; tests)
- Test: `src-tauri/src/commands/operations.rs` (inline `mod tests`)

- [ ] **Step 1: Write the failing tests**

Add inside `mod tests` in `src-tauri/src/commands/operations.rs`:

```rust
    #[test]
    fn start_dir_prefers_the_current_value_when_it_is_a_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let current = tmp.path().join("current");
        let configured = tmp.path().join("configured");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::create_dir_all(&configured).unwrap();
        assert_eq!(
            start_dir(current.to_str(), configured.to_str()),
            Some(current.clone())
        );
    }

    #[test]
    fn start_dir_falls_back_to_the_configured_default_then_to_none() {
        let tmp = tempfile::tempdir().unwrap();
        let configured = tmp.path().join("configured");
        std::fs::create_dir_all(&configured).unwrap();
        let missing = tmp.path().join("missing");

        assert_eq!(
            start_dir(missing.to_str(), configured.to_str()),
            Some(configured.clone())
        );
        assert_eq!(start_dir(None, configured.to_str()), Some(configured.clone()));
        assert_eq!(start_dir(missing.to_str(), missing.to_str()), None);
        assert_eq!(start_dir(None, None), None);
        assert_eq!(start_dir(Some(""), Some("  ")), None);
    }

    #[test]
    fn a_file_is_not_a_start_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("archive.zip");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(start_dir(file.to_str(), None), None);
    }

    #[test]
    fn the_settings_default_for_a_kind_is_the_matching_folder() {
        let mut settings = crate::commands::settings::AppSettings::default();
        settings.operations.archive_folder = Some("D:\\Archives".to_string());
        settings.operations.copy_move_destination = Some("D:\\Out".to_string());
        assert_eq!(
            configured_default(DestinationPickKind::Folder, &settings),
            Some("D:\\Out")
        );
        assert_eq!(
            configured_default(DestinationPickKind::Archive, &settings),
            Some("D:\\Archives")
        );
    }

    #[test]
    fn pick_kind_deserialises_from_the_ts_names() {
        assert_eq!(
            serde_json::from_str::<DestinationPickKind>("\"folder\"").unwrap(),
            DestinationPickKind::Folder
        );
        assert_eq!(
            serde_json::from_str::<DestinationPickKind>("\"archive\"").unwrap(),
            DestinationPickKind::Archive
        );
        assert!(serde_json::from_str::<DestinationPickKind>("\"file\"").is_err());
    }
```

- [ ] **Step 2: Run — expect compile failure**

```
cd src-tauri && cargo test -p omnispace commands::operations::tests::start_dir
```

Expected: `cannot find function start_dir`, `DestinationPickKind`, `configured_default`.

- [ ] **Step 3: Implement**

Add to the imports of `src-tauri/src/commands/operations.rs`:

```rust
use std::path::{Path, PathBuf};

use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;

use crate::commands::settings::AppSettings;
```

(merge with the existing `use tauri::State;` → `use tauri::{AppHandle, State};`).

Insert after the quarantine-roots section (before the command-wrappers banner):

```rust
// ---------------------------------------------------------------------------
// Destination picker (spec §3; the command lands here so the Settings cards
// can use it, the operations prompt gains it in PR 2)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DestinationPickKind {
    /// Native folder picker.
    Folder,
    /// Native save dialog for a `.zip`.
    Archive,
}

/// Where the dialog opens: the current field value if it is an existing
/// directory, else the configured default if it is one, else `None` (the OS
/// default). Pure apart from the `is_dir` probe, so it is unit-tested with
/// temp directories.
pub fn start_dir(current: Option<&str>, configured: Option<&str>) -> Option<PathBuf> {
    [current, configured]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(Path::new)
        .find(|p| p.is_dir())
        .map(Path::to_path_buf)
}

fn configured_default(kind: DestinationPickKind, settings: &AppSettings) -> Option<&str> {
    match kind {
        DestinationPickKind::Folder => settings.operations.copy_move_destination.as_deref(),
        DestinationPickKind::Archive => settings.operations.archive_folder.as_deref(),
    }
}

fn picked_to_string(picked: tauri_plugin_dialog::FilePath) -> AppResult<String> {
    let path = picked.into_path().map_err(|e| {
        AppError::validation(
            "PICK_DESTINATION_INVALID",
            "Could not use the selected destination",
        )
        .with_details(e.to_string())
    })?;
    Ok(path.to_string_lossy().into_owned())
}
```

Append after `resolve_quarantine_roots`:

```rust
/// Native destination picker. `Ok(None)` means the user dismissed the dialog
/// -- a normal outcome, not an error. An `async` command runs on the async
/// runtime, not the UI thread, so the blocking dialog call is correct here
/// (see the note on `import_export::export_scan`).
#[tauri::command]
pub async fn pick_destination<R: tauri::Runtime>(
    app: AppHandle<R>,
    state: State<'_, AppState>,
    kind: DestinationPickKind,
    start_in: Option<String>,
) -> AppResult<Option<String>> {
    let settings = blocking(&state, crate::commands::settings::get).await?;
    let directory = start_dir(start_in.as_deref(), configured_default(kind, &settings));

    let mut dialog = app.dialog().file();
    if let Some(dir) = directory {
        dialog = dialog.set_directory(dir);
    }
    let picked = match kind {
        DestinationPickKind::Folder => dialog.blocking_pick_folder(),
        DestinationPickKind::Archive => dialog
            .add_filter("ZIP archive", &["zip"])
            .set_file_name("archive.zip")
            .blocking_save_file(),
    };
    let Some(picked) = picked else {
        return Ok(None);
    };
    picked_to_string(picked).map(Some)
}
```

`FileDialogBuilder::set_directory`, `blocking_pick_folder`, `blocking_save_file`, `add_filter`, `set_file_name` are all on `tauri_plugin_dialog` v2's builder; `import_export.rs` already uses the latter three. PR 2 adds a `file_name` argument for `<selection>.zip`; not here.

- [ ] **Step 4: Run — expect pass**

```
cd src-tauri && cargo test -p omnispace commands::operations
cd src-tauri && cargo fmt --all && cargo clippy --workspace --all-targets -- -D warnings
```

Expected: pass, clippy clean (the dialog code is not exercised by tests, only compiled).

- [ ] **Step 5: Commit**

```
git add src-tauri/src/commands/operations.rs
git commit -m "feat(operations): native destination picker command with start dir"
```

---

### Task 4: Register the commands

**Files:**

- Modify: `src-tauri/src/commands/mod.rs` (doc comment lines 21–25; `handler()` list lines 109–117)

- [ ] **Step 1: Write the failing check**

There is no unit test for handler registration; the compile of `generate_handler!` is the test. Add the two names and build.

- [ ] **Step 2: Implement**

In the module doc, change the `operations` bullet to:

```rust
//! * `operations` — manual file operations (`get_operation_capabilities`,
//!   `preview_operation`, `discard_operation_preview`, `execute_operation`,
//!   `cancel_operation`, `list_operations`, `get_operation`, `get_operation_items`,
//!   `delete_operation`), the per-share quarantine resolver
//!   (`resolve_quarantine_roots`) and the native destination picker
//!   (`pick_destination`); events `operations://progress` and
//!   `operations://state`.
```

In `handler()`, after `operations::delete_operation,` add:

```rust
        operations::resolve_quarantine_roots,
        operations::pick_destination,
```

- [ ] **Step 3: Build and test**

```
cd src-tauri && cargo build && cargo clippy --workspace --all-targets -- -D warnings && cargo test -p omnispace commands::
```

Expected: builds; all `commands::` tests pass.

- [ ] **Step 4: Commit**

```
git add src-tauri/src/commands/mod.rs
git commit -m "feat(commands): register quarantine-root resolver and picker"
```

---

### Task 5: TS DTOs, command wrappers, backend interface, mock backend

**Files:**

- Modify: `src/lib/tauri/dto/settings.ts`
- Modify: `src/lib/tauri/dto/operations.ts` (after `OperationCapabilities` at line 153)
- Modify: `src/lib/tauri/index.ts` (lines 108–133 operations exports; line 126 settings exports)
- Modify: `src/lib/tauri/invoke.ts` (`COMMANDS`, after `deleteOperation`)
- Modify: `src/lib/tauri/commands/operations.ts`
- Modify: `src/lib/backend/types.ts` (after `deleteOperation` at ~line 176)
- Modify: `src/lib/backend/tauri.ts` (after `deleteOperation` at line 108)
- Modify: `src/lib/backend/mock/index.ts` (`MockBackendOptions`, `isSettings`, `clampSettings`, backend object)
- Create: `src/lib/backend/__tests__/mock-operation-defaults.test.ts`

- [ ] **Step 1: Write the failing mock-parity tests**

Create `src/lib/backend/__tests__/mock-operation-defaults.test.ts`:

```ts
import { describe, expect, it } from "vitest";

import { DEFAULT_APP_SETTINGS, type AppSettings } from "@/lib/tauri";

import { createMockBackend } from "../mock";
import { memoryStorage } from "../mock/storage";

const NOW = new Date("2026-08-15T14:00:00Z");

function backend(overrides: Parameters<typeof createMockBackend>[0] = {}) {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
    ...overrides,
  });
}

function withShares(shares: AppSettings["smbQuarantine"]["shares"]): AppSettings {
  return { ...DEFAULT_APP_SETTINGS, smbQuarantine: { shares } };
}

describe("mock backend: operation defaults", () => {
  it("ships the documented defaults", async () => {
    const settings = await backend().getAppSettings();
    expect(settings.operations).toEqual({
      collisionPolicy: "skip",
      archiveFolder: null,
      copyMoveDestination: null,
    });
    expect(settings.smbQuarantine).toEqual({ shares: [] });
  });

  it("never stores overwrite as the default and drops relative folders", async () => {
    const saved = await backend().updateAppSettings({
      ...DEFAULT_APP_SETTINGS,
      operations: {
        collisionPolicy: "overwrite",
        archiveFolder: "archives",
        copyMoveDestination: "\\\\fs01\\eng\\staging",
      },
    });
    expect(saved.operations).toEqual({
      collisionPolicy: "skip",
      archiveFolder: null,
      copyMoveDestination: "\\\\fs01\\eng\\staging",
    });
  });

  it("normalises, drops and deduplicates share entries like the Rust service", async () => {
    const saved = await backend().updateAppSettings(
      withShares([
        { share: "\\\\FS01\\Eng", root: "\\\\fs01\\eng\\q-first" },
        { share: "\\\\fs02\\home$", root: "\\\\fs01\\eng\\.omnispace-quarantine" },
        { share: "\\\\fs03\\finance", root: "quarantine" },
        { share: "D:\\", root: "D:\\q" },
        { share: "\\\\fs01\\eng\\", root: "\\\\FS01\\ENG\\q-last" },
        { share: "\\\\fs03\\finance", root: "\\\\fs03\\finance\\.omnispace-quarantine" },
      ]),
    );
    expect(saved.smbQuarantine.shares).toEqual([
      { share: "\\\\fs01\\eng", root: "\\\\FS01\\ENG\\q-last" },
      { share: "\\\\fs03\\finance", root: "\\\\fs03\\finance\\.omnispace-quarantine" },
    ]);
  });

  it("survives a stored row written before the operation fields existed", async () => {
    const storage = memoryStorage();
    const { operations: _o, smbQuarantine: _q, ...legacy } = DEFAULT_APP_SETTINGS;
    storage.setItem("omnispace.mock.settings.v1", JSON.stringify(legacy));
    const settings = await backend({ storage }).getAppSettings();
    expect(settings.operations).toEqual(DEFAULT_APP_SETTINGS.operations);
    expect(settings.smbQuarantine).toEqual(DEFAULT_APP_SETTINGS.smbQuarantine);
  });
});

describe("mock backend: quarantine roots", () => {
  async function items(b: ReturnType<typeof backend>, scanId: string, count: number) {
    const largest = await b.getLargestFiles({ scanId, limit: 20 });
    return largest.items
      .filter((n) => n.node.objectType === "file")
      .slice(0, count)
      .map((n) => ({ scanId, nodeId: n.node.nodeId }));
  }

  it("suggests a root per share and per local drive, and maps configured shares", async () => {
    const b = backend();
    // scan-completed-01 is C:\ ; scan-errors-01 is \\fs02.corp.example\home$
    const local = await items(b, "scan-completed-01", 2);
    const share = await items(b, "scan-errors-01", 2);

    const suggested = await b.resolveQuarantineRoots([...local, ...share]);
    expect(suggested).toEqual([
      { share: null, root: "C:\\.omnispace-quarantine", suggested: true, items: local },
      {
        share: "\\\\fs02.corp.example\\home$",
        root: "\\\\fs02.corp.example\\home$\\.omnispace-quarantine",
        suggested: true,
        items: share,
      },
    ]);

    await b.updateAppSettings(
      withShares([
        { share: "\\\\FS02.corp.example\\home$", root: "\\\\fs02.corp.example\\home$\\q" },
      ]),
    );
    const mapped = await b.resolveQuarantineRoots(share);
    expect(mapped).toEqual([
      {
        share: "\\\\fs02.corp.example\\home$",
        root: "\\\\fs02.corp.example\\home$\\q",
        suggested: false,
        items: share,
      },
    ]);
  });

  it("refuses an unknown node rather than dropping it", async () => {
    const b = backend();
    await expect(
      b.resolveQuarantineRoots([{ scanId: "scan-completed-01", nodeId: 9_999_999 }]),
    ).rejects.toMatchObject({ error: { code: "NODE_NOT_FOUND" } });
  });
});

describe("mock backend: destination picker", () => {
  it("is a dismissed dialog unless the test scripts a pick", async () => {
    expect(await backend().pickDestination("folder", null)).toBeNull();
    const scripted = backend({
      pickDestination: (kind) => (kind === "folder" ? "D:\\picked" : null),
    });
    expect(await scripted.pickDestination("folder", "D:\\start")).toBe("D:\\picked");
    expect(await scripted.pickDestination("archive", null)).toBeNull();
  });
});
```

- [ ] **Step 2: Run — expect failure**

```
pnpm vitest run src/lib/backend/__tests__/mock-operation-defaults.test.ts
```

Expected: type/runtime failures — `operations` missing on `AppSettings`, `resolveQuarantineRoots is not a function`, `pickDestination is not a function`.

- [ ] **Step 3: DTOs**

Replace `src/lib/tauri/dto/settings.ts` with:

```ts
import type { CollisionPolicy } from "./operations";
import type { PerformancePreset, ReparsePolicy, ScanProfileId } from "./scans";

/**
 * Non-secret application settings (PRD FR-1300) stored in the catalog DB.
 * Secrets (AI keys) never appear here; they live in the OS secret store.
 */
export interface ScanDefaultSettings {
  profile: ScanProfileId;
  collectOwner: boolean;
  reparsePolicy: ReparsePolicy;
  performancePreset: PerformancePreset;
  exclusions: string[];
  /** Offer "remember this location" checked by default. */
  rememberLocations: boolean;
}

export interface PerformanceSettings {
  globalScanConcurrency: number;
  metadataWorkers: number;
  ownerWorkers: number;
  localHashWorkers: number;
  networkHashWorkers: number;
}

/**
 * Defaults that prefill an operation prompt. The prompt still opens. The
 * backend never stores `"overwrite"` here; it is coerced to `"skip"`.
 */
export interface OperationDefaults {
  collisionPolicy: CollisionPolicy;
  /** Absolute folder, or `null` for "always ask". */
  archiveFolder: string | null;
  /** Absolute folder, or `null` for "always ask". */
  copyMoveDestination: string | null;
}

/** One share → its quarantine folder (PRD FR-905 same-share preference). */
export interface ShareQuarantine {
  /** `\\server\share`; the backend lowercases it. */
  share: string;
  /** Absolute path on that share; the backend drops entries that are not. */
  root: string;
}

export interface SmbQuarantineSettings {
  shares: ShareQuarantine[];
}

export interface AppSettings {
  /** Schema version of this DTO. */
  version: 1;
  scanDefaults: ScanDefaultSettings;
  performance: PerformanceSettings;
  operations: OperationDefaults;
  smbQuarantine: SmbQuarantineSettings;
}

export const PERFORMANCE_LIMITS = {
  globalScanConcurrency: { min: 1, max: 8 },
  metadataWorkers: { min: 1, max: 32 },
  ownerWorkers: { min: 1, max: 16 },
  localHashWorkers: { min: 1, max: 16 },
  networkHashWorkers: { min: 1, max: 8 },
} as const satisfies Record<keyof PerformanceSettings, { min: number; max: number }>;

export const DEFAULT_APP_SETTINGS: AppSettings = {
  version: 1,
  scanDefaults: {
    profile: "standard",
    collectOwner: false,
    reparsePolicy: "never",
    performancePreset: "balanced",
    exclusions: [],
    rememberLocations: true,
  },
  performance: {
    globalScanConcurrency: 4,
    metadataWorkers: 8,
    ownerWorkers: 2,
    localHashWorkers: 4,
    networkHashWorkers: 2,
  },
  operations: {
    collisionPolicy: "skip",
    archiveFolder: null,
    copyMoveDestination: null,
  },
  smbQuarantine: { shares: [] },
};
```

In `src/lib/tauri/dto/operations.ts`, after the `OperationCapabilities` interface (line 153), add:

```ts
/** One quarantine prompt row (`resolve_quarantine_roots`): the items on one share or local drive. */
export interface QuarantineRootEntry {
  /** `\\server\share` (lowercase), or `null` for a local drive. */
  share: string | null;
  root: string;
  /** No Settings entry covers this share; `root` is the suggestion. */
  suggested: boolean;
  items: OperationItemRef[];
}

/** `folder` opens a folder picker; `archive` a save dialog for a `.zip`. */
export type DestinationPickKind = "folder" | "archive";
```

In `src/lib/tauri/index.ts`, add `DestinationPickKind,` and `QuarantineRootEntry,` to the `export type { ... } from "./dto/operations"` block (keep alphabetical: `DestinationPickKind` after `CollisionPolicy`, `QuarantineRootEntry` after `PreviewItem`), and change line 126 to:

```ts
export type {
  AppSettings,
  OperationDefaults,
  PerformanceSettings,
  ScanDefaultSettings,
  ShareQuarantine,
  SmbQuarantineSettings,
} from "./dto/settings";
```

- [ ] **Step 4: Command names and wrappers**

In `src/lib/tauri/invoke.ts`, after `deleteOperation: "delete_operation",` add:

```ts
  resolveQuarantineRoots: "resolve_quarantine_roots",
  // Native destination picker (spec §3). `null` back means dismissed.
  pickDestination: "pick_destination",
```

In `src/lib/tauri/commands/operations.ts`, extend the type import with `DestinationPickKind`, `QuarantineRootEntry` and append:

```ts
/** Which quarantine root each share in the selection would use. Read-only. */
export function resolveQuarantineRoots(items: OperationItemRef[]): Promise<QuarantineRootEntry[]> {
  return invokeCommand<QuarantineRootEntry[], { items: OperationItemRef[] }>(
    COMMANDS.resolveQuarantineRoots,
    { items },
  );
}

/**
 * Native destination picker on the Rust side. `startIn` is the current field
 * value; the backend opens there when it is an existing directory, else at the
 * matching Settings default. `null` means the dialog was dismissed, not an error.
 */
export function pickDestination(
  kind: DestinationPickKind,
  startIn: string | null,
): Promise<string | null> {
  return invokeCommand<string | null, { kind: DestinationPickKind; startIn: string | null }>(
    COMMANDS.pickDestination,
    { kind, startIn },
  );
}
```

- [ ] **Step 5: Backend interface and real adapter**

In `src/lib/backend/types.ts`, add `DestinationPickKind` and `QuarantineRootEntry` to the `@/lib/tauri` type import, and after `deleteOperation(operationId: string): Promise<void>;` add:

```ts
  /** One row per share (or local drive) in the selection; suggested rows carry `suggested: true`. */
  resolveQuarantineRoots(items: OperationItemRef[]): Promise<QuarantineRootEntry[]>;
  /** Native picker. `null` means the user dismissed it. */
  pickDestination(kind: DestinationPickKind, startIn: string | null): Promise<string | null>;
```

In `src/lib/backend/tauri.ts`, after `deleteOperation: operationCommands.deleteOperation,` add:

```ts
    resolveQuarantineRoots: operationCommands.resolveQuarantineRoots,
    pickDestination: operationCommands.pickDestination,
```

- [ ] **Step 6: Mock backend**

In `src/lib/backend/mock/index.ts`:

Add to the type import from `@/lib/tauri`: `DestinationPickKind`, `OperationItemRef`, `QuarantineRootEntry`, `ShareQuarantine`.

Add to `MockBackendOptions`:

```ts
  /**
   * Scripts the native destination picker, which has no browser equivalent.
   * Default: every pick is dismissed (`null`).
   */
  pickDestination?: (kind: DestinationPickKind, startIn: string | null) => string | null;
```

Add to `operationError`'s `messages`: nothing new (`NODE_NOT_FOUND` is already there).

Replace `isSettings` and `clampSettings` with:

```ts
function isSettings(v: unknown): v is AppSettings {
  return isRecord(v) && v.version === 1 && isRecord(v.scanDefaults) && isRecord(v.performance);
}

/** `\\server\share` (lowercase) of a UNC path, else `null`. Mirrors `quarantine::share_of`. */
function shareOf(path: string): string | null {
  const m = /^\\\\(?![?.])([^\\]+)\\([^\\]+)/.exec(path);
  return m ? `\\\\${m[1]}\\${m[2]}`.toLowerCase() : null;
}

/** UNC, drive-rooted or POSIX-absolute. Mirrors `settings::is_full_path`. */
function isFullPath(value: string): boolean {
  const t = value.trim();
  return t.startsWith("\\\\") || /^[A-Za-z]:[\\/]/.test(t) || t.startsWith("/");
}

function fullPathOrNull(value: string | null | undefined): string | null {
  return typeof value === "string" && isFullPath(value) ? value.trim() : null;
}

/** Same rules as `SmbQuarantineSettings::validated`: normalise, drop, last wins. */
function normaliseShares(input: ShareQuarantine[] | undefined): ShareQuarantine[] {
  const out: ShareQuarantine[] = [];
  for (const entry of input ?? []) {
    const share = shareOf(String(entry.share ?? "").trim());
    const root = String(entry.root ?? "").trim();
    if (!share || !isFullPath(root) || shareOf(root) !== share) continue;
    const existing = out.find((s) => s.share === share);
    if (existing) existing.root = root;
    else out.push({ share, root });
  }
  return out;
}

function clampSettings(input: AppSettings): AppSettings {
  const performance = { ...DEFAULT_APP_SETTINGS.performance };
  for (const key of Object.keys(PERFORMANCE_LIMITS) as (keyof typeof PERFORMANCE_LIMITS)[]) {
    const { min, max } = PERFORMANCE_LIMITS[key];
    const raw = Number(input.performance[key]);
    performance[key] = Number.isFinite(raw) ? Math.min(max, Math.max(min, Math.round(raw))) : min;
  }
  // Rows written before these fields existed have no `operations`/`smbQuarantine`.
  const operations: Partial<AppSettings["operations"]> = input.operations ?? {};
  return {
    version: 1,
    scanDefaults: {
      ...DEFAULT_APP_SETTINGS.scanDefaults,
      ...input.scanDefaults,
      exclusions: [...(input.scanDefaults.exclusions ?? [])],
    },
    performance,
    operations: {
      collisionPolicy: operations.collisionPolicy === "keepBoth" ? "keepBoth" : "skip",
      archiveFolder: fullPathOrNull(operations.archiveFolder),
      copyMoveDestination: fullPathOrNull(operations.copyMoveDestination),
    },
    smbQuarantine: { shares: normaliseShares(input.smbQuarantine?.shares) },
  };
}
```

Inside `createMockBackend`, after `const operations = new MockOperationEngine(...)`, add:

```ts
const pickDestinationScript = options.pickDestination ?? (() => null);

/** Mirrors `commands::operations::resolve_roots`: group by share or suggested local root. */
function resolveQuarantineRoots(items: OperationItemRef[]): QuarantineRootEntry[] {
  const out: { key: string; entry: QuarantineRootEntry }[] = [];
  for (const item of items) {
    const [node] = query.nodesByIds(item.scanId, [item.nodeId]);
    if (!node) throw new Error("NODE_NOT_FOUND");
    const share = shareOf(node.displayPath);
    const base = share ?? node.displayPath.match(/^[A-Za-z]:/)?.[0] ?? "";
    const suggestion = `${base}\\.omnispace-quarantine`;
    const key = share ?? suggestion;
    const existing = out.find((e) => e.key === key);
    if (existing) {
      existing.entry.items.push(item);
      continue;
    }
    const configured = share
      ? settings.smbQuarantine.shares.find((s) => s.share === share)?.root
      : undefined;
    out.push({
      key,
      entry: {
        share,
        root: configured ?? suggestion,
        suggested: configured === undefined,
        items: [item],
      },
    });
  }
  return out.map((e) => e.entry);
}
```

In the `backend` object, after `deleteOperation: ...`, add:

```ts
    resolveQuarantineRoots: (items: OperationItemRef[]) =>
      runOperation(() => resolveQuarantineRoots(items)),
    pickDestination: (kind: DestinationPickKind, startIn: string | null) =>
      delay(pickDestinationScript(kind, startIn)),
```

`query.nodesByIds` throws when the scan is unknown (`this.open(scanId)`); that error is wrapped by `runOperation` into an operation `AppError` like every other operation call.

- [ ] **Step 7: Run — expect pass**

```
pnpm vitest run src/lib/backend/__tests__/mock-operation-defaults.test.ts src/lib/backend/__tests__ src/features/settings
pnpm typecheck && pnpm lint
```

Expected: new file passes (7 tests); existing backend and settings tests still pass; typecheck/lint clean. If `packaged-build-binding.test.ts` or any test enumerates backend methods, it now sees the two new ones on both adapters.

- [ ] **Step 8: Commit**

```
git add src/lib/tauri src/lib/backend
git commit -m "feat(backend): mirror operation defaults, root resolver and picker"
```

---

### Task 6: Hooks — `useResolveQuarantineRoots`, `usePickDestination`

**Files:**

- Modify: `src/features/operations/hooks.ts` (after `useOperationCapabilities`, line 92)

No separate test: both are one-line `useMutation` wrappers exercised by the card and prompt tests in Tasks 7–9.

- [ ] **Step 1: Implement**

Extend the type import in `src/features/operations/hooks.ts` with `DestinationPickKind` and `OperationItemRef`, then add after `useOperationCapabilities`:

```ts
/** One quarantine root per share in the selection. Read-only; nothing is planned. */
export function useResolveQuarantineRoots() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (items: OperationItemRef[]) => backend.resolveQuarantineRoots(items),
  });
}

/** Native destination picker. Resolves `null` when the user dismisses the dialog. */
export function usePickDestination() {
  const backend = useBackend();
  return useMutation({
    mutationFn: (args: { kind: DestinationPickKind; startIn: string | null }) =>
      backend.pickDestination(args.kind, args.startIn),
  });
}
```

- [ ] **Step 2: Verify**

```
pnpm typecheck && pnpm lint
```

Expected: clean.

- [ ] **Step 3: Commit**

```
git add src/features/operations/hooks.ts
git commit -m "feat(operations): hooks for quarantine roots and the picker"
```

---

### Task 7: `OperationsCard`

**Files:**

- Create: `src/features/settings/components/OperationsCard.tsx`
- Create: `src/features/settings/__tests__/operation-defaults.test.tsx`

- [ ] **Step 1: Write the failing test**

Create `src/features/settings/__tests__/operation-defaults.test.tsx`:

```tsx
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

import { OperationsCard } from "../components/OperationsCard";

function setup(ui: React.ReactElement, options: Parameters<typeof createMockBackend>[0] = {}) {
  const backend = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    storage: memoryStorage(),
    ...options,
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>{ui}</ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return backend;
}

describe("Settings: file operations", () => {
  it("saves the collision default and both folders", async () => {
    const user = userEvent.setup();
    const backend = setup(<OperationsCard />);
    const save = await screen.findByRole("button", { name: "Save file operations" });
    expect(save).toBeDisabled();
    expect(screen.getByRole("radio", { name: "Skip it and report" })).toBeChecked();
    expect(screen.getByText(/Overwrite is never a default/)).toBeInTheDocument();

    await user.click(screen.getByRole("radio", { name: "Keep both (suffix the new one)" }));
    await user.type(
      screen.getByRole("textbox", { name: "Default archive folder" }),
      "D:\\Archives",
    );
    const copyMove = screen.getByRole("textbox", { name: "Default copy / move destination" });
    expect(copyMove).toHaveAttribute("placeholder", "Leave empty to always ask");
    await user.type(copyMove, "\\\\fs01\\eng\\staging");
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument();
    await user.click(save);
    expect(await screen.findByText("Saved")).toBeInTheDocument();

    expect((await backend.getAppSettings()).operations).toEqual({
      collisionPolicy: "keepBoth",
      archiveFolder: "D:\\Archives",
      copyMoveDestination: "\\\\fs01\\eng\\staging",
    });
  });

  it("shows what the backend kept when a folder is not a full path", async () => {
    const user = userEvent.setup();
    setup(<OperationsCard />);
    const archive = await screen.findByRole("textbox", { name: "Default archive folder" });
    await user.type(archive, "archives");
    await user.click(screen.getByRole("button", { name: "Save file operations" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(archive).toHaveValue("");
  });

  it("fills a field from the native picker and leaves it alone on cancel", async () => {
    const user = userEvent.setup();
    setup(<OperationsCard />, {
      pickDestination: (kind, startIn) => (startIn === null ? "D:\\Picked" : null),
    });
    const archive = await screen.findByRole("textbox", { name: "Default archive folder" });
    await user.click(screen.getByRole("button", { name: "Choose default archive folder" }));
    expect(await screen.findByDisplayValue("D:\\Picked")).toBe(archive);
    // Second pick: startIn is now "D:\\Picked", the script cancels, value stays.
    await user.click(screen.getByRole("button", { name: "Choose default archive folder" }));
    expect(archive).toHaveValue("D:\\Picked");
  });
});
```

(Task 8 adds `SmbQuarantineCard` tests to this same file, along with its import.)

- [ ] **Step 2: Run — expect failure**

```
pnpm vitest run src/features/settings/__tests__/operation-defaults.test.tsx
```

Expected: `Failed to resolve import "../components/OperationsCard"`.

- [ ] **Step 3: Implement the card**

Create `src/features/settings/components/OperationsCard.tsx`:

```tsx
import { FolderOpen, Loader2 } from "lucide-react";
import { useId, useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { Skeleton } from "@/components/ui/skeleton";
import { usePickDestination } from "@/features/operations/hooks";
import type { OperationDefaults } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { useAppSettings, useUpdateAppSettings } from "../hooks";

/** Editable mirror of `OperationDefaults`; empty string stands in for `null`. */
interface OperationsDraft {
  collisionPolicy: "skip" | "keepBoth";
  archiveFolder: string;
  copyMoveDestination: string;
}

function toDraft(defaults: OperationDefaults): OperationsDraft {
  return {
    collisionPolicy: defaults.collisionPolicy === "keepBoth" ? "keepBoth" : "skip",
    archiveFolder: defaults.archiveFolder ?? "",
    copyMoveDestination: defaults.copyMoveDestination ?? "",
  };
}

function fromDraft(draft: OperationsDraft): OperationDefaults {
  return {
    collisionPolicy: draft.collisionPolicy,
    archiveFolder: draft.archiveFolder.trim() || null,
    copyMoveDestination: draft.copyMoveDestination.trim() || null,
  };
}

/**
 * Defaults that prefill an operation prompt (spec §1 "File operations"). The
 * backend coerces Overwrite to Skip and drops relative folders; whatever it
 * returns is what the card shows next.
 */
export function OperationsCard() {
  const settings = useAppSettings();
  const update = useUpdateAppSettings();
  const pick = usePickDestination();
  const id = useId();
  // `null` = no local edits; mirror whatever the backend last returned.
  const [edits, setEdits] = useState<OperationsDraft | null>(null);
  const draft = edits ?? (settings.data ? toDraft(settings.data.operations) : null);

  const dirty =
    settings.data !== undefined &&
    draft !== null &&
    JSON.stringify(fromDraft(draft)) !== JSON.stringify(settings.data.operations);

  const save = () => {
    if (!settings.data || !draft) return;
    update.mutate(
      { ...settings.data, operations: fromDraft(draft) },
      { onSuccess: () => setEdits(null) },
    );
  };

  const choose = (field: "archiveFolder" | "copyMoveDestination") => {
    if (!draft) return;
    pick.mutate(
      { kind: "folder", startIn: draft[field].trim() || null },
      {
        onSuccess: (picked) => {
          if (picked !== null) setEdits({ ...draft, [field]: picked });
        },
      },
    );
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>File operations</CardTitle>
        <CardDescription>
          Defaults that prefill an operation. You still confirm every operation.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {settings.isPending && (
          <Skeleton className="h-40" aria-label="Loading file operation settings" />
        )}
        {settings.isError && (
          <ErrorState
            compact
            error={toAppError(settings.error)}
            onRetry={() => void settings.refetch()}
          />
        )}
        {draft && (
          <>
            <fieldset className="flex flex-col gap-2">
              <legend className="mb-1 font-medium">When a file already exists</legend>
              <RadioGroup
                value={draft.collisionPolicy}
                onValueChange={(value) =>
                  setEdits({
                    ...draft,
                    collisionPolicy: value === "keepBoth" ? "keepBoth" : "skip",
                  })
                }
              >
                <div className="flex items-center gap-2">
                  <RadioGroupItem id={`${id}-skip`} value="skip" />
                  <Label htmlFor={`${id}-skip`}>Skip it and report</Label>
                </div>
                <div className="flex items-center gap-2">
                  <RadioGroupItem id={`${id}-keep`} value="keepBoth" />
                  <Label htmlFor={`${id}-keep`}>Keep both (suffix the new one)</Label>
                </div>
              </RadioGroup>
              <p className="text-muted-foreground text-xs">
                Overwrite is never a default; it stays a per-item choice in the preview.
              </p>
            </fieldset>

            <div className="flex flex-col gap-1">
              <Label htmlFor={`${id}-archive`}>Default archive folder</Label>
              <div className="flex gap-2">
                <Input
                  id={`${id}-archive`}
                  value={draft.archiveFolder}
                  autoComplete="off"
                  placeholder="Leave empty to always ask"
                  onChange={(e) => setEdits({ ...draft, archiveFolder: e.target.value })}
                />
                <Button
                  variant="outline"
                  aria-label="Choose default archive folder"
                  disabled={pick.isPending}
                  onClick={() => choose("archiveFolder")}
                >
                  <FolderOpen aria-hidden="true" /> Edit…
                </Button>
              </div>
            </div>

            <div className="flex flex-col gap-1">
              <Label htmlFor={`${id}-copy-move`}>Default copy / move destination</Label>
              <div className="flex gap-2">
                <Input
                  id={`${id}-copy-move`}
                  value={draft.copyMoveDestination}
                  autoComplete="off"
                  placeholder="Leave empty to always ask"
                  onChange={(e) => setEdits({ ...draft, copyMoveDestination: e.target.value })}
                />
                <Button
                  variant="outline"
                  aria-label="Choose default copy / move destination"
                  disabled={pick.isPending}
                  onClick={() => choose("copyMoveDestination")}
                >
                  <FolderOpen aria-hidden="true" /> Edit…
                </Button>
              </div>
            </div>

            {pick.isError && <ErrorState compact error={toAppError(pick.error)} />}
            {update.isError && (
              <ErrorState compact error={toAppError(update.error)} onRetry={save} />
            )}
            <div className="flex items-center justify-end gap-2">
              <span className="text-muted-foreground text-xs" role="status">
                {update.isSuccess && !dirty ? "Saved" : dirty ? "Unsaved changes" : ""}
              </span>
              <Button onClick={save} disabled={!dirty || update.isPending}>
                {update.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
                Save file operations
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
```

`ErrorState`'s `onRetry` is optional (`src/components/states/error-state.tsx` line 13), so the picker error renders without a retry.

- [ ] **Step 4: Run — expect pass**

```
pnpm vitest run src/features/settings/__tests__/operation-defaults.test.tsx
pnpm typecheck && pnpm lint
```

Expected: 3 tests pass. In test 2 the "Saved" state proves the card re-mirrors the backend row (`archiveFolder: null` → empty field) because `setEdits(null)` on success.

- [ ] **Step 5: Commit**

```
git add src/features/settings/components/OperationsCard.tsx src/features/settings/__tests__/operation-defaults.test.tsx
git commit -m "feat(settings): file operations card with collision and folder defaults"
```

---

### Task 8: `SmbQuarantineCard` with dropped-entries status line

**Files:**

- Create: `src/features/settings/components/SmbQuarantineCard.tsx`
- Modify: `src/features/settings/__tests__/operation-defaults.test.tsx`

- [ ] **Step 1: Write the failing tests**

Add `import { SmbQuarantineCard } from "../components/SmbQuarantineCard";` to the test file and append:

```tsx
describe("Settings: SMB quarantine", () => {
  it("adds, edits, saves and removes share rows", async () => {
    const user = userEvent.setup();
    const backend = setup(<SmbQuarantineCard />);
    expect(await screen.findByText(/stay on the same share/)).toBeInTheDocument();
    expect(screen.getByText(/\\\\server\\share\\\.omnispace-quarantine/)).toBeInTheDocument();
    const save = screen.getByRole("button", { name: "Save SMB quarantine" });
    expect(save).toBeDisabled();

    await user.click(screen.getByRole("button", { name: "Add share" }));
    await user.type(screen.getByRole("textbox", { name: "Share 1" }), "\\\\FS01\\Eng");
    await user.type(
      screen.getByRole("textbox", { name: "Quarantine folder 1" }),
      "\\\\fs01\\eng\\q",
    );
    await user.click(save);
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect((await backend.getAppSettings()).smbQuarantine.shares).toEqual([
      { share: "\\\\fs01\\eng", root: "\\\\fs01\\eng\\q" },
    ]);
    // The row now shows the normalised share.
    expect(screen.getByRole("textbox", { name: "Share 1" })).toHaveValue("\\\\fs01\\eng");

    await user.click(screen.getByRole("button", { name: "Remove share 1" }));
    await user.click(screen.getByRole("button", { name: "Save SMB quarantine" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect((await backend.getAppSettings()).smbQuarantine.shares).toEqual([]);
  });

  it("reports rows the backend dropped in one status line", async () => {
    const user = userEvent.setup();
    setup(<SmbQuarantineCard />);
    await screen.findByRole("button", { name: "Add share" });
    await user.click(screen.getByRole("button", { name: "Add share" }));
    await user.click(screen.getByRole("button", { name: "Add share" }));
    await user.click(screen.getByRole("button", { name: "Add share" }));
    await user.type(screen.getByRole("textbox", { name: "Share 1" }), "\\\\fs01\\eng");
    await user.type(
      screen.getByRole("textbox", { name: "Quarantine folder 1" }),
      "\\\\fs01\\eng\\q",
    );
    await user.type(screen.getByRole("textbox", { name: "Share 2" }), "\\\\fs02\\home$");
    await user.type(
      screen.getByRole("textbox", { name: "Quarantine folder 2" }),
      "\\\\fs01\\eng\\q2",
    );
    await user.type(screen.getByRole("textbox", { name: "Share 3" }), "\\\\fs03\\finance");
    await user.type(screen.getByRole("textbox", { name: "Quarantine folder 3" }), "relative");
    await user.click(screen.getByRole("button", { name: "Save SMB quarantine" }));

    const status = await screen.findByText("2 entries were not saved: folder is not on the share");
    expect(status).toHaveAttribute("role", "status");
    expect(screen.getAllByRole("textbox", { name: /^Share \d$/ })).toHaveLength(1);
    expect(screen.getByRole("textbox", { name: "Share 1" })).toHaveValue("\\\\fs01\\eng");
  });

  it("fills a folder from the picker", async () => {
    const user = userEvent.setup();
    setup(<SmbQuarantineCard />, { pickDestination: () => "\\\\fs01\\eng\\picked" });
    await user.click(await screen.findByRole("button", { name: "Add share" }));
    await user.click(screen.getByRole("button", { name: "Choose quarantine folder 1" }));
    expect(screen.getByRole("textbox", { name: "Quarantine folder 1" })).toHaveValue(
      "\\\\fs01\\eng\\picked",
    );
  });
});
```

- [ ] **Step 2: Run — expect failure**

```
pnpm vitest run src/features/settings/__tests__/operation-defaults.test.tsx
```

Expected: `Failed to resolve import "../components/SmbQuarantineCard"`.

- [ ] **Step 3: Implement the card**

Create `src/features/settings/components/SmbQuarantineCard.tsx`:

```tsx
import { FolderOpen, Loader2, Plus, X } from "lucide-react";
import { useState } from "react";

import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Skeleton } from "@/components/ui/skeleton";
import { usePickDestination } from "@/features/operations/hooks";
import type { ShareQuarantine } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import { useAppSettings, useUpdateAppSettings } from "../hooks";

/** Rows the user typed that are not (share, root)-equal to any saved row. */
function droppedCount(submitted: ShareQuarantine[], saved: ShareQuarantine[]): number {
  return submitted.filter(
    (row) =>
      !saved.some(
        (s) =>
          s.share === row.share.trim().replace(/\\+$/, "").toLowerCase() &&
          s.root === row.root.trim(),
      ),
  ).length;
}

/**
 * Per-share quarantine roots (spec §1 "SMB quarantine", PRD FR-905). The
 * backend normalises shares and drops rows whose folder is not on the share;
 * after a save the card shows the stored rows and one status line for the
 * rest.
 */
export function SmbQuarantineCard() {
  const settings = useAppSettings();
  const update = useUpdateAppSettings();
  const pick = usePickDestination();
  // `null` = no local edits; mirror whatever the backend last returned.
  const [edits, setEdits] = useState<ShareQuarantine[] | null>(null);
  const [dropped, setDropped] = useState(0);
  const rows = edits ?? settings.data?.smbQuarantine.shares ?? null;

  const dirty =
    settings.data !== undefined &&
    rows !== null &&
    JSON.stringify(rows) !== JSON.stringify(settings.data.smbQuarantine.shares);

  const setRow = (index: number, patch: Partial<ShareQuarantine>) => {
    if (!rows) return;
    setEdits(rows.map((row, i) => (i === index ? { ...row, ...patch } : row)));
  };

  const save = () => {
    if (!settings.data || !rows) return;
    // Blank rows are noise the user added and never filled in, not a failure.
    const submitted = rows.filter((r) => r.share.trim() !== "" || r.root.trim() !== "");
    update.mutate(
      { ...settings.data, smbQuarantine: { shares: submitted } },
      {
        onSuccess: (saved) => {
          setEdits(null);
          setDropped(droppedCount(submitted, saved.smbQuarantine.shares));
        },
      },
    );
  };

  const choose = (index: number) => {
    if (!rows) return;
    const current = rows[index];
    if (!current) return;
    pick.mutate(
      { kind: "folder", startIn: current.root.trim() || null },
      {
        onSuccess: (picked) => {
          if (picked !== null) setRow(index, { root: picked });
        },
      },
    );
  };

  return (
    <Card>
      <CardHeader>
        <CardTitle>SMB quarantine</CardTitle>
        <CardDescription>
          Quarantined files stay on the same share. Shares without an entry are suggested{" "}
          <code>\\server\share\.omnispace-quarantine</code> and confirmed per run.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {settings.isPending && (
          <Skeleton className="h-40" aria-label="Loading SMB quarantine settings" />
        )}
        {settings.isError && (
          <ErrorState
            compact
            error={toAppError(settings.error)}
            onRetry={() => void settings.refetch()}
          />
        )}
        {rows && (
          <>
            <div className="overflow-x-auto">
              <table className="w-full text-sm">
                <thead>
                  <tr className="text-muted-foreground text-left text-xs">
                    <th scope="col" className="pr-2 pb-1 font-medium">
                      Share
                    </th>
                    <th scope="col" className="pr-2 pb-1 font-medium">
                      Quarantine folder
                    </th>
                    <th scope="col" className="pb-1">
                      <span className="sr-only">Remove</span>
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {rows.length === 0 && (
                    <tr>
                      <td colSpan={3} className="text-muted-foreground py-2 text-xs">
                        No shares configured.
                      </td>
                    </tr>
                  )}
                  {rows.map((row, index) => (
                    <tr key={index}>
                      <td className="py-1 pr-2">
                        <Input
                          aria-label={`Share ${index + 1}`}
                          value={row.share}
                          autoComplete="off"
                          placeholder="\\server\share"
                          onChange={(e) => setRow(index, { share: e.target.value })}
                        />
                      </td>
                      <td className="py-1 pr-2">
                        <div className="flex gap-2">
                          <Input
                            aria-label={`Quarantine folder ${index + 1}`}
                            value={row.root}
                            autoComplete="off"
                            placeholder="\\server\share\.omnispace-quarantine"
                            onChange={(e) => setRow(index, { root: e.target.value })}
                          />
                          <Button
                            variant="outline"
                            aria-label={`Choose quarantine folder ${index + 1}`}
                            disabled={pick.isPending}
                            onClick={() => choose(index)}
                          >
                            <FolderOpen aria-hidden="true" /> Edit…
                          </Button>
                        </div>
                      </td>
                      <td className="py-1">
                        <Button
                          variant="ghost"
                          size="icon"
                          aria-label={`Remove share ${index + 1}`}
                          onClick={() => setEdits(rows.filter((_, i) => i !== index))}
                        >
                          <X aria-hidden="true" />
                        </Button>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <div>
              <Button
                variant="outline"
                size="sm"
                onClick={() => setEdits([...rows, { share: "", root: "" }])}
              >
                <Plus aria-hidden="true" /> Add share
              </Button>
            </div>

            {dropped > 0 && (
              <p role="status" className="text-warning-foreground dark:text-warning text-xs">
                {dropped === 1
                  ? "1 entry was not saved: folder is not on the share"
                  : `${dropped} entries were not saved: folder is not on the share`}
              </p>
            )}
            {pick.isError && <ErrorState compact error={toAppError(pick.error)} />}
            {update.isError && (
              <ErrorState compact error={toAppError(update.error)} onRetry={save} />
            )}
            <div className="flex items-center justify-end gap-2">
              <span className="text-muted-foreground text-xs" role="status">
                {update.isSuccess && !dirty ? "Saved" : dirty ? "Unsaved changes" : ""}
              </span>
              <Button onClick={save} disabled={!dirty || update.isPending}>
                {update.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
                Save SMB quarantine
              </Button>
            </div>
          </>
        )}
      </CardContent>
    </Card>
  );
}
```

`Button` has an `icon` size variant (`src/components/ui/button.tsx` line 24).

Note on the test's `findByText("2 entries were not saved…")` while a second `role="status"` span shows "Saved": both are fine — the assertion queries by text, then checks that element's role.

- [ ] **Step 4: Run — expect pass**

```
pnpm vitest run src/features/settings/__tests__/operation-defaults.test.tsx
pnpm typecheck && pnpm lint
```

Expected: 6 tests pass.

- [ ] **Step 5: Commit**

```
git add src/features/settings/components/SmbQuarantineCard.tsx src/features/settings/__tests__/operation-defaults.test.tsx
git commit -m "feat(settings): per-share SMB quarantine table with dropped-row status"
```

---

### Task 9: Wire the cards into `SettingsPage`

**Files:**

- Modify: `src/features/settings/SettingsPage.tsx` (imports lines 10–13; grid lines 26–85)
- Modify: `src/features/settings/__tests__/settings.test.tsx` (append one test)

- [ ] **Step 1: Write the failing test**

Append to the `describe("Settings: scan defaults and performance", ...)` block in `src/features/settings/__tests__/settings.test.tsx`:

```tsx
it("places file operations and SMB quarantine after Performance and before AI provider", async () => {
  setup();
  await screen.findByText("Performance");
  const titles = screen
    .getAllByText(/^(Performance|File operations|SMB quarantine|AI provider)$/)
    .map((el) => el.textContent);
  expect(titles).toEqual(["Performance", "File operations", "SMB quarantine", "AI provider"]);
});
```

The AI card's title is exactly "AI provider" (`src/features/settings/components/AiProviderCard.tsx` line 74).

- [ ] **Step 2: Run — expect failure**

```
pnpm vitest run src/features/settings/__tests__/settings.test.tsx
```

Expected: the new test fails (`["Performance", "AI provider"]`).

- [ ] **Step 3: Implement**

In `src/features/settings/SettingsPage.tsx`, add imports:

```tsx
import { OperationsCard } from "./components/OperationsCard";
import { SmbQuarantineCard } from "./components/SmbQuarantineCard";
```

and change the grid so the order is ScanDefaults (full width), Performance, **File operations**, **SMB quarantine (full width)**, Backend, Updates, AI provider:

```tsx
<div className="mx-auto grid max-w-5xl gap-4 lg:grid-cols-2">
  <div className="lg:col-span-2">
    <ScanDefaultsCard />
  </div>
  <PerformanceCard />
  <OperationsCard />
  <div className="lg:col-span-2">
    <SmbQuarantineCard />
  </div>
  <Card>...unchanged Backend card...</Card>
  <UpdatesCard />
  <AiProviderCard />
</div>
```

- [ ] **Step 4: Run — expect pass**

```
pnpm vitest run src/features/settings
pnpm typecheck && pnpm lint
```

- [ ] **Step 5: Commit**

```
git add src/features/settings/SettingsPage.tsx src/features/settings/__tests__/settings.test.tsx
git commit -m "feat(settings): show file operation and SMB quarantine cards"
```

---

### Task 10: `SelectionOperations` prefill — copy/move/archive defaults, per-share quarantine rows, one plan per share

**Files:**

- Modify: `src/features/operations/components/SelectionOperations.tsx`
- Modify: `src/features/operations/__tests__/operations.test.tsx`

Behaviour (spec §2):

- Copy / Move prompt prefilled with `operations.copyMoveDestination ?? ""`; Archive with `operations.archiveFolder ?? ""`. Rename unchanged.
- Quarantine prompt: calls `resolveQuarantineRoots(items)`; shows one row per entry (label = share or "Local drive", an `Input` per row, `suggested — not configured` tag when `suggested`); when more than one row, a note "This will run as N operations, one per share."; submit builds one plan per row with that row's `items` and root, and previews/confirms them **in turn**: the next plan is previewed only after the current preview is confirmed and started, or dismissed.
- Every plan's `collisionPolicy` comes from `settings.data?.operations.collisionPolicy ?? DEFAULT_COLLISION_POLICY`.
- `capabilities.suggestedQuarantineRoot` is no longer used for prefill (the resolver replaces it); `useOperationCapabilities` stays for the Recycle Bin gate.

- [ ] **Step 1: Write the failing tests**

Append to `describe("file operations", ...)` in `src/features/operations/__tests__/operations.test.tsx`:

```tsx
it("prefills copy, move and archive prompts from the Settings defaults", async () => {
  const backend = mock();
  const settings = await backend.getAppSettings();
  await backend.updateAppSettings({
    ...settings,
    operations: {
      collisionPolicy: "keepBoth",
      archiveFolder: "D:\\Archives",
      copyMoveDestination: "D:\\Staging",
    },
  });
  const items = await selection(backend);
  const user = userEvent.setup();
  renderWithProviders(<SelectionOperations items={items} initiatedBy="test selection" />, backend);
  const bar = await screen.findByRole("group", { name: "File operations" });

  await user.click(within(bar).getByRole("button", { name: /^copy$/i }));
  let dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("D:\\Staging"),
  );
  await user.click(within(dialog).getByRole("button", { name: /cancel/i }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

  await user.click(within(bar).getByRole("button", { name: /^move$/i }));
  dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("D:\\Staging"),
  );
  await user.click(within(dialog).getByRole("button", { name: /cancel/i }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

  await user.click(within(bar).getByRole("button", { name: /archive to zip/i }));
  dialog = await screen.findByRole("dialog");
  await waitFor(() =>
    expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("D:\\Archives"),
  );
  // The plan carries the configured collision policy: confirm and read the journal.
  await user.click(within(dialog).getByRole("button", { name: /archive to zip/i }));
  const preview = await screen.findByRole("dialog");
  await user.click(within(preview).getByRole("button", { name: /archive to zip/i }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  const [record] = await backend.listOperations();
  expect(record?.collisionPolicy).toBe("keepBoth");
  backend.dispose();
});

it("leaves the destination empty when no default is configured", async () => {
  const backend = mock();
  const items = await selection(backend);
  const user = userEvent.setup();
  renderWithProviders(<SelectionOperations items={items} initiatedBy="test selection" />, backend);
  const bar = await screen.findByRole("group", { name: "File operations" });
  await user.click(within(bar).getByRole("button", { name: /^copy$/i }));
  const dialog = await screen.findByRole("dialog");
  expect(within(dialog).getByRole("textbox", { name: "Path" })).toHaveValue("");
  expect(within(dialog).getByRole("button", { name: /^copy$/i })).toBeDisabled();
  backend.dispose();
});

it("quarantine shows one row per share, tags suggestions, and runs one plan per share", async () => {
  const backend = mock();
  const settings = await backend.getAppSettings();
  await backend.updateAppSettings({
    ...settings,
    smbQuarantine: {
      shares: [{ share: "\\\\fs02.corp.example\\home$", root: "\\\\fs02.corp.example\\home$\\q" }],
    },
  });
  const local = await selectionFrom(backend, "scan-completed-01", 1);
  const share = await selectionFrom(backend, "scan-errors-01", 1);
  const user = userEvent.setup();
  renderWithProviders(
    <SelectionOperations items={[...local, ...share]} initiatedBy="test selection" />,
    backend,
  );
  const bar = await screen.findByRole("group", { name: "File operations" });
  await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));

  const dialog = await screen.findByRole("dialog");
  const localRow = await within(dialog).findByRole("textbox", {
    name: "Quarantine folder for Local drive",
  });
  expect(localRow).toHaveValue("C:\\.omnispace-quarantine");
  const shareRow = within(dialog).getByRole("textbox", {
    name: "Quarantine folder for \\\\fs02.corp.example\\home$",
  });
  expect(shareRow).toHaveValue("\\\\fs02.corp.example\\home$\\q");
  expect(within(dialog).getAllByText("suggested — not configured")).toHaveLength(1);
  expect(within(dialog).getByText("This will run as 2 operations, one per share.")).toBeVisible();

  await user.click(within(dialog).getByRole("button", { name: /^quarantine$/i }));

  // First preview: the local drive. Confirm it.
  let preview = await screen.findByRole("dialog");
  expect(within(preview).getByText(/C:\\\.omnispace-quarantine/)).toBeInTheDocument();
  await user.click(within(preview).getByRole("button", { name: /^quarantine$/i }));

  // Second preview follows automatically: the share.
  await waitFor(() => {
    const next = screen.getByRole("dialog");
    expect(within(next).getByText(/fs02\.corp\.example\\home\$\\q/)).toBeInTheDocument();
  });
  preview = screen.getByRole("dialog");
  await user.click(within(preview).getByRole("button", { name: /^quarantine$/i }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

  const journal = await backend.listOperations();
  expect(journal).toHaveLength(2);
  expect(journal.map((r) => r.kind.kind)).toEqual(["quarantine", "quarantine"]);
  backend.dispose();
});

it("a single-share quarantine does not mention multiple operations", async () => {
  const backend = mock();
  const items = await selectionFrom(backend, "scan-completed-01", 2);
  const user = userEvent.setup();
  renderWithProviders(<SelectionOperations items={items} initiatedBy="test selection" />, backend);
  const bar = await screen.findByRole("group", { name: "File operations" });
  await user.click(within(bar).getByRole("button", { name: /^quarantine$/i }));
  const dialog = await screen.findByRole("dialog");
  await within(dialog).findByRole("textbox", { name: "Quarantine folder for Local drive" });
  expect(within(dialog).queryByText(/one per share/)).toBeNull();
  backend.dispose();
});
```

Add this helper next to `selection` at the top of the test file:

```ts
async function selectionFrom(
  backend: ReturnType<typeof mock>,
  scanId: string,
  count: number,
): Promise<OperationItemRef[]> {
  const largest = await backend.getLargestFiles({ scanId, limit: 20 });
  return largest.items
    .filter((n) => n.node.objectType === "file")
    .slice(0, count)
    .map((n) => ({ scanId, nodeId: n.node.nodeId }));
}
```

`OperationPreviewDialog` renders `preview.destination` verbatim (line 95–99), which is what the two quarantine destination regexes match; it does not render the collision policy, which is why the archive test reads it from the journal record instead. The preview's confirm button carries the operation label (`OPERATION_LABELS[kind]`) — check with `grep -n "OPERATION_LABELS\|onConfirm" src/features/operations/components/OperationPreviewDialog.tsx` and use its exact text for the `/^quarantine$/i` and `/archive to zip/i` confirm clicks.

- [ ] **Step 2: Run — expect failure**

```
pnpm vitest run src/features/operations/__tests__/operations.test.tsx
```

Expected: the four new tests fail (prompt value is `""`, no per-share rows, no note).

- [ ] **Step 3: Implement**

Rewrite `src/features/operations/components/SelectionOperations.tsx`:

```tsx
import { Archive, Copy, FolderInput, PencilLine, ShieldAlert, Trash2, Undo2 } from "lucide-react";
import { useState } from "react";

import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { useAppSettings } from "@/features/settings/hooks";
import { AppErrorException } from "@/lib/tauri";
import type {
  OperationItemRef,
  OperationKind,
  OperationKindId,
  OperationPlan,
  OperationPreview,
  QuarantineRootEntry,
} from "@/lib/tauri";
import { DEFAULT_COLLISION_POLICY, OPERATION_LABELS } from "@/lib/tauri";

import {
  useDiscardOperationPreview,
  useExecuteOperation,
  useOperationCapabilities,
  usePreviewOperation,
  useResolveQuarantineRoots,
} from "../hooks";
import { OperationPreviewDialog } from "./OperationPreviewDialog";

/** Actions that need a destination path before they can be previewed. */
const NEEDS_DESTINATION: Partial<Record<OperationKindId, { title: string; hint: string }>> = {
  copy: { title: "Copy to", hint: "Full path of the destination folder" },
  move: { title: "Move to", hint: "Full path of the destination folder" },
  archiveZip: { title: "Archive to", hint: "Full path of the ZIP file to create" },
  quarantine: {
    title: "Quarantine folder",
    hint: "Quarantined files stay on the share they are on; confirm one folder per share",
  },
  rename: { title: "New name", hint: "A name only — no folders, no path separators" },
};

/**
 * One prompt at a time. Single-value kinds hold `value`; quarantine holds one
 * editable root per share (spec §2), each with the items on that share.
 */
type Prompt =
  | { kind: "copy" | "move" | "archiveZip" | "rename"; value: string }
  | { kind: "quarantine"; rows: QuarantineRootEntry[] };

interface SelectionOperationsProps {
  items: readonly OperationItemRef[];
  /** Where the selection came from; recorded in the journal (PRD FR-906). */
  initiatedBy: string;
  /** A path from the selection, used for the Recycle Bin capability check. */
  contextPath?: string;
  onCompleted?: (operationId: string) => void;
  /**
   * When set, every action is disabled and this explanation is shown instead
   * (e.g. an imported scan: its paths have not been revalidated against this
   * machine's filesystem — see ADR-012 "Known gaps"). No reconciliation flow
   * is invented here; the selection is simply blocked.
   */
  disabledReason?: string;
}

function shareLabel(entry: QuarantineRootEntry): string {
  return entry.share ?? "Local drive";
}

/**
 * The actions offered for a selection (UX_SPEC §12). Nothing here mutates
 * anything: each button previews a plan, and the preview dialog is what the
 * user confirms.
 *
 * Recycle is offered only where a Recycle Bin exists, and permanent delete is
 * always a separate button — never a fallback for a refused recycle.
 *
 * A quarantine that spans shares becomes one plan per share, previewed and
 * confirmed in turn (`queue`); `OperationKind::Quarantine` keeps its single
 * root, and each plan is its own journal entry.
 */
export function SelectionOperations({
  items,
  initiatedBy,
  contextPath,
  onCompleted,
  disabledReason,
}: SelectionOperationsProps) {
  const capabilities = useOperationCapabilities(contextPath ?? null);
  const settings = useAppSettings();
  const preview = usePreviewOperation();
  const execute = useExecuteOperation();
  const discard = useDiscardOperationPreview();
  const resolveRoots = useResolveQuarantineRoots();
  const [prompt, setPrompt] = useState<Prompt | null>(null);
  const [pending, setPending] = useState<OperationPreview | null>(null);
  /** Plans still to preview once the current preview is confirmed or dismissed. */
  const [queue, setQueue] = useState<OperationPlan[]>([]);
  const [error, setError] = useState<string | null>(null);

  const blocked = disabledReason !== undefined;
  const single = items.length === 1;
  const disabled =
    blocked ||
    items.length === 0 ||
    preview.isPending ||
    execute.isPending ||
    resolveRoots.isPending;

  if (blocked) {
    return (
      <p role="status" className="text-muted-foreground text-xs">
        File operations are disabled for this scan: {disabledReason}
      </p>
    );
  }

  const defaults = settings.data?.operations;
  const collisionPolicy = defaults?.collisionPolicy ?? DEFAULT_COLLISION_POLICY;

  const plan = (kind: OperationKind, planItems: readonly OperationItemRef[]): OperationPlan => ({
    kind,
    items: [...planItems],
    collisionPolicy,
    initiatedBy,
  });

  const start = (first: OperationPlan, rest: OperationPlan[] = []) => {
    setError(null);
    setQueue(rest);
    preview.mutate(first, {
      onSuccess: (result) => setPending(result),
      onError: (e) => {
        setQueue([]);
        setError(
          e instanceof AppErrorException ? e.error.message : "The plan could not be previewed.",
        );
      },
    });
  };

  /** After a preview closes, move on to the next queued plan, if any. */
  const advance = () => {
    const [next, ...rest] = queue;
    if (next) start(next, rest);
  };

  const openPrompt = (kind: OperationKindId) => {
    switch (kind) {
      case "copy":
      case "move":
        return setPrompt({ kind, value: defaults?.copyMoveDestination ?? "" });
      case "archiveZip":
        return setPrompt({ kind, value: defaults?.archiveFolder ?? "" });
      case "rename":
        return setPrompt({ kind, value: "" });
      case "quarantine":
        setError(null);
        return resolveRoots.mutate([...items], {
          onSuccess: (rows) => setPrompt({ kind: "quarantine", rows }),
          onError: (e) =>
            setError(
              e instanceof AppErrorException
                ? e.error.message
                : "The quarantine folders could not be resolved.",
            ),
        });
      default:
        return undefined;
    }
  };

  const promptReady = (p: Prompt | null): boolean => {
    if (!p) return false;
    if (p.kind === "quarantine") {
      return p.rows.length > 0 && p.rows.every((r) => r.root.trim() !== "");
    }
    return p.value.trim() !== "";
  };

  const submitPrompt = () => {
    if (!prompt || !promptReady(prompt)) return;
    setPrompt(null);
    if (prompt.kind === "quarantine") {
      const plans = prompt.rows.map((row) =>
        plan({ kind: "quarantine", quarantineRoot: row.root.trim() }, row.items),
      );
      const [first, ...rest] = plans;
      if (first) start(first, rest);
      return;
    }
    const value = prompt.value.trim();
    switch (prompt.kind) {
      case "copy":
        return start(plan({ kind: "copy", destination: value }, items));
      case "move":
        return start(plan({ kind: "move", destination: value }, items));
      case "archiveZip":
        return start(plan({ kind: "archiveZip", destination: value }, items));
      case "rename":
        return start(plan({ kind: "rename", newName: value }, items));
      default:
        return undefined;
    }
  };

  const promptCopy = prompt ? NEEDS_DESTINATION[prompt.kind] : undefined;

  return (
    <>
      <div
        className="flex flex-wrap items-center gap-1.5"
        role="group"
        aria-label="File operations"
      >
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => openPrompt("copy")}
        >
          <Copy aria-hidden="true" /> {OPERATION_LABELS.copy}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => openPrompt("move")}
        >
          <FolderInput aria-hidden="true" /> {OPERATION_LABELS.move}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled || !single}
          title={single ? undefined : "Rename applies to a single item"}
          onClick={() => openPrompt("rename")}
        >
          <PencilLine aria-hidden="true" /> {OPERATION_LABELS.rename}
        </Button>
        <Button
          variant="outline"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => openPrompt("archiveZip")}
        >
          <Archive aria-hidden="true" /> {OPERATION_LABELS.archiveZip}
        </Button>
        {capabilities.data?.recycleBin && (
          <Button
            variant="outline"
            size="sm"
            className="border-warning/40 text-warning-foreground dark:text-warning h-7"
            disabled={disabled}
            onClick={() => start(plan({ kind: "recycle" }, items))}
          >
            <Undo2 aria-hidden="true" /> {OPERATION_LABELS.recycle}
          </Button>
        )}
        <Button
          variant="outline"
          size="sm"
          className="border-warning/40 text-warning-foreground dark:text-warning h-7"
          disabled={disabled}
          onClick={() => openPrompt("quarantine")}
        >
          <ShieldAlert aria-hidden="true" /> {OPERATION_LABELS.quarantine}
        </Button>
        <Button
          variant="destructive"
          size="sm"
          className="h-7"
          disabled={disabled}
          onClick={() => start(plan({ kind: "permanentDelete" }, items))}
        >
          <Trash2 aria-hidden="true" /> {OPERATION_LABELS.permanentDelete}
        </Button>
      </div>

      {error && (
        <p role="alert" className="text-destructive text-xs">
          {error}
        </p>
      )}

      <Dialog open={prompt !== null} onOpenChange={(open) => !open && setPrompt(null)}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>{promptCopy?.title ?? "Destination"}</DialogTitle>
            <DialogDescription>{promptCopy?.hint}</DialogDescription>
          </DialogHeader>
          {prompt && prompt.kind !== "quarantine" && (
            <div className="flex flex-col gap-1.5">
              <Label htmlFor="operation-destination">
                {prompt.kind === "rename" ? "New name" : "Path"}
              </Label>
              <Input
                id="operation-destination"
                value={prompt.value}
                autoComplete="off"
                onChange={(e) => setPrompt({ ...prompt, value: e.target.value })}
                onKeyDown={(e) => {
                  if (e.key === "Enter") submitPrompt();
                }}
              />
            </div>
          )}
          {prompt && prompt.kind === "quarantine" && (
            <div className="flex flex-col gap-3">
              {prompt.rows.map((row, index) => (
                <div key={row.share ?? row.root} className="flex flex-col gap-1.5">
                  <div className="flex items-center gap-2">
                    <Label htmlFor={`quarantine-root-${index}`}>{shareLabel(row)}</Label>
                    {row.suggested && (
                      <span className="bg-muted text-muted-foreground rounded px-1.5 py-0.5 text-xs">
                        suggested — not configured
                      </span>
                    )}
                  </div>
                  <Input
                    id={`quarantine-root-${index}`}
                    aria-label={`Quarantine folder for ${shareLabel(row)}`}
                    value={row.root}
                    autoComplete="off"
                    onChange={(e) =>
                      setPrompt({
                        ...prompt,
                        rows: prompt.rows.map((r, i) =>
                          i === index ? { ...r, root: e.target.value } : r,
                        ),
                      })
                    }
                    onKeyDown={(e) => {
                      if (e.key === "Enter") submitPrompt();
                    }}
                  />
                </div>
              ))}
              {prompt.rows.length > 1 && (
                <p className="text-muted-foreground text-xs">
                  This will run as {prompt.rows.length} operations, one per share.
                </p>
              )}
            </div>
          )}
          <DialogFooter>
            <Button variant="outline" onClick={() => setPrompt(null)}>
              Cancel
            </Button>
            <Button disabled={!promptReady(prompt)} onClick={submitPrompt}>
              {prompt ? OPERATION_LABELS[prompt.kind] : "Continue"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      <OperationPreviewDialog
        preview={pending}
        open={pending !== null}
        pending={execute.isPending}
        onOpenChange={(open) => {
          // Radix only calls this for a user dismissal -- Escape, the close
          // button, a click outside. Confirming and failing both clear
          // `pending` through the mutation callbacks below, which closes the
          // dialog by prop and does not come through here, so the preview
          // `execute` has already consumed is never discarded twice.
          if (open) return;
          if (pending) discard.mutate(pending.operationId);
          setPending(null);
          advance();
        }}
        onConfirm={(operationId) => {
          execute.mutate(operationId, {
            onSuccess: (record) => {
              setPending(null);
              onCompleted?.(record.operationId);
              advance();
            },
            onError: (e) => {
              setPending(null);
              setQueue([]);
              setError(
                e instanceof AppErrorException ? e.error.message : "The operation could not start.",
              );
            },
          });
        }}
      />
    </>
  );
}
```

Notes:

- `useAppSettings` lives in `src/features/settings/hooks.ts` and is keyed on `settingsKeys.app()`, the same cache entry the Settings cards write to.
- Dismissing one preview in a multi-share run moves on to the next share (the dismissed plan is discarded like today); the user cancels the remainder by dismissing each in turn. Simpler than a "cancel all" affordance, and a rare path; mention the alternative in the PR description.
- `contextPath` still feeds `useOperationCapabilities` for the Recycle Bin gate; its prop doc changes because the quarantine suggestion no longer comes from it.

- [ ] **Step 4: Run — expect pass**

```
pnpm vitest run src/features/operations src/features/explorer src/features/duplicates
pnpm typecheck && pnpm lint
```

Expected: the four new tests pass; the existing operations, imported-scan-gate, explorer and duplicates tests still pass (they only use permanent delete / recycle / the group's presence). If an existing test typed a quarantine root into `#operation-destination`, update it to the per-row `Quarantine folder for …` textbox.

- [ ] **Step 5: Commit**

```
git add src/features/operations/components/SelectionOperations.tsx src/features/operations/__tests__/operations.test.tsx
git commit -m "feat(operations): prefill prompts from defaults, one quarantine per share"
```

---

### Task 11: UX_SPEC Settings section

**Files:**

- Modify: `UX_SPEC.md` (append after `## 17. Responsive test matrix`)

Existing code references UX_SPEC §15 and §16 by number, so sections are not renumbered; the new section is appended as §18.

- [ ] **Step 1: Append**

Add to the end of `UX_SPEC.md`:

```markdown
## 18. Settings

Cards, in page order: Scan defaults; Performance; File operations; SMB
quarantine; Backend; Updates; AI provider. Each card saves its own slice of
the one `AppSettings` row and shows "Unsaved changes" / "Saved"; the backend
normalises, never rejects the row, and the card shows what was stored.

### File operations

- Radio: "Skip it and report" / "Keep both (suffix the new one)". Help text
  says Overwrite is never a default; it stays a per-item choice in the
  preview.
- Default archive folder — text field + **Edit…** (native folder picker).
- Default copy / move destination — text field + **Edit…**; placeholder
  "Leave empty to always ask".
- Defaults **prefill** the operation prompt; the prompt still opens.

### SMB quarantine

- Help text: quarantined files stay on the same share; shares without an
  entry are suggested `\\server\share\.omnispace-quarantine` and confirmed
  per run.
- Inline-editable table: Share, Quarantine folder (+ **Edit…**), Remove;
  "Add share" appends an empty row.
- After save, rows the backend dropped disappear and one `role="status"`
  line says "N entries were not saved: folder is not on the share".
- In the quarantine prompt, one row per share; rows without an entry carry a
  visible "suggested — not configured" tag; a selection across shares says
  "This will run as N operations, one per share" and is previewed and
  confirmed one share at a time.
```

- [ ] **Step 2: Verify formatting**

```
pnpm format:check
```

Expected: clean (prettier covers markdown; run `pnpm format` if it rewraps).

- [ ] **Step 3: Commit**

```
git add UX_SPEC.md
git commit -m "docs(ux): describe the Settings cards and per-share quarantine prompt"
```

---

### Task 12: Full gate

**Files:** none new.

- [ ] **Step 1: Run the full gate**

```
pnpm check
```

Expected: lint, typecheck, vitest, prettier, toolchain pin, `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` all green. Windows-gated code (`operations/windows.rs`) is not compiled locally; nothing in this PR touches it.

- [ ] **Step 2: Fix anything red, re-run, then commit any fix-ups**

```
git add -A
git commit -m "chore: satisfy the full gate for operation defaults"
```

(Only if the gate required changes; otherwise skip.)

- [ ] **Step 3: Manual check in the app (optional, `pnpm tauri dev`)**

Settings → File operations: pick a folder with **Edit…**, save, reload the page: values persist. SMB quarantine: add `\\server\share` with a root on another share, save: the row disappears and the status line reads "1 entry was not saved…". Scan workspace: select files, Quarantine: one row per share, note when more than one.

---

## Spec coverage

| Spec requirement (sections 1–2, plus the picker command from 3)                                                                                           | Task                                               |
| --------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------- |
| §1 `AppSettings` gains `operations` and `smb_quarantine` with `serde(default)`; no migration, `version` stays 1                                           | 1                                                  |
| §1 `OperationDefaults { collision_policy (default Skip), archive_folder, copy_move_destination }`                                                         | 1                                                  |
| §1 `SmbQuarantineSettings { shares }`, `ShareQuarantine { share (lowercase UNC), root }`                                                                  | 1                                                  |
| §1 Validation: Overwrite → Skip                                                                                                                           | 1                                                  |
| §1 Validation: non-absolute `archive_folder` / `copy_move_destination` → `None`                                                                           | 1                                                  |
| §1 Validation: share normalised lowercase; root not absolute or not on share via `share_of` → dropped; duplicates collapse, last wins; row never rejected | 1                                                  |
| §1 `update_app_settings` returns the row as stored                                                                                                        | 1 (existing `update` returns `validated()` result) |
| §1 Mirrored in `src/lib/tauri/dto/settings.ts` and the mock backend                                                                                       | 5                                                  |
| §1 UI: two cards after Performance, before AI provider, following `PerformanceCard`                                                                       | 7, 8, 9                                            |
| §1 File operations card: radio labels, Overwrite help text, archive folder + Edit…, copy/move destination + Edit… with "Leave empty to always ask", Save  | 7                                                  |
| §1 SMB quarantine card: help text, inline table (Share, Quarantine folder + Edit…, Remove), "Add share", Save                                             | 8                                                  |
| §1 After save, dropped rows disappear; single `role="status"` line "N entries were not saved: folder is not on the share"                                 | 8                                                  |
| §2 Copy/Move prompt prefilled with `copyMoveDestination` or empty                                                                                         | 10                                                 |
| §2 Archive prompt prefilled with `archiveFolder` or empty                                                                                                 | 10                                                 |
| §2 Quarantine prompt: per-share roots from `resolve_quarantine_roots`                                                                                     | 2, 10                                              |
| §2 `resolve_quarantine_roots` groups by share or local drive; mapped root when configured, else `suggested_root()` with `suggested: true`                 | 2                                                  |
| §2 Prompt shows one row per share; suggested rows carry "suggested — not configured"                                                                      | 10                                                 |
| §2 `OperationKind::Quarantine` keeps a single root; multi-share selection submits one plan per share, previewed and confirmed in turn                     | 10                                                 |
| §2 Prompt says "This will run as N operations, one per share."                                                                                            | 10                                                 |
| §2 Plan collision policy initialised from `operations.collisionPolicy`                                                                                    | 10                                                 |
| §3 `pick_destination(kind: "folder" \| "archive", start_in) -> Option<String>` using `DialogExt`, `None` on cancel, no new capability entries             | 3                                                  |
| §3 Start directory chain: current value if existing dir → Settings default → OS default, pure `start_dir` unit-tested                                     | 3                                                  |
| §3 Settings cards use the same picker command                                                                                                             | 7, 8                                               |
| Handler registration (`commands/mod.rs`) and `COMMANDS` in `invoke.ts`                                                                                    | 4, 5                                               |
| Frontend `pickDestination` wrapper and mock (scripted via `MockBackendOptions.pickDestination`)                                                           | 5                                                  |
| §7 Rust tests: settings round-trip with/without new fields; `validated()` drop/coerce; resolver mapping vs suggestion vs local drive; `start_dir` chain   | 1, 2, 3                                            |
| §7 Frontend tests: both cards edit/save and show dropped entries; prompt prefill per operation and picker cancel                                          | 7, 8, 10                                           |
| §8 UX_SPEC gains a Settings section                                                                                                                       | 11                                                 |
| §7 Full `pnpm check`                                                                                                                                      | 12                                                 |

Not in this PR (by design): **Edit…** inside the operations prompt and `<selection>.zip` file name for the archive picker (PR 2); duplicate selection, bottom action bar, `EVERY_COPY_SELECTED`, AT-08 (PR 3).
