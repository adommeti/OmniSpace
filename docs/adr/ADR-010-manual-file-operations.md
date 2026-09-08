# ADR-010: The mutation seam, revalidation, and the operation journal

- Status: accepted
- Date: 2026-08-16
- Phase: 10 (safe manual file operations)

## Context

Phase 00 left `src-tauri/src/operations` as an enum and a two-method trait.
Everything that makes a file operation _safe_ was still open, and the
requirements are unusually specific: operations originate only from a user
action, are previewed before they run, revalidate every object immediately
before mutating it, journal per item and per batch, and mark the scans they
invalidated (PRD FR-901…FR-906; ARCHITECTURE.md §16–§17; UX_SPEC §12;
SECURITY_AND_PRIVACY.md §6–§7; CLAUDE.md invariants 11–13).

Four decisions had to be made before writing any of it: what performs the
mutation on each platform, what "the object changed" means when the evidence
available differs per platform, where the journal lives, and what happens to an
item that cannot be acted on.

## Decisions

1. **One closed mutation seam, two backends.** Every mutation goes through
   `FileMutator` (`copy`, `move_to`, `rename`, `recycle`, `delete`). There are
   exactly two implementations: `StdMutator` on `std::fs`, and `ShellMutator`
   on `IFileOperation` for Windows. The trait has no generic escape hatch, no
   command string, and no path that reaches a shell — which is what keeps
   invariants 8 and 9 true by construction rather than by review.

   `IFileOperation` is used because it is what gives copy/move/rename their
   Explorer semantics (long paths, cross-volume moves, per-item ACL and stream
   handling) and because it is the only public way to reach the Recycle Bin.

2. **Permanent delete deliberately does _not_ use the Shell.** It calls
   `std::fs` on both platforms. A permanent delete must be exactly that, and
   routing it through an engine with policy, handlers and flag combinations
   would put a layer between the user's decision and the syscall. The inverse
   protection matters more: `recycle` refuses up front on any path that is not
   a local fixed or removable volume, and asks the Shell for recycle semantics
   as well, so a missing Recycle Bin produces a _refusal_ rather than a silent
   deletion (invariant 11, SECURITY_AND_PRIVACY.md §6). The UI reflects this by
   keeping Recycle, Quarantine and Permanent delete as three separate buttons
   with three different visual weights; a refused recycle never falls through
   to anything.

3. **Revalidation compares what the platform can actually prove.** Immediately
   before every mutation, `validate::revalidate` re-reads the object without
   following links and compares it with the scan row: existence, object type,
   size, and modification time; plus the stable file identity when the scan
   recorded one _and_ the platform can produce one in the same encoding. That
   last clause is the honest one — identity is available on Windows (via the
   scanner's own `FileIdInfo` seam, so no new `unsafe`) and unavailable
   elsewhere, so off Windows a byte-identical replacement with a preserved
   timestamp is not detectable. `still_matches` then takes a second look right
   before the syscall, which closes the preview→confirm→execute window but not
   the kernel-level window between the check and the call; no path-based API
   can close that one, and pretending otherwise would be worse than saying so.

   The preview now states which of the two applies, so the confirmation says
   what "we checked" actually means on the platform it is running on (#10).

   Directories are checked for existence and type only. A directory's own row
   has no size and its timestamp moves whenever any child does, so comparing
   either would reject every folder operation for no reason.

4. **A blocked item is a result, not an error.** `run_items` returns `Err` only
   when the _batch_ could not run. Everything else lands in the journal with an
   outcome and an issue: `Missing`, `Changed`, `Replaced`, `Collision` and
   `Cancelled` are _skips_ — deliberate non-actions — while `Inaccessible`,
   `Unsupported` and `FailedIo` are failures. A batch with any of either
   finishes as `CompletedWithErrors`, so "it worked" and "it worked on
   everything" can never be confused. Nothing is ever silently dropped: item
   rows are written _before_ the batch starts, so a crash still leaves an
   accurate record of what was attempted, and whatever a cancel never reached
   is marked cancelled rather than left pending.

5. **The journal lives in the catalog, not in a per-scan or per-run database.**
   Unlike duplicate runs (ADR-009), operations are few, small and long-lived,
   and they must outlive the scans they refer to — a journal that disappeared
   when a scan was deleted would be no journal at all. Catalog migration v4
   adds `operations` and `operation_items`, plus a `stale_at` column on
   `scans`. `upsert_scan` never writes `stale_at`, so re-registration and crash
   recovery cannot clear a staleness flag the journal set.

6. **Staleness is computed from touched paths, not from the plan's scan ids.**
   After a batch, the sources it removed or renamed and the destination it
   wrote into are matched, by path prefix, against every scan root in the
   catalog. A copy _into_ a scanned folder makes that scan stale even though it
   was not part of the selection; a copy into an unscanned folder makes nothing
   stale. The UI surfaces this as an "Out of date" badge in the scan list and a
   rescan affordance on the scan itself.

7. **One operation at a time.** `MAX_ACTIVE_OPERATIONS = 1`. These are
   destructive, user-initiated actions against a shared filesystem; running two
   batches concurrently would make collision resolution and revalidation
   results depend on the interleaving, which is not something a user can
   reason about or a test can pin down.

8. **Preview is a description, not a reservation.** `preview` resolves the plan
   against the scan databases, computes destinations and collisions, and
   returns counts plus a bounded sample of at most 200 items — never the batch,
   so the grid cannot be made to hold one. `execute` takes only the preview's
   id, and a preview may be executed once. Everything the preview observed is
   re-checked at execution time, including collisions, because the destination
   can fill up between the two.

## Consequences

- Recycle is unavailable off Windows, and the operations surface says so rather
  than hiding the reason. The acceptance test asserts the file _survives_ a
  refused recycle, which is the property that matters.
- `IFileOperation` cannot be exercised on macOS or Linux. `ShellMutator`'s unit
  tests cover its path classification only; the Shell calls themselves are
  Windows-CI work and are listed as such.
- Copy through the Shell reports no byte count, so progress for a Windows copy
  advances per item rather than per byte. The portable backend reports real
  bytes.
- The `zip` crate (deflate only, no default features) is a new dependency.
  Hand-rolling a ZIP writer to avoid it would trade a well-tested format
  implementation for a bespoke one in the part of the product that must not
  corrupt data.
- A cancelled or failed archive removes its partial file, including from
  `Drop`, so a truncated ZIP never survives to look like an archive.
- A cancelled copy or cross-volume move of a directory removes the
  destination tree it created (`copy_tree` creates the root itself with
  `create_dir`, so it knows it owns it), and a cross-volume move cancelled
  after the copy landed but before the original was removed removes that
  copy; together with the single-file case this keeps decision 4 literal: a
  `Cancelled` item left nothing at the destination.
- A member whose source fails to open or read after its header was written is
  aborted, so a Failed journal row never has a member in the ZIP. A folder
  item that fails partway keeps the children that were already complete and
  its journal message says how many; the bytes of the aborted member remain
  as dead space inside a valid archive because the zip crate does not expose
  its writer for truncation.
- Destinations are typed as text. There is no native folder picker because the
  Tauri dialog plugin is not part of this build; adding it is a small, separate
  change and is noted as deferred rather than faked.

## Revision — native destination picker (2026-08-30)

The last consequence above records that destinations are typed as text
because the Tauri dialog plugin was not part of the build. It has been since
ADR-012 (import/export calls it from Rust for `.omniscan` and report files),
so the deferral no longer holds. Issue #7 closes it, with the design in
`docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md`
§3.

**What was added.** A Rust command `pick_destination(kind, start_in)`,
registered in `src-tauri/src/commands/mod.rs` alongside the other operation
commands, on the already-initialised plugin — `folder` opens the native
folder picker, `archive` the native save dialog — returning `None` on
cancel. No new capability
entries: the webview still cannot reach the plugin's own commands (ADR-012),
it can only ask this command, which returns a path and touches nothing. The
destination prompt keeps its text field and gains **Edit…** beside it; a pick
replaces the field value, a cancel leaves it alone, and a dialog failure is
shown in the prompt while the field stays usable.

**What did not change.** `operations::plan` validates the destination exactly
as before, whether it was typed or picked. Decision 8 stands: the picker feeds
the plan a string, it does not reserve or create anything, and the preview
remains the only thing the user confirms. The start directory is chosen by a
`start_dir` chain that is pure apart from the `is_dir` probe — current
field value if it is an existing directory, then the relevant
Settings default, then the OS default — so the frontend never checks the
filesystem to decide where a dialog opens. For the archive
save dialog, the frontend sends `start_in` as a single `<folder>\<name>.zip`
string and the Rust side splits it into the directory it opens in and the file
name it prefills.
