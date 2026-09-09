# Benchmarks

Measured results for the 2,000,001-row synthetic scan fixture (TEST_STRATEGY.md
§5 "Performance assertions", §6 "Query benchmark set").

Read [What these numbers do not cover](#what-these-numbers-do-not-cover) before
quoting anything here. It is the most important section in this document.

---

## What these numbers do not cover

**These are macOS-on-Apple-Silicon numbers against an in-process synthetic
generator. They are not Windows numbers, and they are not filesystem numbers.**

Specifically, nothing below measures:

- **NTFS.** No number here touched an NTFS volume. The fixture is generated in
  memory and streamed straight into SQLite.
- **Win32 enumeration.** `FindFirstFileEx` / `NtQueryDirectoryFile`, the
  directory-handle churn, the reparse-point checks — none of it runs. The
  generator hands the pipeline records that a real scanner would have had to
  work for. On a real scan, enumeration is expected to dominate; here it costs
  effectively nothing.
- **Owner lookup.** The enrichment figure uses `MockOwnerEnricher::passthrough`,
  which returns immediately. The real cost on Windows is
  `GetNamedSecurityInfo` per file plus SID resolution against a domain
  controller, which is not merely larger than what is measured here — it is a
  different kind of cost (network round-trips, not CPU). Treat the enrichment
  number as a **floor on the engine's own overhead**, never as a forecast.
- **Real file I/O on the scan path.** Zero bytes of file content are read while
  building the fixture. Disk shows up only as SQLite writes.
- **SMB / network shares.** Nothing here crosses a network. Latency, SMB round
  trips, and the network-vs-local worker split (`DuplicateResourceConfig`) are
  entirely unmeasured.
- **The WebView2 / React side.** No UI is running. "React initial visible rows"
  from TEST_STRATEGY.md §5 is **not measured** by anything in this document.
- **Cold cache.** Every query figure is a warm-cache steady-state number by
  construction (one warmup run is discarded). First-open-after-boot latency is
  **not measured**.

**The first Windows run has landed.** GitHub Actions run `34284287728`
(`.github/workflows/windows-bench.yml`, commit `7266a21`, dispatched manually
on 2026-09-08) ran `query_bench` on `ghwindows01`; its report is committed as
`docs/bench-baselines/windows-x64.json` and the [Windows environment
block](#environment--windows) below is filled in from it. See [Windows (NTFS)
— first run](#windows-ntfs--first-run) for the numbers.

This narrows exactly one bullet above, and only partway: that run's SQLite
file lived on an NTFS volume, so "NTFS" narrows to "NTFS as a SQLite backing
store" for the indexed query path on that one machine — not a claim about
anything else on this list. Every other bullet stays exactly as unmeasured on
Windows as it was before this run: Win32 enumeration (`FindFirstFileEx` /
`NtQueryDirectoryFile`) never ran; owner lookup is still
`MockOwnerEnricher::passthrough`, so `GetNamedSecurityInfo` and SID resolution
against a domain controller are untouched; the scan path read zero bytes of
real file content; nothing crossed SMB or a network; the WebView2/React side
ran nothing; and every query figure is warm-cache, so cold-cache
first-open latency is still not measured. The Windows CI job (`Windows
build`) compiles the platform-specific code; it does not benchmark it.

**`ghwindows01` has 2 CPUs.** The macOS machine behind every other number on
this page has 18 cores. Do not read a Windows-vs-macOS gap in this document as
an OS effect — most of it is core count and single-machine noise on a
two-core box, not a filesystem or platform difference. Anyone who needs a
number before measuring their own hardware has to go and measure it — do not
extrapolate from this page.

Two further caveats about the shape of the data:

- The fixture's directory fan-out, size distribution and owner skew are the
  generator's model of a file share, not a real one. Query costs are extremely
  sensitive to that shape — a share with 400 extensions instead of 18 changes
  the extension breakdown directly.
- `ANALYZE` runs inside `ScanWriter::finalize`, together with the six secondary
  indexes, the trigram substring index (`nodes_fts`, schema 3) and the
  `directory_stats` rollup. **Every query figure below is
  therefore a post-finalize figure.** A scan that is still running has no
  secondary indexes at all and the planner has no statistics, so it picks
  different plans and is far slower — that is the gap `ADR-003` records (the
  subtree CTE measured at 3.25 s without `idx_nodes_dir_parent` versus 0.047 s
  with it). Do not quote these numbers for a partial scan.

---

## Reproducing

All three 2M benchmarks share one fixture definition — seed, batch size and
cache path all live in `src-tauri/src/fixtures/bench.rs`. Before that they used
three different seeds (2026, 7, 1) and two batch sizes, so their numbers
described three unrelated databases.

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cd src-tauri

# Main benchmark. Builds the fixture on first run (~615 MiB into
# target/fixtures/, git-ignored), reuses it afterwards.
OMNISPACE_BENCH_SAMPLES=20 \
OMNISPACE_BENCH_JSON=/tmp/bench2m.json \
  cargo run --release --example query_bench

# Smaller, faster sanity run (~208k rows).
cargo run --release --example query_bench -- 200000

# The workspace's exact request set against the same database.
cargo test --release --test query_service two_million -- --ignored --nocapture

# 2M records through the bounded pipeline, no SQLite at all.
cargo test --release --test scan_pipeline -- --ignored --nocapture

# Compare two OMNISPACE_BENCH_JSON reports; exits 1 on regression.
cargo run --release --example bench_compare -- baseline.json candidate.json --threshold-pct 20
```

`--release` is not optional. A debug build changes which queries are slowest,
not just how slow they are; the harness prints a loud warning if you forget.

| Variable                  | Default                     | Effect                                              |
| ------------------------- | --------------------------- | --------------------------------------------------- |
| `OMNISPACE_BENCH_DIR`     | `src-tauri/target/fixtures` | Where the ~615 MiB fixture lives                    |
| `OMNISPACE_BENCH_SAMPLES` | `20`                        | Measured runs per query, after one discarded warmup |
| `OMNISPACE_BENCH_JSON`    | unset                       | Write the machine-readable report here              |

To force a rebuild of the fixture, delete `bench-2000001-s2026.db`. The seed is
part of the filename on purpose: changing `BENCH_SEED` now misses the cache
instead of silently reporting new-seed numbers measured against old-seed data.

### Comparing two reports

`bench_compare <baseline.json> <candidate.json> [--threshold-pct N]`
(`src-tauri/examples/bench_compare.rs`, backed by
`omnispace_lib::fixtures::bench_compare`) diffs two `OMNISPACE_BENCH_JSON`
reports' p50s:

- **Refuses to compare** (exit `2`) when `seed`, `batch_size`, `fixture_rows`,
  `os` or `arch` differ, or when either report has `"profile": "debug"` —
  these mean the two runs describe different databases or different kinds of
  builds. `samples_per_measurement`, `cpus` and `rustc` differences are
  printed as notes instead; they do not block the comparison.
- **Direction depends on the unit**: a unit ending in `/s` (`rows/s`,
  `batches/s`, `MiB/s`) is a rate, where a drop past the threshold is a
  regression; everything else (`ms`, `s`, `ms/file`, `MiB`) is a cost, where a
  rise past the threshold is a regression.
- **A measurement with `n == 1` on either side never fails.** These are
  single observations (a fixture build, an RSS reading), not a distribution —
  see [Method](#method) below.
- **A measurement missing from one side is reported, not treated as a
  failure.** `query_bench` only emits the fixture-build measurements when it
  rebuilds the database, so a run that reuses an existing fixture legitimately
  lacks them.
- **Exit codes**: `0` nothing regressed, `1` at least one measurement's p50
  regressed beyond the threshold (default 20%), `2` usage error, a file could
  not be read or parsed, or the two reports are not comparable.

### Method

- **Percentiles are nearest-rank**: the p-th percentile is the sample at 1-based
  rank `ceil(p/100 × N)` of the ascending-sorted runs. It returns a real
  observed run rather than interpolating.
- **p95 at N=20 is the 19th of 20 sorted runs** — the second-slowest run, not a
  converged tail estimate. Raise `OMNISPACE_BENCH_SAMPLES` if the tail is what
  you care about. The two widest p50→p95 gaps below (`extension breakdown
(subdir)`, `search name contains 'report'`) are exactly where that
  imprecision shows.
- **One warmup run per query is discarded**, so the figures are steady-state,
  not first-touch.
- **Memory is process RSS** read from `ps -o rss=`. The crate sets
  `unsafe_code = "deny"`, which applies to examples too, so `task_info` is out
  of reach; on any platform where a trustworthy number cannot be obtained the
  harness reports "not measured" rather than estimating one. RSS includes
  SQLite's in-process page cache and the allocator's retained arenas.

---

## Environment

This page now covers two machines: macOS below, and [Windows](#environment--windows)
further down. Each block is from the run that produced the numbers gathered
under its own heading — the macOS block for `## Results` except where a
subsection says otherwise, the Windows block for [Windows (NTFS) — first
run](#windows-ntfs--first-run). Both blocks are also embedded in their
respective JSON reports.

### Environment — macOS

|            |                                                                         |
| ---------- | ----------------------------------------------------------------------- |
| Machine    | Apple M5 Pro, 18 cores, 48 GiB RAM                                      |
| OS         | macOS 27.0 (build 26A5406e)                                             |
| Arch       | `aarch64`                                                               |
| Toolchain  | `rustc 1.97.1 (8bab26f4f 2026-07-14)`, pinned by `/rust-toolchain.toml` |
| Profile    | `release`                                                               |
| Fixture    | 2,000,001 rows (80,000 directories + 1,920,000 files + root)            |
| Seed       | 2026                                                                    |
| Batch size | 2,000 (the `ScanResourceConfig` shipped default)                        |
| Samples    | 20 per query, one warmup discarded                                      |
| Date       | 2026-08-17                                                              |
| Storage    | Internal Apple NVMe SSD                                                 |

Caveat on the machine: this is a developer laptop, not an idle benchmark rig.
Other builds were running on it during the session. The p95 figures absorb some
of that noise, which is part of why the two widest gaps are as wide as they are.

### Environment — Windows

|            |                                                                                  |
| ---------- | -------------------------------------------------------------------------------- |
| Machine    | Self-hosted runner `ghwindows01`, 2 CPUs (RAM not reported by the harness)       |
| OS         | Windows (exact build not reported by the harness; `os: "windows"` in the JSON)   |
| Arch       | `x86_64`                                                                         |
| Toolchain  | `rustc 1.97.1 (8bab26f4f 2026-07-14)`, pinned by `/rust-toolchain.toml`          |
| Profile    | `release`                                                                        |
| Fixture    | 2,000,001 rows (80,000 directories + 1,920,000 files + root)                     |
| Seed       | 2026                                                                             |
| Batch size | 2,000 (the `ScanResourceConfig` shipped default)                                 |
| Samples    | 20 per query, one warmup discarded                                               |
| Date       | 2026-09-08 (manual dispatch)                                                     |
| Storage    | Not reported by the harness (no storage field is collected on this platform)     |
| CI run     | GitHub Actions run `34284287728`, workflow `.github/workflows/windows-bench.yml` |
| Commit     | `7266a21`                                                                        |

Filled in from `docs/bench-baselines/windows-x64.json`, the artifact of that
run; see [Regression tracking](#regression-tracking). Unlike the macOS row
above, this machine has 2 CPUs, not 18 — keep that in mind before reading
anything below as a Windows-vs-macOS comparison rather than a Windows number
on its own.

---

## Results

Everything below is macOS ([Environment — macOS](#environment--macos)) until
[Windows (NTFS) — first run](#windows-ntfs--first-run) near the end of this
section, which is Windows on its own machine.

### Ingest — writing the fixture

Single build, so `n = 1` and there are no percentiles. These are one
observation each, not distributions.

| Measurement                                                 |  Value | Unit      |
| ----------------------------------------------------------- | -----: | --------- |
| DB write throughput                                         | 43,085 | rows/s    |
| DB batch throughput                                         |   21.6 | batches/s |
| Write wall clock                                            |   46.4 | s         |
| Finalize (6 indexes + `directory_stats` rollup + `ANALYZE`) |   16.2 | s         |
| Resulting DB file size                                      |  615.3 | MiB       |
| Errors recorded                                             |    450 | rows      |

Batch throughput is simply `ceil(rows / 2000) / write_seconds` — 1,001 batches
over 46.4 s. It is a restatement of the row rate at the shipped batch size, not
an independent measurement.

Finalize is ~26% of total ingest time, and it is all index build, rollup and
`ANALYZE` on an already-written table.

### Memory

| Measurement                          | Value | Unit |
| ------------------------------------ | ----: | ---- |
| Process RSS after fixture build      | 425.9 | MiB  |
| Process RSS after the full query set | 426.7 | MiB  |

Against `PRD.md`'s "less than approximately 500 MB application working set for a
2-million-object metadata scan": **425.9 MiB, under the target** — but only for
the part measured here. The PRD's budget is for the whole application; this
process has no WebView2, no UI and no Tauri runtime, all of which the PRD
explicitly says to expect variability from. So this is evidence that the _scan
and query engine_ fits well inside the budget, not evidence that the shipped
application does.

RSS is flat across the query set (+0.8 MiB over 16 query shapes × 21 runs), which
is the actual point: browsing a 2M-row scan does not accumulate memory.

### Query set — p50 / p95 over 20 runs

Sorted slowest first.

| Query                                       | p50 (ms) | p95 (ms) | max (ms) |
| ------------------------------------------- | -------: | -------: | -------: |
| age buckets (root)                          |   408.93 |   412.34 |   412.92 |
| extension breakdown (subdir)                |   368.31 |   891.23 |   919.49 |
| search name contains 'report' (page 1)      |   222.77 |   549.92 |   586.72 |
| owner stale ranking (root)                  |   212.35 |   214.50 |   215.25 |
| search owner + modified<1y sort modified    |   186.05 |   188.48 |   189.52 |
| extension breakdown (root)                  |   122.85 |   123.47 |   124.12 |
| search ext=pdf,size>1MiB + totals           |    77.83 |    81.49 |    81.51 |
| top 100 files (subdir)                      |     5.75 |     6.08 |     6.22 |
| children of root (size desc, 100)           |     2.56 |     2.74 |     2.79 |
| search ext=pdf,size>1MiB sort size (page 1) |     0.29 |     0.41 |     0.48 |
| top 100 files (root)                        |     0.17 |     0.19 |     0.21 |
| children of subdir (name asc, page 3)       |     0.06 |     0.07 |     0.09 |
| scan errors page                            |     0.06 |     0.06 |     0.07 |
| scope summary (subdir)                      |     0.04 |     0.05 |     0.06 |
| scope summary (root)                        |     0.02 |     0.02 |     0.02 |

Reading this:

- **The paged, indexed browse path is effectively free** — every `list_children`,
  `scope_summary`, `largest_files` and error page lands under 6 ms, most under
  1 ms. That is the interactive path, and it is fine.
- **Whole-scan aggregates cost 100–400 ms.** `age buckets`, `owner stale
ranking` and `extension breakdown` each scan a full covering index over ~2M
  rows. They are index scans, not table scans (see the query plans in the
  example's output), but 2M index entries still costs what it costs. These are
  the numbers to watch for regression.
- **Adding `include_totals` is expensive**: the same `ext=pdf,size>1MiB` filter
  costs 0.29 ms for a page and 77.83 ms with the `COUNT`, a ~270× difference.
  The count is the whole cost. This is why the workspace issues one COUNT per
  filter rather than one per page.
- **`extension breakdown (subdir)` is the noisiest measurement here** (p50 368
  ms, p95 891 ms). The subtree variant runs the recursive CTE and then groups,
  and the spread is wide enough that the p50 and the p95 should be treated as
  two different claims. Do not read 891 ms as a stable tail.
- **`search name contains 'report'`** was a `LIKE` scan with no index that
  could serve it — 222 ms p50, and the same wide spread. Since schema 3 it is
  served by a trigram index; see the next section for the paired before/after
  measurement and what it costs at finalize.

### Trigram substring index (2026-08-29, schema 3)

Two runs of the full harness on the same day and machine, the fixture deleted
and rebuilt between them so ingest, finalize and file size are each measured
twice. "Before" is `origin/main` at schema 2; "after" adds `nodes_fts`
(external-content FTS5, `tokenize='trigram'`, `detail='column'`, over `name`
and `display_path`, filled once at finalize). A debug compile overlapped the
"before" run, so its figures for queries the index does not touch are somewhat
inflated (e.g. `extension breakdown (subdir)` 389 ms before, 273 ms after);
none of those queries was slower after, which is all that comparison shows.

| Measurement                                                              |    before |    after |
| ------------------------------------------------------------------------ | --------: | -------: |
| `search name contains 'report'` (page 1) p50                             | 218.14 ms | 94.43 ms |
| `search name contains 'report'` (page 1) p95                             | 219.54 ms | 95.68 ms |
| `search_nodes(... name contains 'report', 250, totals)`, cold single run |     6.0 s | 178.2 ms |
| Finalize (indexes + `nodes_fts` rebuild + rollup + `ANALYZE`)            |    19.6 s |   33.5 s |
| Resulting DB file size                                                   |   615 MiB | 1098 MiB |
| Write wall clock (unchanged path; noise)                                 |    54.3 s |   44.9 s |

Reading this:

- `'report'` is a **poor case for the index, deliberately kept**: it matches
  76,678 of the 2M rows (3.8%). Listing those rowids from `nodes_fts` takes
  6.8 ms; the remaining ~88 ms is 76k primary-key lookups plus the `LIKE`
  re-check and the size sort. A selective term is where the index pays: a
  term matching nothing (`'q4-budget'`, `'zzq'`) goes from 215 ms to 0.2–0.5
  ms (`sqlite3` CLI, same file, warm cache). `path contains 'report'` goes
  from 465 ms to 102 ms.
- **The cost is size.** `nodes_fts` is 480 MiB of the 1098 MiB file (`dbstat`).
  A name-only index measured 117 MiB and 3.4 s to fill; `display_path` is the
  other ~363 MiB and ~10 s, because every row's path repeats its ancestors'
  trigrams. That split is recorded so the `display_path` column can be
  reconsidered with a number rather than an argument.
- Query plan on this fixture: `SEARCH n USING INTEGER PRIMARY KEY (rowid=?)` /
  `LIST SUBQUERY` / `SCAN nodes_fts VIRTUAL TABLE INDEX 0:M2` — the index is
  read once and the candidates come back by rowid.
- Terms under three characters, scans that have not finalized, and schema-2
  databases opened read/write (migrated, but with an empty index until
  finalized again) keep the `LIKE` scan: the numbers in the main table above.

### Owner enrichment

| Measurement                           |   Value | Unit    |
| ------------------------------------- | ------: | ------- |
| Enrichment throughput (mock enricher) | 475,916 | nodes/s |

All 2,000,001 nodes, `OwnerEnrichmentConfig::default()` (4 workers, 2,000-row
pages, 64-row chunks). `MockOwnerEnricher::passthrough` answers every lookup
with `Ok(None)`, so no row is rewritten.

**This is engine overhead only.** It measures paging every node out of SQLite,
fanning paths across workers and draining results. It excludes the
`GetNamedSecurityInfo` call that dominates a real Windows enrichment pass. It
is a floor, and a floor measured on the wrong operating system at that.

### Duplicate hashing — SYNTHETIC, single file

**This is not an end-to-end duplicate run and must not be quoted as one.** The
duplicate engine reads real files, so a 2M-file version is not possible in this
harness. What is measured is `duplicates::hash` over one generated 256 MiB
file.

| Measurement                                     |     p50 |     p95 | Unit    |
| ----------------------------------------------- | ------: | ------: | ------- |
| Content hash (SHA-256, full 256 MiB)            | 1,875.4 | 1,972.0 | MiB/s   |
| Fingerprint (head+tail window, 128 KiB sampled) |    0.08 |    0.09 | ms/file |

Content hash n=10, fingerprint n=20.

What this excludes, and why the exclusions matter more than the number:

- The file is in the OS page cache after the first pass, so these are **CPU**
  hashing rates, not disk rates. Disk throughput is measured by nothing here.
- Per-file `open`/`stat` overhead is amortised across 256 MiB. A real duplicate
  set is mostly small files, where open/stat dominates and this rate is
  irrelevant.
- No worker scheduling, no candidate grouping, no store writes, no network.

The fingerprint figure is the useful one for sizing: at ~0.08 ms per file for
the head+tail window, the stage-B pass over a large candidate set is bounded by
file-open cost, not by hashing.

### Pipeline streaming

Measured by `cargo test --release --test scan_pipeline -- --ignored --nocapture`,
which streams the same 2,000,001-record tree through `run_pipeline` into a
`CountingWriter` — no SQLite involved. See "Pipeline streaming" results in that
test's output.

The assertion that test makes is the memory one: `peak_queue_depth <=
REPORTED_QUEUE_DEPTH_SLACK + 8`, i.e. the bounded channel never exceeds
`queue_capacity_batches × batch_size` records in flight. It deliberately asserts
**no** wall-clock bound — TEST_STRATEGY.md §5 rules out brittle absolute speed
assertions on shared CI — and prints its records/sec for a human instead.

---

### Windows (NTFS) — first run

From `docs/bench-baselines/windows-x64.json` (GitHub Actions run
`34284287728`, commit `7266a21`, `ghwindows01`, 2026-09-08). Same fixture
definition, seed and batch size as the macOS numbers above; **do not read the
two tables side by side as a Windows-vs-macOS comparison** — this runner has 2
CPUs against the Mac's 18, so a gap between them is dominated by core count,
not by NTFS or Windows. Treat this section as a Windows number standing on its
own, not as a delta.

**Ingest.** Single build, so `n = 1` and there are no percentiles, same as the
macOS ingest table.

| Measurement                                                               |    Value | Unit      |
| ------------------------------------------------------------------------- | -------: | --------- |
| DB write throughput                                                       | 2,894.28 | rows/s    |
| DB batch throughput                                                       |     1.45 | batches/s |
| Write wall clock                                                          |   691.02 | s         |
| Finalize (6 indexes + `nodes_fts` + `directory_stats` rollup + `ANALYZE`) |    79.86 | s         |
| Resulting DB file size                                                    | 1,097.86 | MiB       |

The report does not include an error count for this run. Batch throughput is
the same restatement as the macOS table — 1,001 batches (`ceil(2,000,001 /
2,000)`) over 691.02 s. Finalize is ~10% of total ingest time here, against
~26% on the Mac; on a 2-CPU box the write phase itself is far slower (691 s vs
46.4 s), so the same finalize work is a smaller share of a much longer total,
not evidence that finalize itself got cheaper. The file is 1,097.86 MiB, not
615.3 MiB, because this fixture was built after the trigram index (`nodes_fts`,
schema 3) landed — compare it against the "after" column in [Trigram substring
index](#trigram-substring-index-2026-08-29-schema-3), not against the plain
macOS ingest table above.

**Memory.** `rss_available: false` in the report — this platform's harness has
no RSS reading, so there is no Windows memory table. Nothing here says
anything about the shipped application's working set on Windows, in either
direction.

**Query set — p50 / p95 over 20 runs.** Sorted slowest first.

| Query                                       | p50 (ms) | p95 (ms) | max (ms) |
| ------------------------------------------- | -------: | -------: | -------: |
| extension breakdown (subdir)                | 1,142.16 | 1,150.44 | 1,161.55 |
| age buckets (root)                          |   915.30 |   930.69 |   932.20 |
| search owner + modified<1y sort modified    |   550.63 |   579.92 |   586.65 |
| owner stale ranking (root)                  |   416.97 |   420.91 |   421.45 |
| search same + totals                        |   334.77 |   339.56 |   339.74 |
| search name contains 'report' (page 1)      |   308.85 |   310.25 |   312.79 |
| extension breakdown (root)                  |   226.82 |   230.12 |   230.90 |
| top 100 files (subdir)                      |     9.79 |    10.04 |    10.14 |
| children of root (size desc, 100)           |     4.65 |     4.97 |     5.24 |
| search ext=pdf,size>1MiB sort size (page 1) |     0.45 |     0.53 |     0.57 |
| top 100 files (root)                        |     0.34 |     0.38 |     0.44 |
| children of subdir (name asc, page 3)       |     0.24 |     0.30 |     0.31 |
| scope summary (subdir)                      |     0.11 |     0.14 |     0.16 |
| scan errors page                            |     0.08 |     0.11 |     0.11 |
| scope summary (root)                        |     0.04 |     0.06 |     0.09 |

This is the trigram-index query set (schema 3), so `search name contains
'report' (page 1)` is served by `nodes_fts`, not the `LIKE` scan the plain
macOS query table above measures — compare it against the schema-3 "after"
row in the trigram section, not the macOS row of the same name. The relative
ordering is broadly the same shape as the macOS set (whole-scan aggregates
slowest, paged browse queries under a few ms), which is the only thing this
table is evidence for; the absolute numbers are a 2-CPU box and should not be
read as "Windows is Nx slower."

**Owner enrichment (mock).**

| Measurement                           |      Value | Unit    |
| ------------------------------------- | ---------: | ------- |
| Enrichment throughput (mock enricher) | 237,500.53 | nodes/s |

Same caveat as the macOS figure: engine overhead only, `MockOwnerEnricher::
passthrough`, excludes the `GetNamedSecurityInfo` call that dominates a real
Windows enrichment pass. A floor, on the platform it will actually run on —
but still not a forecast.

**Duplicate hashing — SYNTHETIC, single file.**

| Measurement                                     |    p50 |    p95 | Unit    |
| ----------------------------------------------- | -----: | -----: | ------- |
| Content hash (SHA-256, full 256 MiB)            | 933.31 | 949.27 | MiB/s   |
| Fingerprint (head+tail window, 128 KiB sampled) |   0.14 |   0.17 | ms/file |

Content hash n=10, fingerprint n=20. Same synthetic caveats as the macOS
section apply unchanged: one page-cached file, CPU hashing rate rather than a
disk rate, not an end-to-end duplicate run, and the fingerprint figure reads a
head+tail window rather than the whole file.

---

## Regression tracking

Set `OMNISPACE_BENCH_JSON=<path>` and the run writes a machine-readable report:
the environment block plus, per measurement, `p50 / p95 / min / max / mean / n`
and a unit. That is the format a dedicated benchmark job would diff between
commits, as TEST_STRATEGY.md §5 asks for ("Use regression thresholds or
dedicated benchmark jobs").

`omnispace_lib::fixtures::bench_compare` (CLI: `bench_compare`, see
[Comparing two reports](#comparing-two-reports)) diffs two of these reports
and flags any p50 that regressed beyond a threshold — 20% by default, only on
sampled measurements (`n > 1`; a single observation like a fixture build or an
RSS reading is reported, never failed).

`.github/workflows/windows-bench.yml` runs `query_bench` on `ghwindows01` —
manual dispatch, or a weekly cron — uploads `bench-report/windows-x64.json` as
a build artifact, and compares it against `docs/bench-baselines/windows-x64.json`
when that file is committed; otherwise it prints a notice that no baseline
exists yet and succeeds. That runner is shared with the `Windows build` CI job
and the `Windows Release` workflow, and each workflow's concurrency group only
serialises against itself — so a benchmark run overlapping a PR build or a
release bundle shares the CPU with it and its numbers are noisy. Re-dispatch
rather than trust a single red run on a shared runner.

A baseline is now committed: `docs/bench-baselines/windows-x64.json` is
GitHub Actions run `34284287728` at commit `7266a21`, promoted as described
below. It has never yet caught a real regression — every run against it so far
is the run that produced it — so treat a clean comparison as "not yet
contradicted," not as evidence the check works.

**To promote a run to the baseline**: download that run's `bench-report`
artifact, open `windows-x64.json` and sanity-check the environment block
(`profile: "release"`, `fixture_rows: 2000001`, `seed: 2026`, `batch_size:
2000`), commit it to `docs/bench-baselines/windows-x64.json`, and fill in the
[Windows environment block](#environment--windows) above —
all in the same PR.

When comparing two reports, check the environment block first — this is now
what `compare_reports` enforces. A run with a different `seed`, `batch_size`,
`fixture_rows`, `os` or `arch` is refused as not comparable, and a run with
`"profile": "debug"` is refused as not meaningful.

---

## Coverage against TEST_STRATEGY.md §5

| Required metric                | Status                                                                                                                                                                                                                                            |
| ------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| records/sec by storage type    | **Partial.** Two storage types now (local NVMe, and NTFS as a SQLite backing store on a 2-CPU Windows runner), both against the synthetic source. Still no SMB, and the Windows number is one machine's worth, not a storage-type generalization. |
| DB batches/sec                 | Measured — 21.6 batches/s at the shipped batch size.                                                                                                                                                                                              |
| peak bounded-channel occupancy | Measured and _asserted_ by the pipeline test.                                                                                                                                                                                                     |
| memory                         | Measured — process RSS, 425.9 MiB. Excludes WebView2.                                                                                                                                                                                             |
| common query p50/p95           | Measured — 15 query shapes, 20 samples each.                                                                                                                                                                                                      |
| React initial visible rows     | **Not measured.** No UI runs in any benchmark here.                                                                                                                                                                                               |
| duplicate MB/s                 | **Partial and synthetic** — single page-cached file, not an end-to-end run.                                                                                                                                                                       |
| owner enrichment ops/sec       | **Partial** — engine overhead only, mock enricher, no Win32 call.                                                                                                                                                                                 |

---

## References

- `TEST_STRATEGY.md` §5 (performance assertions), §6 (query benchmark set)
- `PRD.md` — ~500 MB working-set target for a 2-million-object metadata scan
- `docs/adr/ADR-003` — index strategy and the query plans these numbers depend on
- `docs/adr/ADR-004` — `ScanResourceConfig` bounds, including the 2,000 batch size
- `docs/adr/ADR-006` — owner enrichment design
- `src-tauri/src/fixtures/bench.rs` — the shared harness (seed, batch size, sampling, reporting)
- `src-tauri/src/fixtures/bench_compare.rs` / `src-tauri/examples/bench_compare.rs` — report comparison
- `.github/workflows/windows-bench.yml` — the Windows benchmark workflow
