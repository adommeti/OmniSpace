//! Static dependency review of the AI module (ADR-001 §3, ADR-014 decision 2;
//! PRD FR-1104; SECURITY_AND_PRIVACY.md §4 "enforce in architecture, not only
//! prompt text").
//!
//! **What is load-bearing and what is not.** The guarantee that the analyst
//! cannot mutate the filesystem is a *type* guarantee: `ai::tools::AiToolContext`
//! holds `Arc<dyn QueryService>`, `Arc<dyn ScanRegistry>` and
//! `Arc<dyn DuplicateReadApi>`, and every tool is constructed from it. There is
//! no field on that type through which `operations::OperationManager` — or any
//! other mutating service — is reachable, so a tool that deletes a file cannot
//! be written without first changing the context type, which is a code review
//! nobody can skip.
//!
//! This file is the *tripwire*, not the guarantee. It proves no file under
//! `src/ai/` so much as names `operations`, which catches the first step of a
//! future change long before the type system would have to. It cannot prove
//! unreachability through a trait object, and a reader should not mistake it
//! for a proof that does.
//!
//! It mirrors the frontend precedent at
//! `src/lib/__tests__/no-frontend-secret-persistence.test.ts` (ADR-013
//! decision 4) and the ESLint import boundary at `eslint.config.js:41-52`: this
//! repository already enforces one import boundary mechanically, and until now
//! had no Rust equivalent.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use omnispace_lib::ai::tools::{build_registry, tool_names};
use omnispace_lib::ai::ReadOnlyToolRegistry;

/// Every symbol that would mean the AI module had grown a path to the mutation
/// executor. `operations` alone would be enough; the rest catch a re-export or
/// an alias introduced to work around it.
const FORBIDDEN: &[&str] = &[
    "operations",
    "OperationManager",
    "FileOperationService",
    "FileMutator",
    "OperationPlan",
    "execute_operation",
    "fsops",
    "quarantine",
    "StdMutator",
];

/// The AI module must not see the whole application state either: `AppState`
/// holds `Arc<OperationManager>`, so a tool handed one could reach the executor
/// while never mentioning it by name (ADR-014 decision 2).
const FORBIDDEN_STATE: &str = "AppState";

fn ai_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ai")
}

fn rust_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).expect("read ai dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            found.extend(rust_files(&path));
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            found.push(path);
        }
    }
    found
}

/// Strip `//` comments so the module's own prose about not depending on
/// `operations` does not trip the check it describes. Crude on purpose: a
/// `//` inside a string literal loses the rest of that line, which can only
/// make this test stricter, never laxer.
fn code_only(source: &str) -> String {
    source
        .lines()
        .map(|line| match line.find("//") {
            Some(index) => &line[..index],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn no_file_in_the_ai_module_references_the_mutation_executor() {
    let files = rust_files(&ai_dir());
    assert!(files.len() > 5, "found suspiciously few AI source files");

    for path in files {
        let source = fs::read_to_string(&path).expect("read source");
        let code = code_only(&source);
        let name = path.display();
        for symbol in FORBIDDEN {
            assert!(
                !code.contains(symbol),
                "{name} references `{symbol}`. The AI module is read-only by \
                 construction (ADR-001 §3, ADR-014 decision 2); if this is \
                 deliberate it needs a new ADR and a change to the security \
                 invariants, not a change to this test."
            );
        }
    }
}

#[test]
fn the_tool_layer_is_not_built_from_the_whole_application_state() {
    for path in rust_files(&ai_dir()) {
        let source = fs::read_to_string(&path).expect("read source");
        let code = code_only(&source);
        assert!(
            !code.contains(FORBIDDEN_STATE),
            "{} references `AppState`, which holds Arc<OperationManager>. \
             Tools are constructed from AiToolContext precisely so that the \
             executor is unreachable by type (ADR-014 decision 2).",
            path.display()
        );
    }
}

/// The positive half: the registry holds the eleven documented tools and
/// nothing that could change anything (ARCHITECTURE.md §19, PRD FR-1104).
#[test]
fn the_registry_exposes_the_documented_read_only_tools_and_no_mutation_tool() {
    let registry: ReadOnlyToolRegistry = build_registry(context());
    let mut names = registry.names();
    names.sort_unstable();
    let mut expected = tool_names();
    expected.sort_unstable();
    assert_eq!(names, expected);

    // PRD FR-1104's prohibition list, plus the two IPC surfaces ADR-001 §1 and
    // SECURITY_AND_PRIVACY.md §3 say will never exist.
    for forbidden in [
        "delete_files",
        "delete",
        "recycle",
        "move_files",
        "move",
        "copy_files",
        "copy",
        "rename",
        "archive",
        "zip",
        "run_shell",
        "shell",
        "powershell",
        "execute",
        "exec",
        "set_acl",
        "elevate",
        "execute_sql",
        "sql",
        "query_sql",
    ] {
        assert!(
            registry.get(forbidden).is_none(),
            "the registry answered to `{forbidden}`"
        );
    }
    for name in registry.names() {
        for verb in [
            "delete", "move", "copy", "rename", "archive", "shell", "sql", "write",
        ] {
            assert!(
                !name.contains(verb),
                "registered tool `{name}` contains the prohibited verb `{verb}`"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// A context built the way production builds one, from read handles only.
// ---------------------------------------------------------------------------

use std::sync::Arc;

use omnispace_lib::ai::tools::{AiToolContext, DuplicateReadApi, ScanRegistry};
use omnispace_lib::domain::{DuplicateRunId, ScanId};
use omnispace_lib::duplicates::{DuplicateFileEntry, DuplicateGroupEntry, DuplicateRunSummary};
use omnispace_lib::error::{AppError, AppResult, ErrorCategory};
use omnispace_lib::query::{Page, PageRequest, QueryService, SqliteQueryService};
use omnispace_lib::scan::ScanSummary;

struct NoScans;

impl ScanRegistry for NoScans {
    fn list_scans(&self) -> AppResult<Vec<ScanSummary>> {
        Ok(Vec::new())
    }
    fn scan(&self, _scan_id: &ScanId) -> AppResult<ScanSummary> {
        Err(missing())
    }
}

struct NoDuplicates;

fn missing() -> AppError {
    AppError::new(ErrorCategory::Validation, "NOT_FOUND", "nothing here")
}

impl DuplicateReadApi for NoDuplicates {
    fn list_runs(&self) -> AppResult<Vec<DuplicateRunSummary>> {
        Ok(Vec::new())
    }
    fn run_summary(&self, _run_id: &DuplicateRunId) -> AppResult<DuplicateRunSummary> {
        Err(missing())
    }
    fn groups(
        &self,
        _run_id: &DuplicateRunId,
        _page: PageRequest,
    ) -> AppResult<Page<DuplicateGroupEntry>> {
        Err(missing())
    }
    fn group_files(
        &self,
        _run_id: &DuplicateRunId,
        _group_id: i64,
        _page: PageRequest,
    ) -> AppResult<Page<DuplicateFileEntry>> {
        Err(missing())
    }
}

fn context() -> AiToolContext {
    let dirs = omnispace_lib::db::AppDirs::new(std::env::temp_dir().join("omnispace-ai-isolation"));
    AiToolContext::new(
        Arc::new(SqliteQueryService::new(dirs)) as Arc<dyn QueryService>,
        Arc::new(NoScans) as Arc<dyn ScanRegistry>,
        Arc::new(NoDuplicates) as Arc<dyn DuplicateReadApi>,
        0,
    )
}
