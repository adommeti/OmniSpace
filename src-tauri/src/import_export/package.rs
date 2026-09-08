//! `.omniscan` export writer (ARCHITECTURE.md §18, ADR-012).
//!
//! Writes a ZIP with exactly `manifest.json`, `scan.db`, `checksums.json` and
//! (optionally) `summary.json`. Never writes to the final destination
//! directly: bytes land in a sibling `<destination>.part` and only a
//! successful `finish()` earns the `fs::rename` onto `destination`. A
//! [`PartFile`] guard removes the partial file on every other exit path
//! (error, cancellation, panic unwind), the same shape as
//! `operations/archive.rs`'s `ArchiveBuilder`.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use rusqlite::params;
use serde::Serialize;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::db::{latest_scan_db_version, AppDirs, CatalogDb, ScanDb};
use crate::domain::{CancellationToken, ScanId};
use crate::error::{AppError, AppResult, ErrorCategory};
use crate::scan::time::{iso8601_utc, now_ms};

use super::{hex_encode, OmniscanManifest, FORMAT_NAME, FORMAT_VERSION};

const READ_BUFFER: usize = 256 * 1024;

/// Lightweight aggregate preview written to the optional `summary.json`
/// entry, so a UI can show scan counts without opening `scan.db`.
/// ARCHITECTURE.md §18 marks this entry optional and gives it no schema; this
/// mirrors the counters already carried on `ScanMetadata`/`CatalogScan`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ExportSummary {
    file_count: u64,
    folder_count: u64,
    logical_bytes: u64,
    allocated_bytes: u64,
    allocated_unknown_count: u64,
    error_count: u64,
    aggregates_ready: bool,
}

/// Removes `path` on drop unless [`PartFile::disarm`] was called. Mirrors the
/// `finished` flag + `Drop` shape of `operations/archive.rs::ArchiveBuilder`.
struct PartFile {
    path: PathBuf,
    armed: bool,
}

impl PartFile {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Removes `path` on drop, unconditionally. Used for the `VACUUM INTO`
/// scratch copy, which is never the export's final output -- only its bytes,
/// streamed into the archive, matter.
struct ScratchFile(PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Write `scan_id` out as a `.omniscan` package at `destination`. Returns the
/// number of bytes the finished package occupies on disk.
///
/// Exporting an in-progress/partial scan is allowed (ADR-012 "Known gaps");
/// the manifest's `state` field labels it truthfully rather than pretending
/// completion is a precondition.
///
/// The catalog mutex is locked only for the existence check above -- never
/// across the `VACUUM INTO` + SHA-256 + deflate stream that follows, so a
/// scan heartbeat or another catalog read is never blocked by an in-flight
/// export.
pub fn export_scan(
    dirs: &AppDirs,
    catalog: &Mutex<CatalogDb>,
    scan_id: &ScanId,
    include_summary: bool,
    destination: &Path,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(u64, u64),
) -> AppResult<u64> {
    {
        let catalog = catalog.lock().unwrap_or_else(PoisonError::into_inner);
        catalog.get_scan(scan_id)?.ok_or_else(|| {
            AppError::validation("SCAN_NOT_FOUND", "No scan with this id is catalogued")
        })?;
    }

    let scan_db_path = dirs.scan_db(scan_id)?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| AppError::from(e).with_path(parent.to_string_lossy().into_owned()))?;
    }
    // `VACUUM INTO`, not a byte copy: every scan database runs in WAL mode
    // (`scan_db.rs`'s `apply_pragmas`), so rows the writer has committed but
    // not yet checkpointed live only in the `-wal` sidecar. A plain copy of
    // `scan.db` alone can silently miss them -- worst right after a scan
    // finishes, and worse still for the in-progress exports this function
    // deliberately allows. `VACUUM INTO` opens the source read-only, reads a
    // single consistent snapshot (WAL content included, per SQLite's normal
    // reader semantics) and writes one compacted, self-contained file, which
    // also proves the source is valid and quiescent before anything is
    // streamed. The path it writes to comes entirely from `destination`,
    // never from any package-supplied string.
    let mut vacuum_name = destination.as_os_str().to_owned();
    vacuum_name.push(".vacuum.tmp");
    let vacuum_path = PathBuf::from(vacuum_name);
    if vacuum_path.exists() {
        fs::remove_file(&vacuum_path)
            .map_err(|e| AppError::from(e).with_path(vacuum_path.to_string_lossy().into_owned()))?;
    }
    // Armed *before* `VACUUM INTO` runs, not after it returns. The vacuum is
    // the one call here that materialises a full copy of the scan database, so
    // it is also the call most likely to fail on a full volume -- and a guard
    // armed afterwards never runs on that path, leaving a scan-sized scratch
    // file behind on the disk that just ran out of room. Arming first costs
    // nothing when the vacuum succeeds and cleans up when it does not.
    let _vacuum_guard = ScratchFile(vacuum_path.clone());
    let meta = {
        let ro = ScanDb::open_read_only(&scan_db_path)?;
        let vacuum_dest = vacuum_path.to_string_lossy().into_owned();
        // `VACUUM INTO` takes its destination as a general SQL expression,
        // so it is bound as a parameter rather than interpolated. This path
        // is built entirely from `destination` (the caller, never the
        // webview, supplies it) -- but assert there is nothing in it that
        // would matter to SQL even if a future caller had to interpolate it.
        debug_assert!(
            !vacuum_dest.contains('\''),
            "export destination must never contain a quote"
        );
        ro.connection()
            .execute("VACUUM INTO ?1", params![vacuum_dest])
            .map_err(AppError::from)?;
        ro.metadata()?
    };
    let scan_db_len = fs::metadata(&vacuum_path)
        .map_err(|e| AppError::from(e).with_path(vacuum_path.to_string_lossy().into_owned()))?
        .len();

    let manifest = OmniscanManifest {
        format: FORMAT_NAME.to_string(),
        format_version: FORMAT_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        scan_id: scan_id.as_str().to_string(),
        exported_at: iso8601_utc(now_ms()),
        root_display_path: meta.root_display_path.clone(),
        state: crate::db::codec::enum_to_text(&meta.state)?,
        db_schema_version: u32::try_from(latest_scan_db_version()).unwrap_or(u32::MAX),
    };
    let manifest_bytes = serde_json::to_vec(&manifest)
        .map_err(|e| AppError::internal("MANIFEST_ENCODE", e.to_string()))?;

    let summary_bytes = if include_summary {
        let summary = ExportSummary {
            file_count: meta.file_count,
            folder_count: meta.folder_count,
            logical_bytes: meta.logical_bytes,
            allocated_bytes: meta.allocated_bytes,
            allocated_unknown_count: meta.allocated_unknown_count,
            error_count: meta.error_count,
            aggregates_ready: meta.aggregates_ready,
        };
        Some(
            serde_json::to_vec(&summary)
                .map_err(|e| AppError::internal("SUMMARY_ENCODE", e.to_string()))?,
        )
    } else {
        None
    };

    let mut part_name = destination.as_os_str().to_owned();
    part_name.push(".part");
    let part_path = PathBuf::from(part_name);

    let file = File::create(&part_path)
        .map_err(|e| AppError::from(e).with_path(part_path.to_string_lossy().into_owned()))?;
    let mut part_guard = PartFile::new(part_path.clone());
    let mut writer = ZipWriter::new(BufWriter::new(file));

    let mut checksums: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();

    write_entry(&mut writer, "manifest.json", &manifest_bytes)?;
    checksums.insert("manifest.json".to_string(), sha256_hex(&manifest_bytes));

    if let Some(bytes) = &summary_bytes {
        write_entry(&mut writer, "summary.json", bytes)?;
        checksums.insert("summary.json".to_string(), sha256_hex(bytes));
    }

    let total = scan_db_len
        + manifest_bytes.len() as u64
        + summary_bytes.as_ref().map(Vec::len).unwrap_or(0) as u64;
    let scan_db_hash = stream_scan_db(
        &mut writer,
        &vacuum_path,
        scan_db_len,
        total,
        cancel,
        on_progress,
    )?;
    checksums.insert("scan.db".to_string(), scan_db_hash);

    // `checksums.json` covers every other entry; it never covers itself.
    let checksums_bytes = serde_json::to_vec(&checksums)
        .map_err(|e| AppError::internal("CHECKSUMS_ENCODE", e.to_string()))?;
    write_entry(&mut writer, "checksums.json", &checksums_bytes)?;

    let inner = writer.finish().map_err(zip_failure)?;
    let mut file = inner.into_inner().map_err(|e| {
        AppError::new(
            ErrorCategory::Filesystem,
            "EXPORT_FLUSH_FAILED",
            e.to_string(),
        )
    })?;
    file.flush()
        .map_err(|e| AppError::from(e).with_path(part_path.to_string_lossy().into_owned()))?;
    drop(file);

    let written = fs::metadata(&part_path)
        .map_err(|e| AppError::from(e).with_path(part_path.to_string_lossy().into_owned()))?
        .len();
    fs::rename(&part_path, destination)
        .map_err(|e| AppError::from(e).with_path(destination.to_string_lossy().into_owned()))?;
    part_guard.disarm();

    Ok(written)
}

fn write_entry<W: Write + std::io::Seek>(
    writer: &mut ZipWriter<W>,
    name: &str,
    bytes: &[u8],
) -> AppResult<()> {
    let options = file_options(bytes.len() as u64);
    writer.start_file(name, options).map_err(zip_failure)?;
    writer.write_all(bytes).map_err(AppError::from)?;
    Ok(())
}

/// Stream `scan.db`'s bytes into the archive, hashing as it goes. Runs the
/// only sizeable copy loop in the export, so it is the only place cancellation
/// and progress matter.
fn stream_scan_db<W: Write + std::io::Seek>(
    writer: &mut ZipWriter<W>,
    scan_db_path: &Path,
    scan_db_len: u64,
    total: u64,
    cancel: &CancellationToken,
    on_progress: &mut dyn FnMut(u64, u64),
) -> AppResult<String> {
    let options = file_options(scan_db_len);
    writer.start_file("scan.db", options).map_err(zip_failure)?;

    let mut input = File::open(scan_db_path)
        .map_err(|e| AppError::from(e).with_path(scan_db_path.to_string_lossy().into_owned()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; READ_BUFFER];
    let mut written = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(AppError::from(e)),
        };
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n]).map_err(AppError::from)?;
        written += n as u64;
        on_progress(written, total);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(&hasher.finalize())
}

fn file_options(len: u64) -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        // 4 GiB entries need the ZIP64 fields.
        .large_file(len >= u32::MAX as u64)
}

fn zip_failure(err: zip::result::ZipError) -> AppError {
    if let zip::result::ZipError::Io(io) = &err {
        return AppError::from(std::io::Error::new(io.kind(), io.to_string()));
    }
    AppError::new(
        ErrorCategory::Filesystem,
        "EXPORT_ZIP_FAILURE",
        err.to_string(),
    )
}

fn cancelled() -> AppError {
    AppError::new(
        ErrorCategory::Operation,
        "EXPORT_CANCELLED",
        "Export cancelled",
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::db::{CatalogScan, NewScan, ScanWriter};
    use crate::domain::{
        FileRecord, NodeId, ObjectType, ScanProfile, ScanSource, ScanState, TargetKind,
    };

    fn build_scan(
        dirs: &AppDirs,
        catalog: &Mutex<CatalogDb>,
        id: &str,
        state: ScanState,
    ) -> ScanId {
        let scan_id = ScanId::new(id);
        let db = ScanDb::create(
            dirs.scan_db(&scan_id).unwrap(),
            &NewScan {
                scan_id: scan_id.clone(),
                root_display_path: "D:\\Data".into(),
                root_internal_path: "\\\\?\\D:\\Data".into(),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Standard,
                started_at: 1,
                filesystem_type: None,
                volume_identity: None,
            },
        )
        .unwrap();
        let mut writer = ScanWriter::new(db).unwrap();
        writer
            .write_records(&[FileRecord {
                node_id: NodeId(1),
                parent_id: None,
                depth: 0,
                name: "Data".into(),
                display_path: "D:\\Data".into(),
                object_type: ObjectType::Directory,
                logical_size: 0,
                allocated_size: None,
                created_at: None,
                modified_at: None,
                attributes: None,
                reparse_tag: None,
                owner_sid: None,
                file_identity: None,
                hard_link_count: None,
            }])
            .unwrap();
        writer.finalize(state, 2).unwrap();

        catalog
            .lock()
            .unwrap()
            .upsert_scan(&CatalogScan {
                scan_id: scan_id.clone(),
                display_name: "Data".into(),
                display_path: "D:\\Data".into(),
                target_kind: TargetKind::LocalFolder,
                profile: ScanProfile::Standard,
                source: ScanSource::Local,
                state,
                started_at: 1,
                completed_at: Some(2),
                file_count: 1,
                folder_count: 1,
                logical_bytes: 0,
                allocated_bytes: None,
                error_count: 0,
                db_file: format!("scans/{id}.db"),
                phase: None,
                heartbeat_at: None,
                paused_ms: 0,
                failure: None,
                stale_at: None,
            })
            .unwrap();
        scan_id
    }

    #[test]
    fn exports_a_valid_package_with_matching_checksums() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("app"));
        dirs.ensure().unwrap();
        let catalog = Mutex::new(CatalogDb::open_in_memory().unwrap());
        let scan_id = build_scan(&dirs, &catalog, "scan-1", ScanState::Completed);

        let dest = tmp.path().join("out.omniscan");
        let cancel = CancellationToken::new();
        let mut calls = Vec::new();
        let written = export_scan(
            &dirs,
            &catalog,
            &scan_id,
            true,
            &dest,
            &cancel,
            &mut |p, t| {
                calls.push((p, t));
            },
        )
        .unwrap();

        assert!(dest.exists());
        assert!(!dest.with_extension("omniscan.part").exists());
        assert_eq!(fs::metadata(&dest).unwrap().len(), written);
        assert!(!calls.is_empty());

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["checksums.json", "manifest.json", "scan.db", "summary.json"]
        );

        let mut manifest_raw = String::new();
        archive
            .by_name("manifest.json")
            .unwrap()
            .read_to_string(&mut manifest_raw)
            .unwrap();
        let manifest: OmniscanManifest = serde_json::from_str(&manifest_raw).unwrap();
        assert_eq!(manifest.format, FORMAT_NAME);
        assert_eq!(manifest.format_version, FORMAT_VERSION);
        assert_eq!(manifest.root_display_path, "D:\\Data");
        assert_eq!(manifest.state, "completed");

        let mut checksums_raw = String::new();
        archive
            .by_name("checksums.json")
            .unwrap()
            .read_to_string(&mut checksums_raw)
            .unwrap();
        let checksums: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&checksums_raw).unwrap();
        assert!(!checksums.contains_key("checksums.json"));

        let mut scan_db_bytes = Vec::new();
        archive
            .by_name("scan.db")
            .unwrap()
            .read_to_end(&mut scan_db_bytes)
            .unwrap();
        let mut hasher = Sha256::new();
        hasher.update(&scan_db_bytes);
        assert_eq!(checksums["scan.db"], hex_encode(&hasher.finalize()));
    }

    #[test]
    fn exporting_a_partial_scan_is_allowed_and_labelled_truthfully() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("app"));
        dirs.ensure().unwrap();
        let catalog = Mutex::new(CatalogDb::open_in_memory().unwrap());
        let scan_id = build_scan(&dirs, &catalog, "scan-2", ScanState::Cancelled);

        let dest = tmp.path().join("partial.omniscan");
        let cancel = CancellationToken::new();
        export_scan(
            &dirs,
            &catalog,
            &scan_id,
            false,
            &dest,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap();

        let file = File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().to_string())
            .collect();
        assert!(!names.contains(&"summary.json".to_string()));
        let mut manifest_raw = String::new();
        archive
            .by_name("manifest.json")
            .unwrap()
            .read_to_string(&mut manifest_raw)
            .unwrap();
        let manifest: OmniscanManifest = serde_json::from_str(&manifest_raw).unwrap();
        assert_eq!(manifest.state, "cancelled");
    }

    #[test]
    fn a_cancelled_export_leaves_no_file_behind() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("app"));
        dirs.ensure().unwrap();
        let catalog = Mutex::new(CatalogDb::open_in_memory().unwrap());
        let scan_id = build_scan(&dirs, &catalog, "scan-3", ScanState::Completed);

        let dest = tmp.path().join("cancelled.omniscan");
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = export_scan(
            &dirs,
            &catalog,
            &scan_id,
            false,
            &dest,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err.code, "EXPORT_CANCELLED");
        assert!(!dest.exists());
        let mut part_name = dest.as_os_str().to_owned();
        part_name.push(".part");
        assert!(!PathBuf::from(part_name).exists());
    }

    #[test]
    fn exporting_an_uncatalogued_scan_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = AppDirs::new(tmp.path().join("app"));
        dirs.ensure().unwrap();
        let catalog = Mutex::new(CatalogDb::open_in_memory().unwrap());
        let dest = tmp.path().join("missing.omniscan");
        let cancel = CancellationToken::new();
        let err = export_scan(
            &dirs,
            &catalog,
            &ScanId::new("nope"),
            false,
            &dest,
            &cancel,
            &mut |_, _| {},
        )
        .unwrap_err();
        assert_eq!(err.code, "SCAN_NOT_FOUND");
    }
}
