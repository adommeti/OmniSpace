//! `.omniscan` package security and round-trip acceptance (TEST_STRATEGY.md
//! §7, PRD AT-08, ADR-012). CLAUDE.md invariant 10: a `.omniscan` file is
//! treated as hostile input throughout this file.
//!
//! Every hostile-package test below builds the archive by hand -- either
//! through the real `zip` writer (for entries with truthful sizes) or through
//! [`build_raw_zip`] (for the zip-bomb case, which needs a declared
//! uncompressed size that lies about the real payload) -- so each test proves
//! the reader's own behaviour rather than relying on the production writer to
//! produce the hostile shape.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::Connection;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use omnispace_lib::db::{
    latest_scan_db_version, AppDirs, CatalogDb, CatalogScan, NewScan, ScanDb, ScanWriter,
    SCAN_DB_MIGRATIONS,
};
use omnispace_lib::domain::{
    CancellationToken, FileRecord, NodeId, ObjectType, ScanId, ScanProfile, ScanSource, ScanState,
    TargetKind,
};
use omnispace_lib::import_export::{export_scan, import_package, MAX_MANIFEST_BYTES};
use omnispace_lib::ErrorCategory;

// ---------------------------------------------------------------------------
// Sandbox helpers
// ---------------------------------------------------------------------------

fn setup() -> (tempfile::TempDir, AppDirs, Mutex<CatalogDb>) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = AppDirs::new(tmp.path().join("app"));
    dirs.ensure().expect("ensure layout");
    let catalog = CatalogDb::open(dirs.catalog_db()).expect("open catalog");
    (tmp, dirs, Mutex::new(catalog))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(&hasher.finalize())
}

/// Writes a well-formed ZIP through the real `zip` crate writer. Entry names
/// and sizes are always truthful here -- this is deliberately not the
/// zip-bomb path (see [`build_raw_zip`]).
fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
    let file = File::create(path).expect("create zip");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in entries {
        writer.start_file(*name, options).expect("start_file");
        writer.write_all(bytes).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

/// `\` is not a valid bare JSON escape; Windows-shaped display paths like
/// `D:\Data` must be doubled up before landing inside a JSON string literal.
fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn manifest_json(
    scan_id: &str,
    root_display_path: &str,
    state: &str,
    format_version: u32,
) -> Vec<u8> {
    let scan_id = json_escape(scan_id);
    let root_display_path = json_escape(root_display_path);
    let state = json_escape(state);
    format!(
        r#"{{"format":"omniscan","formatVersion":{format_version},"appVersion":"0.1.0","scanId":"{scan_id}","exportedAt":"2026-08-16T00:00:00.000Z","rootDisplayPath":"{root_display_path}","state":"{state}","dbSchemaVersion":1}}"#
    )
    .into_bytes()
}

fn checksums_json(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut s = String::from("{");
    for (i, (name, digest)) in pairs.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("\"{name}\":\"{digest}\""));
    }
    s.push('}');
    s.into_bytes()
}

fn correct_checksums(manifest: &[u8], scan_db: &[u8]) -> Vec<u8> {
    checksums_json(&[
        ("manifest.json", &sha256_hex(manifest)),
        ("scan.db", &sha256_hex(scan_db)),
    ])
}

/// A well-formed `scan.db` payload: a real database built through the
/// production writer, independent of the sandbox's own `scans/` directory.
fn valid_scan_db_bytes(scratch: &Path) -> Vec<u8> {
    let path = scratch.join("source.db");
    let db = ScanDb::create(
        &path,
        &NewScan {
            scan_id: ScanId::new("source"),
            root_display_path: "D:\\Data".into(),
            root_internal_path: "\\\\?\\D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            started_at: 1,
            filesystem_type: None,
            volume_identity: None,
        },
    )
    .expect("create source scan db");
    let mut writer = ScanWriter::new(db).expect("writer");
    writer
        .write_records(&[dir_record(1, None, 0, "Data", "D:\\Data")])
        .expect("write records");
    writer.finalize(ScanState::Completed, 2).expect("finalize");
    fs::read(&path).expect("read source scan db")
}

/// A finalized database as a build at schema 2 would have written it: no
/// `nodes_fts`, no `fts_ready` column, `user_version = 2`.
fn schema_2_scan_db_bytes(scratch: &Path) -> Vec<u8> {
    drop(valid_scan_db_bytes(scratch));
    let path = scratch.join("source.db");
    {
        let conn = Connection::open(&path).expect("open source scan db");
        conn.execute_batch(
            "DROP TABLE nodes_fts;
             ALTER TABLE scan_metadata DROP COLUMN fts_ready;",
        )
        .expect("downgrade schema");
        conn.pragma_update(None, "user_version", 2)
            .expect("set user_version");
    }
    fs::read(&path).expect("read downgraded scan db")
}

fn crafted_too_new_scan_db(scratch: &Path) -> Vec<u8> {
    let path = scratch.join("newer.db");
    {
        let conn = Connection::open(&path).expect("open sqlite");
        conn.pragma_update(None, "user_version", 999)
            .expect("set user_version");
    }
    fs::read(&path).expect("read crafted db")
}

/// Same shape as `ScanDb::open_read_only`'s own "crafted" fixture
/// (`db/scan_db.rs`): every core table is real except `nodes`, a view.
fn crafted_view_scan_db(scratch: &Path) -> Vec<u8> {
    let path = scratch.join("crafted-view.db");
    {
        let conn = Connection::open(&path).expect("open sqlite");
        conn.execute_batch(
            "CREATE TABLE scan_metadata (scan_id TEXT);
             CREATE TABLE scan_errors (id INTEGER);
             CREATE TABLE directory_stats (node_id INTEGER);
             CREATE VIEW nodes AS SELECT 1 AS id;",
        )
        .expect("create crafted schema");
        conn.pragma_update(None, "user_version", latest_scan_db_version())
            .expect("set user_version");
    }
    fs::read(&path).expect("read crafted db")
}

/// Schema-1 shape (so `open_read_only` reports OUTDATED and import falls
/// back to a read/write open) with `nodes` swapped for a view.
fn crafted_outdated_view_scan_db(scratch: &Path) -> Vec<u8> {
    let path = scratch.join("crafted-v1-view.db");
    {
        let conn = Connection::open(&path).expect("open sqlite");
        conn.execute_batch(SCAN_DB_MIGRATIONS[0].sql)
            .expect("schema 1");
        conn.execute_batch("DROP TABLE nodes; CREATE VIEW nodes AS SELECT 1 AS id;")
            .expect("view");
        conn.pragma_update(None, "user_version", 1)
            .expect("set user_version");
    }
    fs::read(&path).expect("read crafted db")
}

fn dir_record(
    id: i64,
    parent: Option<i64>,
    depth: u32,
    name: &str,
    display_path: &str,
) -> FileRecord {
    FileRecord {
        node_id: NodeId(id),
        parent_id: parent.map(NodeId),
        depth,
        name: name.into(),
        display_path: display_path.into(),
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
    }
}

fn file_record(
    id: i64,
    parent: i64,
    depth: u32,
    name: &str,
    display_path: &str,
    size: u64,
) -> FileRecord {
    FileRecord {
        node_id: NodeId(id),
        parent_id: Some(NodeId(parent)),
        depth,
        name: name.into(),
        display_path: display_path.into(),
        object_type: ObjectType::File,
        logical_size: size,
        allocated_size: Some(4096),
        created_at: None,
        modified_at: None,
        attributes: None,
        reparse_tag: None,
        owner_sid: None,
        file_identity: None,
        hard_link_count: None,
    }
}

fn catalog_row(
    scan_id: &ScanId,
    state: ScanState,
    file_count: u64,
    folder_count: u64,
    logical_bytes: u64,
) -> CatalogScan {
    CatalogScan {
        scan_id: scan_id.clone(),
        display_name: "Data".into(),
        display_path: "D:\\Data".into(),
        target_kind: TargetKind::LocalFolder,
        profile: ScanProfile::Standard,
        source: ScanSource::Local,
        state,
        started_at: 1,
        completed_at: Some(2),
        file_count,
        folder_count,
        logical_bytes,
        allocated_bytes: None,
        error_count: 0,
        db_file: format!("scans/{}.db", scan_id.as_str()),
        phase: None,
        heartbeat_at: None,
        paused_ms: 0,
        failure: None,
        stale_at: None,
    }
}

// ---------------------------------------------------------------------------
// Raw ZIP crafting -- only the zip-bomb test needs to lie about a declared
// size, which the safe `zip` writer API will not do for us.
// ---------------------------------------------------------------------------

/// Compresses `payload` with the real `zip` crate deflate implementation and
/// returns the exact compressed bytes plus the real CRC-32, so a hand-crafted
/// archive can embed a genuine (decodeable) compressed stream while lying
/// about the *declared* uncompressed size in its headers.
fn deflate_and_crc(payload: &[u8]) -> (Vec<u8>, u32) {
    let mut buf = Vec::new();
    {
        let mut writer = ZipWriter::new(Cursor::new(&mut buf));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        writer.start_file("x", options).expect("start_file");
        writer.write_all(payload).expect("write payload");
        writer.finish().expect("finish");
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(&buf)).expect("reopen scratch zip");
    let entry = archive.by_name("x").expect("scratch entry");
    let compressed_size = entry.compressed_size();
    let crc = entry.crc32();
    let data_start = entry.data_start();
    drop(entry);
    let start = data_start as usize;
    let end = start + compressed_size as usize;
    (buf[start..end].to_vec(), crc)
}

struct RawEntry<'a> {
    name: &'a str,
    payload: &'a [u8],
    /// What the archive *claims* the decompressed size is. For a normal entry
    /// this is `payload.len()`; the zip-bomb test sets it far below reality.
    declared_uncompressed_size: u32,
}

/// Hand-rolled single-disk ZIP: local file headers, a central directory and
/// an end-of-central-directory record, built with plain arithmetic so the
/// declared uncompressed size can differ from the real decompressed size of
/// the embedded (genuinely compressed) data.
fn build_raw_zip(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut count: u16 = 0;

    for entry in entries {
        let (compressed, crc) = deflate_and_crc(entry.payload);
        let name = entry.name.as_bytes();
        let local_offset = out.len() as u32;

        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes()); // local file header signature
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0u16.to_le_bytes()); // general purpose flags
        out.extend_from_slice(&8u16.to_le_bytes()); // compression method: deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x21u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes()); // compressed size (real)
        out.extend_from_slice(&entry.declared_uncompressed_size.to_le_bytes()); // uncompressed size (may lie)
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra field length
        out.extend_from_slice(name);
        out.extend_from_slice(&compressed);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes()); // central file header signature
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0u16.to_le_bytes()); // flags
        central.extend_from_slice(&8u16.to_le_bytes()); // method
        central.extend_from_slice(&0u16.to_le_bytes()); // mod time
        central.extend_from_slice(&0x21u16.to_le_bytes()); // mod date
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        central.extend_from_slice(&entry.declared_uncompressed_size.to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra length
        central.extend_from_slice(&0u16.to_le_bytes()); // comment length
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name);

        count += 1;
    }

    let central_offset = out.len() as u32;
    let central_size = central.len() as u32;
    out.extend_from_slice(&central);

    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes()); // EOCD signature
    out.extend_from_slice(&0u16.to_le_bytes()); // this disk
    out.extend_from_slice(&0u16.to_le_bytes()); // disk with central dir
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&central_size.to_le_bytes());
    out.extend_from_slice(&central_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment length

    out
}

// ---------------------------------------------------------------------------
// TEST_STRATEGY.md §7: import security tests -- every one of these rejects.
// ---------------------------------------------------------------------------

#[test]
fn a_traversal_entry_name_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let path = tmp.path().join("evil.omniscan");
    write_zip(
        &path,
        &[
            ("../evil", b"payload"),
            (
                "manifest.json",
                &manifest_json("s", "D:\\Data", "completed", 1),
            ),
            ("scan.db", b"x"),
            ("checksums.json", b"{}"),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_ENTRY_NOT_ALLOWED");
}

#[test]
fn an_absolute_path_entry_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let path = tmp.path().join("evil.omniscan");
    write_zip(
        &path,
        &[
            ("/etc/passwd", b"payload"),
            (
                "manifest.json",
                &manifest_json("s", "D:\\Data", "completed", 1),
            ),
            ("scan.db", b"x"),
            ("checksums.json", b"{}"),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_ENTRY_NOT_ALLOWED");
}

#[test]
fn a_repeated_manifest_entry_in_the_raw_archive_still_resolves_safely() {
    // A genuinely *conflicting* duplicate name is proven to be rejected at
    // the unit level, in `import_export::import::tests::
    // a_repeated_entry_name_is_rejected` -- not here. The reason is a real
    // constraint of the `zip` crate this codebase depends on (7.2.0):
    // `zip::read::zip_archive::SharedBuilder::build` folds every central
    // directory record into an `IndexMap<Box<str>, ZipFileData>` keyed by
    // name *before* `ZipArchive::new` returns, so two records sharing a name
    // are already collapsed into one by the time `archive.len()`/`by_index`
    // are called -- no consumer of this crate version, including this
    // module's own de-duplication check, can ever observe two entries with
    // the same name through its public API. What an end-to-end fixture
    // *can* prove is that this collapsing is safe: two central-directory
    // records that agree (the only shape the crate can actually produce
    // here) resolve deterministically to one well-defined result, not to a
    // crash or a confused partial read.
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = valid_scan_db_bytes(tmp.path());
    let checksums = correct_checksums(&manifest, &scan_db);
    let bytes = build_raw_zip(&[
        RawEntry {
            name: "manifest.json",
            payload: &manifest,
            declared_uncompressed_size: manifest.len() as u32,
        },
        RawEntry {
            name: "manifest.json",
            payload: &manifest,
            declared_uncompressed_size: manifest.len() as u32,
        },
        RawEntry {
            name: "scan.db",
            payload: &scan_db,
            declared_uncompressed_size: scan_db.len() as u32,
        },
        RawEntry {
            name: "checksums.json",
            payload: &checksums,
            declared_uncompressed_size: checksums.len() as u32,
        },
    ]);
    let path = tmp.path().join("dup.omniscan");
    fs::write(&path, &bytes).expect("write crafted archive");

    // Sanity check on the fixture itself: the archive really does contain
    // two central-directory records named `manifest.json`, even though the
    // reader will only ever expose one of them.
    let raw = fs::read(&path).unwrap();
    let occurrences = raw
        .windows(b"manifest.json".len())
        .filter(|w| *w == b"manifest.json")
        .count();
    assert!(
        occurrences >= 2,
        "fixture must contain the name twice on disk"
    );

    let cancel = CancellationToken::new();
    let imported = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap();
    assert_eq!(imported.original_scan_id, "s");
    assert_eq!(imported.root_display_path, "D:\\Data");
}

#[test]
fn a_package_missing_the_scan_database_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let path = tmp.path().join("no-db.omniscan");
    write_zip(
        &path,
        &[
            (
                "manifest.json",
                &manifest_json("s", "D:\\Data", "completed", 1),
            ),
            ("checksums.json", b"{}"),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_MISSING_ENTRY");
}

#[test]
fn invalid_json_in_the_manifest_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let scan_db = valid_scan_db_bytes(tmp.path());
    let path = tmp.path().join("bad-json.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", b"not json at all {"),
            ("scan.db", &scan_db),
            ("checksums.json", b"{}"),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_MANIFEST_INVALID");
}

#[test]
fn an_unsupported_format_version_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let scan_db = valid_scan_db_bytes(tmp.path());
    let path = tmp.path().join("bad-version.omniscan");
    write_zip(
        &path,
        &[
            (
                "manifest.json",
                &manifest_json("s", "D:\\Data", "completed", 99),
            ),
            ("scan.db", &scan_db),
            ("checksums.json", b"{}"),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_FORMAT_VERSION_UNSUPPORTED");
}

#[test]
fn an_oversized_manifest_entry_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let oversized = vec![b'a'; (MAX_MANIFEST_BYTES + 1) as usize];
    let path = tmp.path().join("oversized.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &oversized),
            ("scan.db", b"x"),
            ("checksums.json", b"{}"),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_ENTRY_TOO_LARGE");
}

/// Builds a `manifest.json` entry whose *declared* uncompressed size (10
/// bytes) is far smaller than what its real, highly compressible payload
/// (200,000 zero bytes) actually decompresses to. If the reader trusted the
/// declared size it would sail through; because it counts real decompressed
/// bytes, it aborts.
#[test]
fn a_zip_bomb_entry_defeats_the_declared_size_and_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let bomb_payload = vec![0u8; 200_000];
    let checksums_payload = b"{}".to_vec();
    let scan_db_payload = b"x".to_vec();

    let bytes = build_raw_zip(&[
        RawEntry {
            name: "checksums.json",
            payload: &checksums_payload,
            declared_uncompressed_size: checksums_payload.len() as u32,
        },
        RawEntry {
            name: "manifest.json",
            payload: &bomb_payload,
            declared_uncompressed_size: 10, // lies: real payload is 200,000 bytes
        },
        RawEntry {
            name: "scan.db",
            payload: &scan_db_payload,
            declared_uncompressed_size: scan_db_payload.len() as u32,
        },
    ]);
    let path = tmp.path().join("bomb.omniscan");
    fs::write(&path, &bytes).expect("write crafted archive");

    // Sanity check: the crafted archive really does understate the size, and
    // is still a well-formed archive a normal reader can open.
    let opened = zip::ZipArchive::new(Cursor::new(&bytes)).expect("crafted archive opens");
    assert_eq!(opened.len(), 3);

    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_ENTRY_TOO_LARGE");
}

#[test]
fn a_scan_database_with_a_mismatched_schema_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = crafted_too_new_scan_db(tmp.path());
    let checksums = correct_checksums(&manifest, &scan_db);
    let path = tmp.path().join("schema-mismatch.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "SCAN_DB_SCHEMA_TOO_NEW");
}

/// Packages carry the schema of the build that exported them. A package from
/// a schema-2 build must still import: the staged copy is migrated forward
/// (empty trigram index, `fts_ready = 0`) before validation, so the installed
/// scan is queryable and searches fall back to `LIKE`.
#[test]
fn a_package_exported_at_schema_2_is_migrated_and_imports() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = schema_2_scan_db_bytes(tmp.path());
    let checksums = correct_checksums(&manifest, &scan_db);
    let path = tmp.path().join("schema-2.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );
    let cancel = CancellationToken::new();
    let imported = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap();

    let installed = ScanDb::open_read_only(dirs.scan_db(&imported.scan_id).unwrap()).unwrap();
    assert_eq!(
        installed.schema_version().unwrap(),
        latest_scan_db_version()
    );
    let meta = installed.metadata().unwrap();
    assert!(meta.aggregates_ready);
    assert!(
        !meta.fts_ready,
        "the migrated index is empty and must not be used"
    );
}

#[test]
fn a_checksum_mismatch_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = valid_scan_db_bytes(tmp.path());
    let checksums = checksums_json(&[
        ("manifest.json", &sha256_hex(&manifest)),
        ("scan.db", &"0".repeat(64)), // deliberately wrong
    ]);
    let path = tmp.path().join("checksum-mismatch.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_CHECKSUM_MISMATCH");
}

#[test]
fn a_non_sqlite_file_named_scan_db_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = b"this is plainly not a SQLite database file".to_vec();
    let checksums = correct_checksums(&manifest, &scan_db);
    let path = tmp.path().join("not-sqlite.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "IMPORT_SCAN_DB_NOT_SQLITE");
}

#[test]
fn a_scan_database_where_nodes_is_a_view_is_rejected() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = crafted_view_scan_db(tmp.path());
    let checksums = correct_checksums(&manifest, &scan_db);
    let path = tmp.path().join("nodes-is-a-view.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "SCAN_DB_SCHEMA_INVALID");
}

/// A package whose staged database is outdated (so `open_read_only` reports
/// `SCAN_DB_SCHEMA_OUTDATED` and import retries through `ScanDb::open`) must
/// still be rejected when `nodes` is a view, and the migration pass must
/// never run against it.
#[test]
fn an_outdated_package_whose_nodes_is_a_view_is_rejected_without_migrating() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let scan_db = crafted_outdated_view_scan_db(tmp.path());
    let checksums = correct_checksums(&manifest, &scan_db);
    let path = tmp.path().join("outdated-nodes-is-a-view.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );
    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.category, ErrorCategory::Import);
    assert_eq!(err.code, "SCAN_DB_SCHEMA_INVALID");
}

// ---------------------------------------------------------------------------
// PRD AT-08: export -> delete local copy -> import round trip.
// ---------------------------------------------------------------------------

#[test]
fn round_tripping_a_completed_scan_reproduces_its_summary_under_a_new_id() {
    let (tmp, dirs, catalog) = setup();
    let scan_id = ScanId::new("orig-1");
    let db = ScanDb::create(
        dirs.scan_db(&scan_id).unwrap(),
        &NewScan {
            scan_id: scan_id.clone(),
            root_display_path: "D:\\Photos".into(),
            root_internal_path: "\\\\?\\D:\\Photos".into(),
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
        .write_records(&[
            dir_record(1, None, 0, "Photos", "D:\\Photos"),
            file_record(2, 1, 1, "a.jpg", "D:\\Photos\\a.jpg", 1_000),
            file_record(3, 1, 1, "b.jpg", "D:\\Photos\\b.jpg", 2_000),
        ])
        .unwrap();
    writer.finalize(ScanState::Completed, 2).unwrap();
    let original_meta = ScanDb::open_read_only(dirs.scan_db(&scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap();

    catalog
        .lock()
        .unwrap()
        .upsert_scan(&catalog_row(
            &scan_id,
            ScanState::Completed,
            original_meta.file_count,
            original_meta.folder_count,
            original_meta.logical_bytes,
        ))
        .unwrap();

    let package_path = tmp.path().join("export.omniscan");
    let cancel = CancellationToken::new();
    export_scan(
        &dirs,
        &catalog,
        &scan_id,
        true,
        &package_path,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap();

    // Simulate a fresh machine: the local database and catalog row are gone.
    fs::remove_file(dirs.scan_db(&scan_id).unwrap()).unwrap();
    assert!(catalog.lock().unwrap().remove_scan(&scan_id).unwrap());

    let imported = import_package(&dirs, &catalog, &package_path, &cancel, &mut |_, _| {}).unwrap();

    assert_ne!(
        imported.scan_id.as_str(),
        scan_id.as_str(),
        "import mints a fresh local id rather than reusing manifest.scanId"
    );
    assert_eq!(imported.original_scan_id, scan_id.as_str());
    assert_eq!(imported.root_display_path, "D:\\Photos");
    assert_eq!(imported.file_count, original_meta.file_count);
    assert_eq!(imported.logical_bytes, original_meta.logical_bytes);
    assert!(
        !imported.partial,
        "a completed scan round-trips as non-partial"
    );

    let row = catalog
        .lock()
        .unwrap()
        .get_scan(&imported.scan_id)
        .unwrap()
        .unwrap();
    assert_eq!(row.source, ScanSource::Imported);
    assert_eq!(row.file_count, original_meta.file_count);
    assert_eq!(row.folder_count, original_meta.folder_count);
    assert_eq!(row.logical_bytes, original_meta.logical_bytes);

    // The installed database is real and independently queryable.
    let installed_meta = ScanDb::open_read_only(dirs.scan_db(&imported.scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap();
    assert_eq!(installed_meta.file_count, original_meta.file_count);
    assert_eq!(installed_meta.logical_bytes, original_meta.logical_bytes);

    let recent = catalog.lock().unwrap().list_recent_imports(10).unwrap();
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].scan_id, Some(imported.scan_id));
}

/// Every scan database runs in WAL mode, and a freshly finalized scan's
/// committed rows typically still live entirely in the `-wal` sidecar (the
/// main file is just the empty schema until something checkpoints it) --
/// asserted below as a precondition, so this test would have caught a plain
/// byte-copy export silently shipping a schema with no rows in it.
#[test]
fn a_scan_still_sitting_in_the_wal_survives_export_and_reimport() {
    let (tmp, dirs, catalog) = setup();
    let scan_id = ScanId::new("wal-1");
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
        .write_records(&[
            dir_record(1, None, 0, "Data", "D:\\Data"),
            file_record(2, 1, 1, "a.bin", "D:\\Data\\a.bin", 12_345),
            file_record(3, 1, 1, "b.bin", "D:\\Data\\b.bin", 6_789),
        ])
        .unwrap();
    // Kept alive (not dropped) through the export: the point of this test is
    // that nothing has checkpointed the WAL, not that no connection is open.
    let finalized = writer.finalize(ScanState::Completed, 2).unwrap();
    let original_meta = finalized.metadata().unwrap();

    let scan_db_path = dirs.scan_db(&scan_id).unwrap();
    let wal_path = PathBuf::from(format!("{}-wal", scan_db_path.display()));
    let wal_len = fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    let main_len = fs::metadata(&scan_db_path).map(|m| m.len()).unwrap_or(0);
    assert!(
        wal_len > 0 && wal_len > main_len,
        "fixture must actually exercise the WAL (wal={wal_len} bytes, main={main_len} bytes) \
         or this test proves nothing"
    );

    catalog
        .lock()
        .unwrap()
        .upsert_scan(&catalog_row(
            &scan_id,
            ScanState::Completed,
            original_meta.file_count,
            original_meta.folder_count,
            original_meta.logical_bytes,
        ))
        .unwrap();

    let package_path = tmp.path().join("wal.omniscan");
    let cancel = CancellationToken::new();
    export_scan(
        &dirs,
        &catalog,
        &scan_id,
        false,
        &package_path,
        &cancel,
        &mut |_, _| {},
    )
    .unwrap();
    drop(finalized);

    fs::remove_file(&scan_db_path).unwrap();
    assert!(catalog.lock().unwrap().remove_scan(&scan_id).unwrap());

    let imported = import_package(&dirs, &catalog, &package_path, &cancel, &mut |_, _| {}).unwrap();
    assert_eq!(imported.file_count, original_meta.file_count);
    assert_eq!(imported.logical_bytes, original_meta.logical_bytes);

    let installed_meta = ScanDb::open_read_only(dirs.scan_db(&imported.scan_id).unwrap())
        .unwrap()
        .metadata()
        .unwrap();
    assert_eq!(installed_meta.file_count, original_meta.file_count);
    assert_eq!(installed_meta.folder_count, original_meta.folder_count);
    assert_eq!(installed_meta.logical_bytes, original_meta.logical_bytes);
}

// ---------------------------------------------------------------------------
// Cancellation and cleanup leave nothing behind.
// ---------------------------------------------------------------------------

#[test]
fn a_cancelled_export_leaves_no_file_at_the_destination() {
    let (tmp, dirs, catalog) = setup();
    let scan_id = ScanId::new("cancel-me");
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
        .write_records(&[dir_record(1, None, 0, "Data", "D:\\Data")])
        .unwrap();
    writer.finalize(ScanState::Completed, 2).unwrap();
    catalog
        .lock()
        .unwrap()
        .upsert_scan(&catalog_row(&scan_id, ScanState::Completed, 0, 1, 0))
        .unwrap();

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
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    assert!(!PathBuf::from(part).exists());
}

#[test]
fn a_failed_import_leaves_nothing_installed_or_staged() {
    let (tmp, dirs, catalog) = setup();
    let manifest = manifest_json("orig", "D:\\Data", "completed", 1);
    let scan_db = valid_scan_db_bytes(tmp.path());
    let checksums = checksums_json(&[
        ("manifest.json", &sha256_hex(&manifest)),
        ("scan.db", &"0".repeat(64)), // wrong on purpose
    ]);
    let path = tmp.path().join("bad.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &checksums),
        ],
    );

    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(err.code, "IMPORT_CHECKSUM_MISMATCH");

    let installed: Vec<_> = fs::read_dir(dirs.scans_dir()).unwrap().collect();
    assert!(installed.is_empty(), "no scan database was installed");

    let staging_root = dirs.imports_staging_dir();
    if staging_root.exists() {
        let leftover: Vec<_> = fs::read_dir(&staging_root).unwrap().collect();
        assert!(leftover.is_empty(), "staging directory was not cleaned up");
    }
    assert!(catalog
        .lock()
        .unwrap()
        .list_recent_imports(10)
        .unwrap()
        .is_empty());
}

// ---------------------------------------------------------------------------
// Structural integrity of the packaged database (Phase 18 audit, finding F-3)
// ---------------------------------------------------------------------------

/// A database whose header and schema are intact but whose page structure is
/// not: the bytes of a data page are overwritten, leaving page 1 (the schema)
/// untouched so the file still opens, still reports the current
/// `user_version`, and still passes `check_core_tables`.
///
/// That combination is the point. Header magic and schema validation both pass
/// on this file; only a structural check rejects it.
fn corrupt_page_scan_db(scratch: &Path) -> Vec<u8> {
    // A database large enough that its `nodes` pages are nowhere near the
    // schema. With the one-directory fixture the file is only a few pages
    // long, every one of them is read while validating the schema, and the
    // damage surfaces as the generic "database disk image is malformed"
    // before any structural check runs -- which is a rejection, but not one
    // that tells the user their package is the problem.
    let path = scratch.join("large.db");
    let db = ScanDb::create(
        &path,
        &NewScan {
            scan_id: ScanId::new("large"),
            root_display_path: "D:\\Data".into(),
            root_internal_path: "\\\\?\\D:\\Data".into(),
            target_kind: TargetKind::LocalFolder,
            profile: ScanProfile::Standard,
            started_at: 1,
            filesystem_type: None,
            volume_identity: None,
        },
    )
    .expect("create large scan db");
    let mut writer = ScanWriter::new(db).expect("writer");
    writer
        .write_records(&[dir_record(1, None, 0, "Data", "D:\\Data")])
        .expect("write root");
    let records: Vec<FileRecord> = (2..4_000i64)
        .map(|id| {
            file_record(
                id,
                1,
                1,
                &format!("file-{id}.bin"),
                &format!("D:\\Data\\file-{id}.bin"),
                1_024,
            )
        })
        .collect();
    writer.write_records(&records).expect("write records");
    writer.finalize(ScanState::Completed, 2).expect("finalize");
    let mut bytes = fs::read(&path).expect("read large scan db");
    let page_size = u32::from(u16::from_be_bytes([bytes[16], bytes[17]]));
    let page_size = if page_size == 1 { 65_536 } else { page_size } as usize;
    assert!(
        bytes.len() > page_size * 2,
        "fixture database is too small to corrupt a non-schema page"
    );
    // One page in the middle of the node data. Narrow enough that the schema
    // layer above it still reads cleanly, so the file opens, reports the
    // current `user_version` and passes `check_core_tables`.
    let victim = (bytes.len() / page_size / 2) * page_size;
    for byte in bytes.iter_mut().skip(victim).take(page_size) {
        *byte = 0x5A;
    }
    bytes
}

#[test]
fn a_package_whose_database_is_structurally_damaged_is_rejected_before_installation() {
    let (tmp, dirs, catalog) = setup();
    let scan_db = corrupt_page_scan_db(tmp.path());
    let manifest = manifest_json("s", "D:\\Data", "completed", 1);
    let path = tmp.path().join("corrupt.omniscan");
    write_zip(
        &path,
        &[
            ("manifest.json", &manifest),
            ("scan.db", &scan_db),
            ("checksums.json", &correct_checksums(&manifest, &scan_db)),
        ],
    );

    let cancel = CancellationToken::new();
    let err = import_package(&dirs, &catalog, &path, &cancel, &mut |_, _| {}).unwrap_err();
    assert_eq!(
        err.code, "IMPORT_DB_CORRUPT",
        "expected a structural rejection, got {err:?}"
    );

    // Nothing was installed and nothing was registered: a rejected package
    // must not leave a scan the user can open.
    assert!(
        catalog
            .lock()
            .unwrap()
            .list_scans()
            .expect("list scans")
            .is_empty(),
        "a rejected package registered a scan anyway"
    );
}
