# OmniSpace AI — Test Strategy

## 1. Quality bar

No phase is complete because it "looks right". It is complete when:

- static checks pass;
- unit tests pass;
- relevant integration tests pass;
- acceptance behavior is demonstrated;
- Windows-only claims are verified on Windows.

## 2. Test layers

### Frontend unit/component

- Vitest;
- Testing Library;
- accessibility assertions;
- responsive component behavior where testable.

### Rust unit

- path normalization;
- age buckets;
- aggregation;
- duplicate candidate grouping;
- archive/import validation;
- operation-plan validation;
- AI tool limits.

### Database integration

Create temp scan DB:

- migrations;
- batch insert;
- rollups;
- filter/sort/paging;
- two-million-row synthetic fixture query benchmarks where practical.

### Tauri integration

Use Tauri mock runtime for commands/services that do not require native WebView/Win32 behavior.

### Windows integration

Required for:

- real enumeration;
- long paths;
- UNC;
- owner SID;
- reparse points;
- hard links;
- allocated size;
- Shell operations;
- UAC/elevation (manual script: docs/manual-tests/uac-elevation.md; runner
  fixture assertion: src-tauri/helper/tests/uac_fixture.rs);
- WebView2;
- installer.

## 3. File-tree fixture generator

Create a deterministic test-tree generator capable of:

- nested directories;
- configurable file count;
- known file sizes;
- zero-byte files;
- Unicode;
- very long paths;
- same-size nonduplicates;
- exact duplicates;
- permission denied fixture where permitted;
- hard links on NTFS;
- symlink/junction fixtures;
- sparse/compressed files where supported.

Manifest generated with expected counts/totals.

## 4. Scale fixtures

- Tiny: <1k objects for normal tests.
- Medium: 100k.
- Large: 2,000,000 metadata rows generated directly into DB for UI/query testing.
- Filesystem performance test: as large as CI environment reasonably supports; do not create 2M physical files in every CI run.

## 5. Performance assertions

Measure:

- records/sec by storage type;
- DB batches/sec;
- peak bounded-channel occupancy;
- memory;
- common query p50/p95;
- React initial visible rows;
- duplicate MB/s;
- owner enrichment ops/sec.

Do not write brittle absolute speed assertions on shared CI. Use regression thresholds or dedicated benchmark jobs.

## 6. Query benchmark set

On 2M-row DB:

- children of folder;
- top 100 files;
- extension breakdown;
- age bucket;
- owner stale ranking;
- filtered file search;
- directory summary.

Capture `EXPLAIN QUERY PLAN` during tuning.

## 7. Import security tests

- `../evil`;
- absolute path;
- duplicate manifest;
- missing DB;
- invalid JSON;
- unsupported version;
- oversized entry;
- zip bomb pattern;
- DB schema mismatch;
- checksum mismatch.

## 8. File-operation tests

Use temp sandbox, never developer home directories.

Test:

- copy;
- move;
- rename;
- archive;
- recycle where automatable;
- quarantine;
- permanent delete;
- collision;
- locked file;
- changed mtime;
- replaced file;
- partial batch failure.

## 9. AI tests

Use fake provider:

- deterministic tool-call responses;
- no internet dependency;
- verify read-only tools only;
- user prompt asks deletion -> no mutation tool exists;
- filename contains prompt injection -> treated as data;
- incomplete scan -> answer includes partial context.

Live Synthetic tests are opt-in smoke tests with a secret in CI, never required for normal PR validation.

## 10. Definition of done for each vibe-coding phase

Claude must report:

1. files changed;
2. architecture decisions;
3. commands run;
4. test results;
5. remaining known gaps;
6. Windows-only validation still required.

A phase with failing tests is not done.
