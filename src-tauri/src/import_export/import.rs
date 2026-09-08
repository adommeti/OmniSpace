//! `.omniscan` hostile-input reader/validator/installer (ARCHITECTURE.md §18,
//! ADR-012, CLAUDE.md invariant 10: a `.omniscan` file is malicious input).
//!
//! Order of operations matters and is enforced top to bottom: reject by
//! compressed size before opening the archive; enumerate and allowlist every
//! entry by its *raw* stored name before extracting anything; extract through
//! a capped reader that counts real decompressed bytes (never the archive's
//! own declared size) into a private staging directory; verify checksums;
//! validate the staged database; only then mint a new local id and install.
//! The staging directory is removed on every exit path via [`StagingDir`]'s
//! `Drop` impl.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use sha2::{Digest, Sha256};
use zip::ZipArchive;

use crate::db::{AppDirs, CatalogDb, CatalogScan, ScanDb};
use crate::domain::{CancellationToken, ScanId, ScanSource, ScanState};
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::scan::api::default_display_name;
use crate::scan::summary::allocated_available;
use crate::scan::time::now_ms;

use super::limits::{
    MAX_ARCHIVE_ENTRIES, MAX_CHECKSUMS_BYTES, MAX_COMPRESSED_PACKAGE_BYTES, MAX_MANIFEST_BYTES,
    MAX_SUMMARY_BYTES, MAX_TOTAL_UNCOMPRESSED_BYTES,
};
use super::{hex_encode, is_allowed_entry, OmniscanManifest, FORMAT_NAME, FORMAT_VERSION};

const READ_CHUNK: usize = 64 * 1024;
const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

/// What a successful import produced. The Tauri command layer maps this into
/// the `ImportOutcome` DTO (Phase 11 contract).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedScan {
    /// Freshly minted local id. Never the package's own `manifest.scanId`
    /// (ADR-012 decision 3): that value is attacker-controlled and may
    /// already be in use on this machine.
    pub scan_id: ScanId,
    pub display_name: String,
    pub source_package: String,
    /// Provenance only; never used to build a filesystem path.
    pub original_scan_id: String,
    pub exported_at: String,
    pub root_display_path: String,
    pub file_count: u64,
    pub logical_bytes: u64,
    /// True unless the manifest recorded a fully completed scan.
    pub partial: bool,
}

/// Removes the whole staging subdirectory on drop, success or failure alike.
struct StagingDir(PathBuf);

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn import_package(
    dirs: &AppDirs,
    catalog: &Mutex<CatalogDb>,
    source: &Path,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(u64, u64),
) -> AppResult<ImportedScan> {
    // 1. Reject by compressed size before the archive is even opened.
    let compressed_len = fs::metadata(source)
        .map_err(|e| AppError::from(e).with_path(source.to_string_lossy().into_owned()))?
        .len();
    if compressed_len > MAX_COMPRESSED_PACKAGE_BYTES {
        return Err(AppError::import(
            "IMPORT_PACKAGE_TOO_LARGE",
            "This package is larger than OmniSpace will import",
        ));
    }

    let file = File::open(source)
        .map_err(|e| AppError::from(e).with_path(source.to_string_lossy().into_owned()))?;
    let mut archive = ZipArchive::new(BufReader::new(file)).map_err(zip_read_failure)?;

    // 2. Enumerate every entry by its RAW stored name and allowlist it before
    // extracting a single byte.
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(AppError::import(
            "IMPORT_TOO_MANY_ENTRIES",
            "This package has more entries than OmniSpace will import",
        ));
    }
    let mut shapes = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(zip_read_failure)?;
        // `.name()` is the raw entry name as stored in the archive -- never a
        // sanitised or normalised one. Allowlisting anything else would let a
        // hostile name slip past under a friendlier alias.
        shapes.push(EntryShape {
            name: entry.name().to_string(),
            is_dir: entry.is_dir(),
            is_symlink: entry.is_symlink(),
        });
    }
    let seen = validate_entries(&shapes)?;
    for required in ["manifest.json", "scan.db", "checksums.json"] {
        if !seen.contains(required) {
            return Err(AppError::import(
                "IMPORT_MISSING_ENTRY",
                format!("This package is missing {required}"),
            ));
        }
    }

    // 4. Extract into a private, uniquely-named staging directory. Always
    // cleaned up, whatever happens next.
    let staging_dir = dirs.imports_staging_dir().join(staging_token());
    fs::create_dir_all(&staging_dir)
        .map_err(|e| AppError::from(e).with_path(staging_dir.to_string_lossy().into_owned()))?;
    let _staging_guard = StagingDir(staging_dir.clone());

    // 3. Extract each entry through a reader capped at that entry's ceiling,
    // counting bytes as they decompress and aborting the moment the running
    // total exceeds the cap. This never calls `entry.size()` -- the central
    // directory's declared uncompressed size is not trusted -- so it is
    // simultaneously the zip-bomb defence and the uncompressed-size cap.
    let mut ordered: Vec<String> = seen.iter().cloned().collect();
    ordered.sort();
    let mut extracted: HashMap<String, String> = HashMap::new();
    let mut total_uncompressed = 0u64;
    for name in &ordered {
        let per_entry_cap = per_entry_cap(name);
        let remaining_budget = MAX_TOTAL_UNCOMPRESSED_BYTES.saturating_sub(total_uncompressed);
        let effective_cap = per_entry_cap.min(remaining_budget);
        let mut entry = archive.by_name(name).map_err(zip_read_failure)?;
        let dest = staging_dir.join(name);
        let (written, digest) = extract_capped(&mut entry, &dest, effective_cap, cancel)?;
        total_uncompressed = total_uncompressed.saturating_add(written);
        extracted.insert(name.clone(), digest);
        on_progress(total_uncompressed, MAX_TOTAL_UNCOMPRESSED_BYTES);
    }

    // 5. Parse and validate the manifest. Every field is untrusted content.
    let manifest_path = staging_dir.join("manifest.json");
    let manifest_bytes = fs::read(&manifest_path)
        .map_err(|e| AppError::from(e).with_path(manifest_path.to_string_lossy().into_owned()))?;
    let manifest: OmniscanManifest = serde_json::from_slice(&manifest_bytes).map_err(|e| {
        AppError::import(
            "IMPORT_MANIFEST_INVALID",
            "This package's manifest is not valid JSON",
        )
        .with_details(e.to_string())
    })?;
    if manifest.format != FORMAT_NAME {
        return Err(AppError::import(
            "IMPORT_FORMAT_UNRECOGNISED",
            "This is not an OmniSpace scan package",
        ));
    }
    if manifest.format_version != FORMAT_VERSION {
        return Err(AppError::import(
            "IMPORT_FORMAT_VERSION_UNSUPPORTED",
            format!(
                "This build supports package format version {FORMAT_VERSION}, not {}",
                manifest.format_version
            ),
        ));
    }
    if manifest.scan_id.trim().is_empty()
        || manifest.root_display_path.trim().is_empty()
        || manifest.exported_at.trim().is_empty()
        || manifest.state.trim().is_empty()
    {
        return Err(AppError::import(
            "IMPORT_MANIFEST_INCOMPLETE",
            "This package's manifest is missing required fields",
        ));
    }

    // 6. Verify every checksum against the bytes actually extracted.
    let checksums_path = staging_dir.join("checksums.json");
    let checksums_bytes = fs::read(&checksums_path)
        .map_err(|e| AppError::from(e).with_path(checksums_path.to_string_lossy().into_owned()))?;
    let declared: BTreeMap<String, String> =
        serde_json::from_slice(&checksums_bytes).map_err(|e| {
            AppError::import(
                "IMPORT_CHECKSUMS_INVALID",
                "This package's checksum manifest is not valid JSON",
            )
            .with_details(e.to_string())
        })?;
    for (name, actual_digest) in &extracted {
        if name == "checksums.json" {
            continue; // checksums.json never covers itself.
        }
        let matches = declared
            .get(name)
            .is_some_and(|expected| expected.eq_ignore_ascii_case(actual_digest));
        if !matches {
            return Err(AppError::import(
                "IMPORT_CHECKSUM_MISMATCH",
                "This package failed checksum verification and may be corrupt or tampered with",
            )
            .with_details(name.clone()));
        }
    }

    // 7. Validate the database: header magic first (fails fast on a
    // non-database file), then structural integrity, then full schema
    // validation on the staged copy.
    let scan_db_staged = staging_dir.join("scan.db");
    check_sqlite_header(&scan_db_staged)?;
    let staged = open_staged_at_current_schema(&scan_db_staged)?;
    check_structural_integrity(staged.connection(), &scan_db_staged)?;
    let staged_meta = staged.metadata().map_err(to_import_error)?;
    drop(staged);

    // 8. Mint a NEW local id. `manifest.scanId` is provenance only.
    let new_scan_id = mint_scan_id(dirs)?;

    // 9. Install atomically.
    let install_path = dirs.scan_db(&new_scan_id)?;
    if let Some(parent) = install_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| AppError::from(e).with_path(parent.to_string_lossy().into_owned()))?;
    }
    install_file(&scan_db_staged, &install_path)?;

    // 10. Register in the catalog and record the package in `recent_imports`.
    // This is the only point at which this function touches the catalog, and
    // it locks it only for these two calls: a hostile package is validated
    // and installed entirely before the app-wide catalog mutex is ever taken.
    let display_name = default_display_name(&manifest.root_display_path);
    let partial = !matches!(
        staged_meta.state,
        ScanState::Completed | ScanState::CompletedWithErrors
    );
    let mut row = CatalogScan {
        scan_id: new_scan_id.clone(),
        display_name: display_name.clone(),
        display_path: manifest.root_display_path.clone(),
        target_kind: staged_meta.target_kind,
        profile: staged_meta.profile,
        source: ScanSource::Imported,
        state: staged_meta.state,
        started_at: staged_meta.started_at,
        completed_at: staged_meta.completed_at,
        file_count: 0,
        folder_count: 0,
        logical_bytes: 0,
        allocated_bytes: None,
        error_count: 0,
        db_file: format!("scans/{}.db", new_scan_id.as_str()),
        phase: None,
        heartbeat_at: None,
        paused_ms: 0,
        failure: None,
        stale_at: None,
    };
    row.apply_metadata(&staged_meta, allocated_available(&staged_meta));
    {
        let catalog = catalog.lock().unwrap_or_else(PoisonError::into_inner);
        catalog.upsert_scan(&row)?;
        catalog.insert_recent_import(&source.to_string_lossy(), Some(&new_scan_id), now_ms())?;
    }

    Ok(ImportedScan {
        scan_id: new_scan_id,
        display_name,
        source_package: source.to_string_lossy().into_owned(),
        original_scan_id: manifest.scan_id,
        exported_at: manifest.exported_at,
        root_display_path: manifest.root_display_path,
        file_count: staged_meta.file_count,
        logical_bytes: staged_meta.logical_bytes,
        partial,
    })
}

/// Everything [`validate_entries`] needs to know about one archive entry,
/// without needing the archive (or the borrow it holds) itself.
struct EntryShape {
    name: String,
    is_dir: bool,
    is_symlink: bool,
}

/// Allowlists, type-checks and de-duplicates every entry before a byte of any
/// of them is extracted. Returns the set of distinct, allowed names seen.
///
/// Pulled out of [`import_package`] specifically so the duplicate-name rule
/// (TEST_STRATEGY.md §7 "duplicate manifest") can be exercised directly: the
/// `zip` crate's own central-directory parser keys its file table by name
/// (`zip::read::zip_archive::SharedBuilder::build` inserts into an
/// `IndexMap<Box<str>, ZipFileData>`), so two central-directory records that
/// share a name are already collapsed into one entry before `ZipArchive::len`
/// or `by_index` ever return control to this module -- a real archive built
/// through *this* crate version cannot present a true duplicate here no
/// matter what this function does. This check is defence in depth against a
/// different producer (or a future crate upgrade) that does not collapse
/// them, and its unit test below constructs the collision directly since an
/// end-to-end archive fixture cannot force the crate to surface one.
fn validate_entries(entries: &[EntryShape]) -> AppResult<HashSet<String>> {
    let mut seen = HashSet::new();
    for entry in entries {
        if !is_allowed_entry(&entry.name) {
            return Err(AppError::import(
                "IMPORT_ENTRY_NOT_ALLOWED",
                "This package contains an entry OmniSpace does not recognise",
            )
            .with_details(entry.name.clone()));
        }
        if entry.is_dir {
            return Err(AppError::import(
                "IMPORT_ENTRY_IS_DIRECTORY",
                "This package contains a directory entry, which is not allowed",
            )
            .with_details(entry.name.clone()));
        }
        if entry.is_symlink {
            return Err(AppError::import(
                "IMPORT_ENTRY_IS_SYMLINK",
                "This package contains a symlink entry, which is not allowed",
            )
            .with_details(entry.name.clone()));
        }
        if !seen.insert(entry.name.clone()) {
            return Err(AppError::import(
                "IMPORT_DUPLICATE_ENTRY",
                "This package lists the same entry more than once",
            )
            .with_details(entry.name.clone()));
        }
    }
    Ok(seen)
}

fn per_entry_cap(name: &str) -> u64 {
    match name {
        "manifest.json" => MAX_MANIFEST_BYTES,
        "checksums.json" => MAX_CHECKSUMS_BYTES,
        "summary.json" => MAX_SUMMARY_BYTES,
        // `scan.db` has no entry-specific ceiling beyond the total budget.
        _ => MAX_TOTAL_UNCOMPRESSED_BYTES,
    }
}

/// Stream `reader` to `dest`, hashing as it goes, aborting the instant more
/// than `cap` decompressed bytes have been seen. `cap` is enforced against
/// bytes actually read, never against any size the archive claims.
fn extract_capped<R: Read>(
    reader: &mut R,
    dest: &Path,
    cap: u64,
    cancel: &CancellationToken,
) -> AppResult<(u64, String)> {
    let mut out = File::create(dest)
        .map_err(|e| AppError::from(e).with_path(dest.to_string_lossy().into_owned()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; READ_CHUNK];
    let mut total = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(AppError::new(
                ErrorCategory::Operation,
                "IMPORT_CANCELLED",
                "Import cancelled",
            ));
        }
        let n = reader.read(&mut buf).map_err(|e| {
            AppError::import(
                "IMPORT_ENTRY_UNREADABLE",
                "Could not read an entry in this package",
            )
            .with_details(e.to_string())
        })?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > cap {
            return Err(AppError::import(
                "IMPORT_ENTRY_TOO_LARGE",
                "An entry in this package decompresses to more data than OmniSpace will accept",
            ));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| AppError::from(e).with_path(dest.to_string_lossy().into_owned()))?;
    }
    out.flush()
        .map_err(|e| AppError::from(e).with_path(dest.to_string_lossy().into_owned()))?;
    Ok((total, hex_encode(&hasher.finalize())))
}

fn check_sqlite_header(path: &Path) -> AppResult<()> {
    let mut file = File::open(path)
        .map_err(|e| AppError::from(e).with_path(path.to_string_lossy().into_owned()))?;
    let mut header = [0u8; 16];
    let n = file
        .read(&mut header)
        .map_err(|e| AppError::from(e).with_path(path.to_string_lossy().into_owned()))?;
    if n < header.len() || &header != SQLITE_HEADER {
        return Err(AppError::import(
            "IMPORT_SCAN_DB_NOT_SQLITE",
            "This package's scan database is not a SQLite file",
        ));
    }
    Ok(())
}

/// Open the staged database read-only, migrating it first when it carries an
/// older (but recognised) schema.
///
/// A package holds the schema of the build that exported it, and
/// `open_read_only` never migrates, so without this step every package from a
/// build before the current schema would be refused with
/// `SCAN_DB_SCHEMA_OUTDATED`. Only that one refusal is retried: a file that
/// is too new, has no schema, or defines core tables as views still fails
/// with its own code, and the migration runs on the staged copy only.
/// `ScanDb::open` checks the core tables before its migration pass, so a
/// crafted schema never reaches a migration statement.
fn open_staged_at_current_schema(path: &Path) -> AppResult<ScanDb> {
    match ScanDb::open_read_only(path) {
        Err(err) if err.code == "SCAN_DB_SCHEMA_OUTDATED" => {
            drop(ScanDb::open(path).map_err(to_import_error)?);
            ScanDb::open_read_only(path).map_err(to_import_error)
        }
        other => other.map_err(to_import_error),
    }
}

/// Recategorise a `ScanDb::open_read_only` failure as an import refusal
/// (ADR-012 decision 5) while keeping its code, message, details and path.
/// Reject a staged database whose page structure is damaged, before anything
/// installs it or queries it.
///
/// Header magic proves the first sixteen bytes; it proves nothing about the
/// b-trees behind them. A package assembled by hand -- or one that a bad
/// transfer truncated -- can carry a well-formed header over pages that point
/// at each other in a loop or off the end of the file, and SQLite discovers
/// that lazily, mid-query, long after the import reported success. The user
/// then has a scan in their list that errors every time they open it and no
/// obvious way to connect it back to the file they imported.
///
/// `quick_check` is the bounded form: it verifies page structure and index
/// consistency without the full `integrity_check` row scan, so the cost stays
/// proportional to a check rather than to a second import. The first row it
/// returns is `ok` for a sound database and a description of the damage
/// otherwise.
fn check_structural_integrity(conn: &rusqlite::Connection, path: &Path) -> AppResult<()> {
    let verdict: String = conn
        .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
        .map_err(|e| {
            AppError::validation(
                "IMPORT_DB_UNREADABLE",
                "The scan database in this package could not be checked",
            )
            .with_details(e.to_string())
            .with_path(path.to_string_lossy().into_owned())
        })?;
    if verdict != "ok" {
        return Err(AppError::validation(
            "IMPORT_DB_CORRUPT",
            "The scan database in this package is damaged and was not imported",
        )
        .with_details(verdict)
        .with_path(path.to_string_lossy().into_owned()));
    }
    Ok(())
}

fn to_import_error(err: AppError) -> AppError {
    AppError {
        category: ErrorCategory::Import,
        ..err
    }
}

/// `rename`, falling back to copy + remove across a volume boundary (mirrors
/// `operations/fsops.rs`'s move-to pattern).
fn install_file(src: &Path, dst: &Path) -> AppResult<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            fs::copy(src, dst)
                .map_err(|e| AppError::from(e).with_path(dst.to_string_lossy().into_owned()))?;
            fs::remove_file(src)
                .map_err(|e| AppError::from(e).with_path(src.to_string_lossy().into_owned()))?;
            Ok(())
        }
        Err(err) => Err(AppError::from(err).with_path(dst.to_string_lossy().into_owned())),
    }
}

fn is_cross_device(err: &std::io::Error) -> bool {
    // EXDEV on Unix, ERROR_NOT_SAME_DEVICE on Windows.
    matches!(err.raw_os_error(), Some(18) if cfg!(unix))
        || matches!(err.raw_os_error(), Some(17) if cfg!(windows))
}

fn zip_read_failure(err: zip::result::ZipError) -> AppError {
    AppError::import(
        "IMPORT_PACKAGE_UNREADABLE",
        "This package could not be read",
    )
    .with_details(err.to_string())
}

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

fn staging_token() -> String {
    let n = STAGING_COUNTER.fetch_add(1, Ordering::SeqCst);
    format!("{:x}-{:04x}", now_ms(), n & 0xffff)
}

static SCAN_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh local id, never `manifest.scanId` (ADR-012 decision 3: that value
/// is attacker-controlled and may already be in use). Retries on the
/// vanishingly unlikely chance the generated id collides with an existing
/// scan database.
fn mint_scan_id(dirs: &AppDirs) -> AppResult<ScanId> {
    for _ in 0..1000 {
        let n = SCAN_ID_COUNTER.fetch_add(1, Ordering::SeqCst);
        let candidate = ScanId::new(format!("import-{:x}-{:03x}", now_ms(), n & 0xfff));
        let path = dirs.scan_db(&candidate)?;
        if !path.exists() {
            return Ok(candidate);
        }
    }
    Err(AppError::internal(
        "IMPORT_ID_EXHAUSTED",
        "Could not mint a unique scan id",
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn shape(name: &str) -> EntryShape {
        EntryShape {
            name: name.to_string(),
            is_dir: false,
            is_symlink: false,
        }
    }

    #[test]
    fn a_repeated_entry_name_is_rejected() {
        let entries = [
            shape("manifest.json"),
            shape("scan.db"),
            shape("manifest.json"),
        ];
        let err = validate_entries(&entries).unwrap_err();
        assert_eq!(err.category, ErrorCategory::Import);
        assert_eq!(err.code, "IMPORT_DUPLICATE_ENTRY");
    }

    #[test]
    fn a_disallowed_name_is_rejected_before_duplicates_are_even_considered() {
        let entries = [shape("../evil"), shape("../evil")];
        let err = validate_entries(&entries).unwrap_err();
        assert_eq!(err.code, "IMPORT_ENTRY_NOT_ALLOWED");
    }

    #[test]
    fn a_directory_or_symlink_entry_is_rejected() {
        let mut dir = shape("manifest.json");
        dir.is_dir = true;
        assert_eq!(
            validate_entries(&[dir]).unwrap_err().code,
            "IMPORT_ENTRY_IS_DIRECTORY"
        );

        let mut link = shape("manifest.json");
        link.is_symlink = true;
        assert_eq!(
            validate_entries(&[link]).unwrap_err().code,
            "IMPORT_ENTRY_IS_SYMLINK"
        );
    }

    #[test]
    fn distinct_allowed_entries_all_pass() {
        let entries = [
            shape("manifest.json"),
            shape("scan.db"),
            shape("checksums.json"),
        ];
        let seen = validate_entries(&entries).unwrap();
        assert_eq!(seen.len(), 3);
    }

    #[test]
    fn per_entry_caps_match_the_limits_table() {
        assert_eq!(per_entry_cap("manifest.json"), MAX_MANIFEST_BYTES);
        assert_eq!(per_entry_cap("checksums.json"), MAX_CHECKSUMS_BYTES);
        assert_eq!(per_entry_cap("summary.json"), MAX_SUMMARY_BYTES);
        assert_eq!(per_entry_cap("scan.db"), MAX_TOTAL_UNCOMPRESSED_BYTES);
    }

    #[test]
    fn cross_device_detection_matches_the_current_platform() {
        let other = std::io::Error::from_raw_os_error(9999);
        assert!(!is_cross_device(&other));
    }

    #[test]
    fn staging_dir_removes_its_contents_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("staging-x");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("leftover.txt"), b"x").unwrap();
        {
            let _guard = StagingDir(dir.clone());
        }
        assert!(!dir.exists());
    }

    #[test]
    fn to_import_error_recategorises_without_losing_detail() {
        let original = AppError::database("SCAN_DB_SCHEMA_INVALID", "bad schema")
            .with_details("nodes is a view")
            .with_path("scan.db");
        let mapped = to_import_error(original);
        assert_eq!(mapped.category, ErrorCategory::Import);
        assert_eq!(mapped.code, "SCAN_DB_SCHEMA_INVALID");
        assert_eq!(mapped.details.as_deref(), Some("nodes is a view"));
        assert_eq!(mapped.path.as_deref(), Some("scan.db"));
    }
}
