# ADR-007: Query-backed scan workspace (explorer, files grid, treemap, analytics)

- Status: accepted
- Date: 2026-08-16
- Phase: 07 (explorer, files grid, treemap, age/extension/owner analytics)

## Context

Phases 03–06 give every scan a per-scan SQLite database and a bounded query
service (`get_scope_summary`, `list_children`, `get_largest_files`,
`search_nodes`, `get_extension_breakdown`, `get_age_breakdown`,
`get_owner_breakdown`, `get_scan_errors`; pages clamped to `MAX_PAGE_SIZE =
1000`, breakdowns to `MAX_BREAKDOWN_LIMIT = 500`). The frontend still showed
mock placeholders. UX_SPEC §6–§9 asks for a scan workspace: lazy tree,
breadcrumb scope, global logical/allocated toggle, summary cards, a
professional files grid, a treemap and age/extension/owner/error views —
with the hard rule (CLAUDE.md invariant 4/5, ARCHITECTURE.md) that no
component may load "all files" or "the whole tree" into React memory.

## Decisions

1. **The backend contract grows the query family; components never `invoke`.**
   `OmniSpaceBackend` (ADR-002) gains the eight query methods plus
   `getNodeAncestry`; `createTauriBackend` maps them onto the typed wrappers
   in `src/lib/tauri/commands/query.ts`, `createMockBackend` onto a new
   in-process `MockQueryEngine`. Feature code talks to `useBackend()` only,
   so tests can swap in a recording proxy or a synthetic "2M-row" backend.

2. **One new read command: `get_node_ancestry(scan_id, node_id)`.**
   Root-to-node chain (bounded by depth, `MAX_ANCESTRY_DEPTH = 512`), used by
   the breadcrumb and by URL restoration (`?scope=<id>` needs names/paths
   without listing siblings). It is a primary-key walk (recursive CTE up
   `parent_id`), deterministic and read-only, so it also fits the AI tool
   allow-list later.

3. **Request budgets are constants, and tests prove them.**
   `src/features/explorer/hooks.ts` `LIMITS` — tree page 100 (≤ 1000 loaded
   per node, then "Browse all in Files"), grid pages 100/250/500, treemap 40
   tiles + "Other" (+ ≤ 6 nested pages of 12), 60 extensions, 100 owners, 25
   largest files, error pages of 200. `__tests__/bounded-requests.test.tsx`
   wraps a backend that _reports_ 2,000,001 rows and synthesises pages on
   demand; it asserts every call carries a limit within the Rust clamps, that
   the total rows shipped across all views stays in the low thousands, and
   that the grid DOM holds only viewport + overscan rows while the page shows
   "of 2,000,000 matching".

4. **URL is the source of truth for scan/scope/view/filters.**
   `#/scans/<scanId>/<view>?scope=&size=&q=&ext=&owner=&min=&max=&older=&newer=&types=&errors=&sort=&dir=&page=&olderThan=&stale=`.
   `routes.ts` validates shape only (short keys/values); the explorer's
   `workspace-state.ts` parses per field with fallbacks (never throws on a
   hand-edited link). Ages are relative days so a shared link stays
   meaningful. Column set, density and page size are user preferences in
   `localStorage`, not URL state.

5. **Files grid = TanStack Table v9 (headless, `manualSorting`) + TanStack
   Virtual over one server page.** Sorting/filtering are request parameters
   (`search_nodes`), never client-side. Totals (`COUNT`) are requested once
   per filter (page 0) and reused for later pages. Selection is keyed by node
   id, resets when scope/filter/sort change, and supports keyboard (arrows,
   Space, Shift+arrows, Ctrl/Cmd+A, Escape, Enter opens a folder as scope).
   Row heights are fixed per density so no per-row measurement is needed.

6. **Files-only by default, and "whole scan" means no scope.** The grid
   defaults to `objectTypes: ["file"]` ("Files and folders" is an explicit
   choice) and sends no `scope` at the root. Measured on the 2M-row fixture
   (release, macOS): the default first page went from 12.2 s (root scope CTE
   plus mixed COALESCE sort plus COUNT) to 0.48 s. Two small query-service
   changes support this (see 8).

7. **Treemap and bar charts are hand-rolled SVG, not Recharts.** The treemap
   needs bounded child count, an "Other" aggregate, breadcrumb drill and
   dual-size tooltips — a ~80-line squarified layout (`treemap/squarify.ts`,
   unit-tested for proportional non-overlapping tiles) gives full control and
   accessibility (`role=button` tiles, keyboard drill) without a 400 kB
   dependency; rankings are accessible lists of buttons with decorative bars.
   Recharts remains an option for later chart-heavy views.

8. **Query-service tuning found by the acceptance benchmark.**
   `search_nodes` now (a) picks the page's ids in a subquery and hydrates only
   those rows (`WHERE n.id IN (SELECT n.id … ORDER BY … LIMIT ? OFFSET ?)`),
   (b) uses `n.logical_size` / `n.allocated_size` instead of
   `COALESCE(rollup, own)` when the filter cannot return directories, so the
   pick is a top-N sort over `nodes` alone, and (c) writes the object-type
   predicate as `+n.object_type IN (…)` so SQLite does not probe
   `idx_nodes_type_depth` for ~2M rows (1.5 s of rowid lookups vs a 0.25 s
   scan). Semantics are unchanged; the existing independent-expectation tests
   cover both paths.

9. **Mock query engine.** `src/lib/backend/mock/query.ts` builds a bounded
   (≤ 30k node) deterministic tree per scan, scaled so its bytes equal the
   scan summary, and answers every request with server-side sort/filter/page
   semantics (same clamps, nulls-last, scope = descendants, unresolved SIDs
   keep the SID, junctions, hard links, errors, partial flags for running
   scans). The root scope reports the scan's own counters so header and
   workspace agree; sub-scopes report rollups. It is a development aid, not
   the scale proof — that is the Rust fixture (`FixtureSpec::large`) via
   `OMNISPACE_MOCK_FILES=1920000` in the desktop app and the
   `two_million_row_fixture_answers_the_explorer_request_set_bounded`
   benchmark.

## Consequences

- Positive: every workspace view is a thin projection of bounded query
  results; memory and DOM are independent of scan size; navigation state is
  shareable/restorable; the same query wrappers will back the AI tools.
- Negative / follow-ups (genuinely deferred):
  - Sub-scope grid pages on a very large subtree still cost ~0.9 s each way
    (pick + COUNT) because scope membership is a parent-index probe; a
    materialised `(depth, path prefix)` or interval-nested-set index is the
    next step if administrators hit it (tracked for the query-tuning pass).
  - The treemap nests one extra level only for the largest tiles; deeper
    zoom is via drill (scope), not more requests.
  - The grid's batch command bar shows counts only; file operations are a
    later phase and never reachable from here today. **Superseded 2026-09-01**
    — see the revision below.
- Windows validation: none of this is platform-specific, but the workspace
  should be exercised on Windows against a real Admin-profile scan (owner
  names, allocated sizes, reparse rows) before the phase is called complete.

## Revision — batch command bar gained file operations (2026-09-01)

The "grid's batch command bar shows counts only" follow-up above is stale.
`src/features/operations/components/SelectionOperations.tsx`, wired into
the files grid via `src/features/explorer/components/FilesView.tsx`, now
renders the selection's total size alongside the count, a Clear action, and
the file operations (copy, move, archive, quarantine, rename, delete)
themselves — the "later phase" arrived. No decision here changes: this
entry only corrects the record to match what shipped.
