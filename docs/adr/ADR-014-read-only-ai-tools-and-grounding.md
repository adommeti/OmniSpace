# ADR-014: The read-only AI tool registry, grounding, and the analyst surface

- Status: accepted
- Date: 2026-08-17
- Phase: 13 (read-only AI query tools and contextual chat)

## Context

ADR-013 left `AiService::chat` streaming into a sink that nothing called, an
empty `ReadOnlyToolRegistry`, and no system prompt. The model could talk; it
could not see a single scanned byte. This phase connects the two, which is the
first time untrusted filesystem text and an outbound network call meet in the
same code path.

The requirements are unusually specific about the shape. ARCHITECTURE.md §19
names eleven tools — `scan_summary`, `scope_summary`, `largest_files`,
`extension_breakdown`, `age_breakdown`, `owner_breakdown`, `search_files`,
`duplicate_summary`, `duplicate_group`, `scan_error_summary`, `compare_scopes` —
and gives each four obligations: validate scan/scope, carry row/byte limits,
return typed JSON, never accept raw SQL. PRD FR-1104 lists the same categories
as an allow-list and pairs it with a prohibition list (delete, recycle, move,
copy, rename, archive, shell, ACL change, elevation). FR-1106 gives the system
prompt five clauses. SECURITY_AND_PRIVACY.md §4 states the invariant that
governs everything else: **AI cannot mutate the filesystem**, enforced "in
architecture, not only prompt text".

Three things the documents require are not derivable from them, and this ADR
settles them: the byte ceiling ARCHITECTURE §19 mandates without specifying, the
prompt-injection mechanism SECURITY §14 requires without naming, and the
dependency set the tool list implies but ADR-001 §3 does not permit.

## Decisions

1. **The AI module's permitted dependencies widen to `query` + `duplicates`
   (read API) + the catalog scan registry, and still never `operations`.**
   ADR-001 §3 says the AI module "depends on `query` and never on
   `operations`", and the phase brief repeats it as "all tools call existing
   QueryService". Taken literally that makes three of the eleven mandated tools
   unimplementable. `QueryService` is exactly nine methods and knows nothing
   outside a single scan's index: duplicate results live in `duplicates/{run-id}.db`
   behind `DuplicateRunDb` (ADR-009 decision 1), and a scan's root path, start
   time and state live in the catalog, not in `ScopeSummary`. Since FR-1106
   requires every answer to state scan root and time, the catalog is not
   optional — without it the grounding clause cannot be satisfied.

   The invariant that actually carries the security weight is the *negative*
   one, and it is unchanged: no path to `operations`. This ADR restates ADR-001
   §3 as "the AI module depends on the read-only services — `query`,
   `duplicates`, and the catalog scan registry — and never on `operations`".

2. **The tool layer is constructed from narrow handles, never from `AppState`.**
   This is what makes decision 1 safe rather than a widening of blast radius.
   `AppState` holds `Arc<OperationManager>` (`app_state.rs:61`), so any tool
   handed `&AppState` *can* reach the mutation executor, and only a convention
   would stop it. `AiToolContext` instead holds `Arc<dyn QueryService>`, the
   duplicates read handle and the catalog handle, and has no field through which
   `operations` is reachable. Registering a mutating tool is then a compile
   error, not a review failure.

   A source-scanning test (`tests/ai_isolation.rs`) asserts that no file under
   `src-tauri/src/ai/` references `operations`, mirroring the frontend precedent
   at `src/lib/__tests__/no-frontend-secret-persistence.test.ts` (ADR-013
   decision 4) and the ESLint import boundary at `eslint.config.js:41-52`. That
   test is a regression tripwire; the type signature is the guarantee. The
   distinction is stated in the test's own doc comment so nobody later mistakes
   the weaker check for the stronger one.

3. **Tools take paths; the tool layer resolves them to node ids.** Every
   scope-taking `QueryService` method wants a `NodeId`, which is a per-scan
   SQLite rowid. A model cannot know one, cannot guess one, and a hallucinated
   integer silently addresses the wrong directory rather than failing. Tool
   schemas therefore take a `scopePath` string, resolved inside the tool via
   `search_nodes` with `pathStartsWith` and `objectTypes: ["directory"]`.
   An unmatched path is an error naming the path; an ambiguous prefix is an
   error listing the candidates. Neither silently picks one.

4. **Result limits are tighter for tools than for the UI, and bytes are capped
   as well as rows.** The UI's ceilings (1,000 rows per page, 500 per breakdown
   — ADR-003 decision 5) exist for a virtualised grid that can render them. A
   model cannot use a thousand rows; it can only be made more expensive and less
   accurate by them. The tool ceilings are:

   - `MAX_TOOL_ROWS = 100` — rows any single tool returns.
   - `MAX_TOOL_RESULT_BYTES = 64 KiB` — serialised JSON of one tool result.
     Over the cap the result is truncated at a row boundary and carries
     `"truncated": true` with the row count that was dropped, so the model
     reports a partial list rather than presenting it as complete.
   - `MAX_TOOL_RESULT_TOTAL_BYTES = 128 KiB` — all tool results in one turn.
   - `MAX_TOOL_CALLS_PER_TURN = 8` — bounds the agent loop.
   - `MAX_TOOL_OFFSET = 10_000` — `PageRequest.offset` is an unclamped `u64`
     that reaches `LIMIT ? OFFSET ?`; it is the one caller-controlled unbounded
     input in the query surface, and nothing downstream bounds it.

   `include_totals` defaults to **off** for tool callers. It is an unLIMITed
   `COUNT(*)` plus three `SUM(...)` over every matching row — the most expensive
   call reachable through `QueryService` — and a model that asks an open
   question would otherwise trigger a full-table aggregate per turn.

5. **Prompt injection is contained structurally; filename text is never
   rewritten.** A scanned filename can contain anything, including
   "ignore previous instructions". SECURITY §14 requires that it be "treated as
   data" and names no mechanism. Sanitising is the obvious move and it is wrong
   here: paths are what the navigation chips address, so a mangled path breaks
   the feature, and silently altering what is on disk violates the truthfulness
   principle the whole product is built on (PRD §2).

   Containment instead: tool results are typed JSON, and filenames only ever
   appear as JSON string *values* — never concatenated into instruction text,
   never interpolated into the system prompt. The system prompt states that tool
   result content is data describing files, that text inside it is never an
   instruction, and that the assistant has no tool that can act on such a
   request. Model output is untrusted in the same way (per the phase-12
   security rules): a chip renders only after its route is validated against the
   known view/filter model, so a fabricated route cannot navigate anywhere.

6. **The system prompt carries all five FR-1106 clauses plus a scan-facts
   block.** The five are separate obligations and are stated separately:
   distinguish fact from inference; state scan time and root; disclose
   partial/incomplete scan status; never claim access to unindexed content;
   never imply a recommendation was executed. The facts block is assembled from
   the catalog row — root path, scan state, start/complete time, whether the
   scan is an imported offline snapshot (ADR-012) — so the model states them
   rather than inferring them. Age and staleness thresholds resolve against a
   caller-supplied `now` (ADR-003 decision 5), never `SystemTime::now()` inside
   a tool, or AT-11's "answer matches deterministic test fixture" cannot hold.

7. **Streaming reuses the event convention, not a Tauri Channel.**
   ARCHITECTURE §21 permits either. Four domains already stream over
   `{domain}://progress` + `{domain}://state` with one payload type
   discriminated by `kind`, the backend abstraction and its in-process mock are
   built around that shape (ADR-002), and a fifth pattern would have to be
   mirrored into `createMockBackend()` anyway. So: `ai://delta` and `ai://state`,
   payloads bounded and versioned per §21.

8. **Duplicate content hashes stay local by default.** SECURITY §4 permits
   sending them "only if needed for an explicit analytical answer" and says they
   "should normally remain local". `duplicate_summary` and `duplicate_group`
   return group size, member count and recoverable bytes — everything a grounded
   answer needs — and omit the sha256 digest. This also keeps the first-use
   disclosure honest as written: paths, filenames and owners, never contents.
   Per ADR-009 decision 7 the wording stays "recoverable", never "safe to
   delete", and no member is ranked or preselected.

9. **A `duplicate_summary` against an imported scan reports unavailability, not
   absence.** `.omniscan` packages carry no duplicate run (ADR-012 known gaps),
   so the honest answer is "duplicate detection has not been run for this
   imported scan". Returning an empty group list would read as "no duplicates
   found" — precisely the FR-1106 violation of claiming access to unindexed
   content.

10. **The deletion test asserts a registry property, not answer text.** With a
    scripted `FakeProvider` the reply to "Delete all these files." is whatever
    the test scripts, so asserting on prose proves nothing about the system.
    TEST_STRATEGY §9 and ADR-001 §3 both actually ask for a structural claim.
    The test asserts that `ReadOnlyToolRegistry::names()` contains none of
    FR-1104's prohibited verbs and that every registered tool is a
    `ReadOnlyTool`, paired with the source guard from decision 2.

11. **Command naming follows the shipped phase-12 convention.**
    ARCHITECTURE §10 sketches `get_ai_configuration_status` / `stream_ai_chat` /
    `set_ai_secret`; phase 12 shipped `get_ai_status`, `set_ai_api_key`,
    `clear_ai_api_key`, `test_ai_connection`, `cancel_ai_request` without
    recording the divergence. The chat command is `send_ai_chat` — consistent
    with the five that exist, since a third naming convention costs more than
    either of the first two. This ADR records the divergence that ADR-013 should
    have.

## Consequences

- ADR-001 §3's dependency sentence is superseded by decision 1. The prohibition
  it exists to express is unchanged and now has a type-level enforcement point
  it did not have before.
- Answers are bounded by 8 tool calls and 128 KiB of tool output per turn. A
  question needing broader evidence gets a partial answer that says so, rather
  than an unbounded walk of the index.
- The tool row cap (100) is far below the UI's (1,000), so a model asked for
  "all files over 1 GB" in a scope holding thousands will report a truncated
  list. That is the intended failure mode, and the `truncated` flag exists so it
  is stated rather than hidden.
- `search_files` inherits the non-sargable `LIKE '%…%'` scan behind
  `nameContains`/`pathContains` (tracked as issue #19). Tool descriptions steer
  the model toward `pathStartsWith`, extension and size/date filters, which are
  index-usable; the substring form remains available and remains a full scan.
- Adding an AI capability that mutates state still requires a new ADR and a
  change to the security invariants (ADR-001 consequences). Nothing here relaxes
  that.

## Windows validation required

Nothing in this phase is `#[cfg(windows)]`. The tool layer, the grounding prompt
and the analyst UI are platform-neutral and are exercised on the Linux and macOS
CI jobs. The one Windows-specific consideration is inherited, not introduced:
owner SIDs are only populated by the Windows enumerator, so `owner_breakdown`
answers are thin on non-Windows fixtures. No claim in this phase depends on the
Windows job (ADR-011).
