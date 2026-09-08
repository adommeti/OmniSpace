# ADR-005: Windows native enumerator behind the `Scanner` seam

- Status: accepted (Windows validation pending)
- Date: 2026-08-15
- Phase: 05 (Windows native local and UNC scanner)

## Context

Phase 04 delivered the orchestrator and bounded pipeline against a mock
scanner. Production needs real enumeration of `C:\`, mapped drives and
`\\server\share` with long paths, Unicode names, per-path Win32 errors,
reparse awareness and responsive cancellation (PRD FR-300, ARCHITECTURE.md
§5/§14). Development happens largely on macOS, where Win32 does not exist,
yet the walker's correctness (batching, error preservation, cancellation,
exclusions, reparse policy, cycle guards) is the bulk of the risk.

## Decision

1. **Win32 through the `windows` crate, `FindFirstFileExW` family.**
   Enumeration uses `FindFirstFileExW(FindExInfoBasic, FIND_FIRST_EX_LARGE_FETCH)`
   / `FindNextFileW` / `FindClose`; the scan root is stat'ed with
   `GetFileAttributesExW`; link targets (opt-in follow policies only) resolve
   via `CreateFileW(FILE_FLAG_BACKUP_SEMANTICS)` + `GetFinalPathNameByHandleW`.
   `WIN32_FIND_DATAW` already carries attributes, logical size, timestamps
   and the reparse tag (`dwReserved0`), so no per-file handle is opened —
   one syscall per directory batch, not per file. Signatures were checked
   against the crate sources (0.62.2) and Microsoft Learn. No PowerShell,
   no `dir`, no `std::fs::read_dir` (which hides the reparse tag and error
   codes).

2. **`unsafe` confined to one file.** The crate lint changes from
   `forbid(unsafe_code)` to `deny(unsafe_code)`; only
   `src/scan/windows/win32.rs` opts in with `#![allow(unsafe_code)]` (ADR-006
   adds `win32_owner.rs` for the advapi32 owner/SID calls). Every
   `unsafe` block has a `SAFETY:` comment; handles are RAII (`FindClose` /
   `CloseHandle` on drop) and the find handle is marked `Send` (kernel
   handles have no thread affinity) so a listing can live on a worker
   thread. Nothing outside that file sees a raw handle.

3. **Platform-neutral walker over a `DirectoryLister` seam.**
   `WindowsDirectoryScanner<L: DirectoryLister>` (`enumerate.rs`) contains
   the worker pool, frontier, batching, error/reparse/exclusion logic. On
   Windows `L = Win32Lister`; in tests `L = FakeFs`. The walker and its 15
   unit tests compile and run on macOS/Linux, so most Phase 05 regressions
   are caught in ordinary CI; `tests/windows_scanner.rs` (sandbox trees,

   > 260-char paths, `icacls` deny, `mklink /J`, UNC, concurrent scans via
   > `ScanManager`) is the Windows-only proof.

4. **Bounded worker pool, LIFO frontier, bounded channel.** N listing threads
   (`ScanOptions::worker_budget`, capped by `EnumeratorConfig::max_workers`;
   the orchestrator has already acquired that many permits) pop directories
   from a shared LIFO stack — depth-first keeps the pending-directory set
   near `depth × fan-out` instead of the whole breadth of the tree — list
   them, and push child directories back. Records travel in fixed-size
   chunks (`chunk_records`) through a `sync_channel(channel_capacity)` to the
   scan thread, which owns the `&mut dyn ScanSink`, batches to
   `ScanOptions::batch_size` and emits progress. Nothing retains the tree;
   node ids come from a shared atomic; the DB has no parent-before-child
   ordering requirement (rollups run per depth in SQL).

5. **Path handling.** Internal paths are extended-length UTF-16
   (`WinPath`): `\\?\C:\…`, `\\?\UNC\server\share\…`, joined structurally,
   never `MAX_PATH`-limited, never touching the process CWD. Names with
   unpaired surrogates round-trip exactly (child paths are joined from the
   raw `cFileName` units); the stored `name`/`display_path` are lossy UTF-8.
   Display paths preserve what the user typed and only append `\name`.

6. **Errors are records, not aborts.** An unopenable directory produces its
   own `FileRecord` (it was seen in the parent) plus a `ScanErrorRecord`
   with the Win32 code (`os_code`), phase `enumerate`, and the node id; the
   walk continues. A listing that breaks mid-way keeps what it yielded and
   records the error. Only an unopenable _root_ fails the scan
   (`ScanFailure::RootInaccessible`, `SCAN_ROOT_INACCESSIBLE`, categorised
   Permission/Network/Filesystem from the code, retryable when Network).
   An empty volume/share root (`FindFirstFile` → `ERROR_FILE_NOT_FOUND`) is
   recognised via `GetFileAttributesExW` and yields just the root record.

7. **Reparse points.** Directory reparse points and file symlinks are stored
   as `ObjectType::ReparsePoint` with their tag; files carrying non-link
   tags (WOF/compact.exe, dedup, cloud placeholders — detected with the
   name-surrogate bit, `IsReparseTagNameSurrogate`) stay `File` with their
   real logical size. `ReparsePolicy::Never` (default) never descends.
   `MountPointsOnly` follows junctions/mount points, `Always` also directory
   symlinks; unknown surrogate tags are never followed. When following, the
   target's final path is resolved and the link is _not_ followed — with an
   explanatory `reparse`-phase error record — if the target is an ancestor
   (cycle), lies inside the scan root (already enumerated → double count) or
   equals, lies inside, or contains a target already reached through
   another link (overlapping targets would double count). A `max_depth`
   bound is the last-resort guard.

8. **Exclusions.** Case-insensitive `*`/`?` globs: absolute patterns exclude
   a subtree, patterns with `\` match a component-aligned path tail, bare
   patterns match the entry name. Excluded objects are not recorded and not
   descended (the user asked for it; nothing is silently lost).

9. **Out of scope here, delivered by ADR-006:** allocated size, owner SID,
   file identity / hard-link count. Phase 05 leaves those record fields
   `None`; the UI already renders "Unavailable".

## Consequences

- One `Scanner` implementation serves local, mapped and UNC targets; the
  code path is identical, only the prefix differs.
- Cancellation latency is bounded by one `FindNextFileW` call plus
  `cancel_check_interval` entries; a hung SMB server can still stall a
  single call (kernel-side timeout), which is inherent to Win32.
- `deny(unsafe_code)` instead of `forbid` is a deliberate, reviewed change:
  any new `#![allow(unsafe_code)]` outside `win32.rs` / `win32_owner.rs`
  (ADR-006) should be rejected in review.
- **Not complete until Windows CI/manual runs pass** `cargo test --test
windows_scanner` (fixture totals, >MAX_PATH, `icacls` partial denial,
  junction handling, UNC when the environment allows it, two concurrent
  scans through the manager). The macOS-side fake-lister suite is necessary
  but not sufficient.
