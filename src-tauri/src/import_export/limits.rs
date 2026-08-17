//! Ceilings enforced on `.omniscan` packages (ADR-012 decision 4).
//!
//! PRD.md and SECURITY_AND_PRIVACY.md require a cap, a zip-bomb defence and a
//! duplicate-entry rejection, but give no figures — these are the project's
//! own numbers. They are only meaningful because [`super::import`] enforces
//! them by counting bytes as each entry is decompressed, never by trusting
//! the archive's own central directory (that check is simultaneously the
//! zip-bomb defence and the uncompressed-size cap).

/// Entries permitted in one package. [`super::ALLOWED_ENTRIES`] only names 4;
/// the margin exists so a bloated archive fails as "too many entries" rather
/// than a confusing per-name rejection.
pub const MAX_ARCHIVE_ENTRIES: usize = 16;

/// Ceiling on the package file itself, checked from filesystem metadata
/// before the archive is even opened. Above any plausible real export, below
/// `u32` cliffs.
pub const MAX_COMPRESSED_PACKAGE_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB

/// Ceiling on the sum of every entry's *decompressed* bytes, counted as they
/// stream out. A multi-million-node scan database is plausibly several GiB.
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024 * 1024; // 32 GiB

/// `manifest.json` is a small, fixed-shape document.
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024; // 64 KiB

/// `checksums.json` is a small, fixed-shape document: one hex digest per
/// allowlisted entry.
pub const MAX_CHECKSUMS_BYTES: u64 = 64 * 1024; // 64 KiB

/// `summary.json` carries bounded aggregate data, not raw scan rows.
pub const MAX_SUMMARY_BYTES: u64 = 4 * 1024 * 1024; // 4 MiB

// A duplicate archive entry name has no numeric ceiling: any repeat of a
// name already seen while enumerating the archive is rejected outright
// (TEST_STRATEGY.md §7 "duplicate manifest"). See `import::enumerate_entries`.
