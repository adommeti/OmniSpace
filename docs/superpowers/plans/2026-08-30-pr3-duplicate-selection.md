# PR 3 — Duplicate selection and bottom action bar — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A user can tick individual members of duplicate groups across every page of a run, see "k of n selected" per group and "N selected across M groups · size" in a bottom action bar, and run the same file operations the explorer offers on that selection. Selecting every copy in a group warns in the preview (Rust and mock) and shows an inline note, but never blocks. Imported scans can start a duplicate run, and the docs (PRD AT-08, UX_SPEC §10/§12, ACCESSIBILITY.md) say so. Closes #9 and #13; implements spec sections 4 and 5 of `docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md`.

**Architecture:** Selection state is a small pure module (`src/features/duplicates/selection.ts`: immutable `Map<groupId, Map<memberKey, SelectedMember>>` plus a `useDuplicateSelection(runId)` hook that resets by derivation when the run changes). `GroupMembers` renders a leading checkbox column from that map; `GroupsView` shows the per-group badge and the inline all-copies note. `SelectionOperations` (already shared by the explorer) becomes the bottom action bar itself — summary line, Clear, live-region announcement, then the existing operation buttons — so the explorer picks the bar up by sharing the component. The plan DTO gains an optional `groups` list carrying each group's member count and the selected refs in it; `operations::preview` counts fully-selected groups and appends one warning string. Nothing in how operations execute changes (ADR-010).

**Tech Stack:** React 19 + TypeScript (strict), TanStack Query, Radix Checkbox (`@/components/ui/checkbox`), vitest + Testing Library; Rust (serde, existing `OperationManager`), integration tests in `src-tauri/tests/file_operations.rs`.

**Branch:** `feat/9-13-duplicate-selection` off `main`. Note: PR 1 and PR 2 of the spec touch `SelectionOperations.tsx` too (prompt prefill, picker). If they have merged before this PR starts, rebase Task 5 onto their version of the file — the bar restyle only changes the outer wrapper and adds the summary row; the prompt and preview dialogs are untouched.

---

## File structure

| File                                                         | Action | Responsibility                                                                                                          |
| ------------------------------------------------------------ | ------ | ----------------------------------------------------------------------------------------------------------------------- |
| `src-tauri/src/operations/plan.rs`                           | Modify | `PlanGroup` type, `groups` field on `OperationPlan`, pure `fully_selected_groups()` + unit test                         |
| `src-tauri/src/operations/mod.rs`                            | Modify | Re-export `PlanGroup`                                                                                                   |
| `src-tauri/src/operations/service.rs`                        | Modify | `describe()` appends the every-copy warning                                                                             |
| `src-tauri/tests/file_operations.rs`                         | Modify | Struct literals gain `groups`; one preview test for the warning                                                         |
| `src/lib/tauri/dto/operations.ts`                            | Modify | `OperationPlanGroup`, optional `groups` on `OperationPlan`, `EVERY_COPY_SELECTED_WARNING` helper                        |
| `src/lib/tauri/index.ts`                                     | Modify | Export the new type and helper                                                                                          |
| `src/lib/backend/mock/operations.ts`                         | Modify | Mock preview emits the same warning                                                                                     |
| `src/lib/backend/mock/__tests__/operations-groups.test.ts`   | Create | Mock parity test                                                                                                        |
| `src/features/duplicates/selection.ts`                       | Create | Pure selection functions + `useDuplicateSelection` hook                                                                 |
| `src/features/duplicates/__tests__/selection.test.ts`        | Create | Unit tests for the pure functions and the hook                                                                          |
| `src/features/duplicates/components/GroupMembers.tsx`        | Modify | Checkbox column, `aria-label="Select <name>"`                                                                           |
| `src/features/duplicates/components/GroupsView.tsx`          | Modify | Thread selection props; "k of n selected" badge; inline all-copies note                                                 |
| `src/features/duplicates/DuplicatesPage.tsx`                 | Modify | Own the selection; render the bottom bar; imported-scan gate                                                            |
| `src/features/duplicates/components/RunSetup.tsx`            | Modify | Mark imported scans in the scope picker                                                                                 |
| `src/features/duplicates/__tests__/duplicates.test.tsx`      | Modify | Flip the "no checkboxes" assertion; selection-across-pages, bar totals, imported-scan run tests                         |
| `src/features/operations/components/SelectionOperations.tsx` | Modify | Bottom action bar: region, summary, Clear, announcement, `groups` passthrough, exported `IMPORTED_SCAN_DISABLED_REASON` |
| `src/features/operations/index.ts`                           | Modify | Export `IMPORTED_SCAN_DISABLED_REASON`                                                                                  |
| `src/features/operations/__tests__/selection-bar.test.tsx`   | Create | Bar region, summary text, Clear, announcement                                                                           |
| `src/features/explorer/components/FilesView.tsx`             | Modify | Drop the local status wrapper; pass `selectedBytes`/`onClear`; use the shared reason constant                           |
| `PRD.md`                                                     | Modify | AT-08 amendment                                                                                                         |
| `UX_SPEC.md`                                                 | Modify | §10 selection bullets; §12 bottom action bar                                                                            |
| `docs/ACCESSIBILITY.md`                                      | Modify | Selection action bar and duplicate member checkboxes                                                                    |

Commands (from `CONTRIBUTING.md` / `package.json`):

- Frontend single file: `pnpm vitest run <path>`
- Rust single test: `cargo test --manifest-path src-tauri/Cargo.toml -p omnispace <name>`
- Full gate: `pnpm check`

---

### Task 1: Rust — `groups` on the plan and the every-copy warning

**Files:**

- Modify: `src-tauri/src/operations/plan.rs` (struct at line 39; tests module at line 432)
- Modify: `src-tauri/src/operations/mod.rs` (re-export block at line 41)
- Modify: `src-tauri/src/operations/service.rs` (`describe`, warnings block at lines 255–309)
- Modify: `src-tauri/tests/file_operations.rs` (struct literals at lines 229, 654, 1179; new test)

- [ ] **Step 1: Write the failing unit test for the pure counter**

Append inside the existing `mod tests` in `src-tauri/src/operations/plan.rs` (after the `plan` helper):

```rust
    fn refs(scan: &str, ids: &[i64]) -> Vec<OperationItemRef> {
        ids.iter()
            .map(|id| OperationItemRef {
                scan_id: ScanId::new(scan),
                node_id: NodeId(*id),
            })
            .collect()
    }

    #[test]
    fn counts_groups_whose_every_member_is_in_the_plan() {
        let mut plan = plan(OperationKind::PermanentDelete, 4); // scan-1, nodes 1..=4
        plan.groups = vec![
            // every member selected
            PlanGroup {
                group_id: 10,
                member_count: 2,
                items: refs("scan-1", &[1, 2]),
            },
            // two of three selected
            PlanGroup {
                group_id: 11,
                member_count: 3,
                items: refs("scan-1", &[3, 4]),
            },
            // claims two selected, but node 9 is not in the plan: not fully selected
            PlanGroup {
                group_id: 12,
                member_count: 2,
                items: refs("scan-1", &[4, 9]),
            },
            // degenerate group is never "fully selected"
            PlanGroup {
                group_id: 13,
                member_count: 0,
                items: Vec::new(),
            },
        ];
        assert_eq!(fully_selected_groups(&plan), 1);

        plan.groups.clear();
        assert_eq!(fully_selected_groups(&plan), 0);
    }
```

- [ ] **Step 2: Run it and watch it fail to compile**

```
cargo test --manifest-path src-tauri/Cargo.toml -p omnispace counts_groups_whose_every_member
```

Expected: compile error — `PlanGroup` and `fully_selected_groups` do not exist, `plan.groups` has no such field.

- [ ] **Step 3: Add the type, the field and the counter**

In `src-tauri/src/operations/plan.rs`, replace the `OperationPlan` struct with:

```rust
/// One duplicate group the selection touches (duplicates view only).
///
/// Carries the group's total member count and the selected refs that belong
/// to it, so the preview can say "every copy in k group(s) is selected"
/// without trusting a count the client computed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanGroup {
    pub group_id: i64,
    pub member_count: u64,
    pub items: Vec<OperationItemRef>,
}

/// A complete, typed request. Everything the service needs to preview and then
/// execute the same operation twice over.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationPlan {
    pub kind: OperationKind,
    pub items: Vec<OperationItemRef>,
    #[serde(default)]
    pub collision_policy: CollisionPolicy,
    /// Which UI affordance started this, for the journal (PRD FR-906).
    #[serde(default)]
    pub initiated_by: String,
    /// Duplicate groups the items came from; empty for every other view.
    #[serde(default)]
    pub groups: Vec<PlanGroup>,
}

/// How many of `plan.groups` have every member inside `plan.items`.
///
/// A group's refs are intersected with the plan's items before counting, so a
/// stale or dishonest `items` list cannot inflate the answer. A group with no
/// members can never be "fully selected".
pub fn fully_selected_groups(plan: &OperationPlan) -> u64 {
    let selected: BTreeSet<(&ScanId, NodeId)> = plan
        .items
        .iter()
        .map(|i| (&i.scan_id, i.node_id))
        .collect();
    plan.groups
        .iter()
        .filter(|g| g.member_count > 0)
        .filter(|g| {
            let in_plan = g
                .items
                .iter()
                .filter(|i| selected.contains(&(&i.scan_id, i.node_id)))
                .map(|i| (&i.scan_id, i.node_id))
                .collect::<BTreeSet<_>>()
                .len() as u64;
            in_plan >= g.member_count
        })
        .count() as u64
}
```

`BTreeSet` is already imported at the top of `plan.rs`; `NodeId` derives `Copy` and `Ord` (`src-tauri/src/domain/ids.rs` line 49) and `ScanId` derives `Ord`, so the tuple key needs nothing extra.

Update the test helper `plan()` in the same file's `mod tests` to include `groups: Vec::new(),` after `initiated_by: "test".into(),`.

In `src-tauri/src/operations/mod.rs`, change the `plan::` re-export to:

```rust
pub use plan::{
    fully_selected_groups, OperationItemRef, OperationPlan, OperationPreview, PlanGroup,
    PreviewItem, Recoverability, MAX_ITEMS_PER_OPERATION,
};
```

In `src-tauri/tests/file_operations.rs`, add `groups: Vec::new(),` to each of the three `OperationPlan { ... }` literals (lines 229, 654, 1179 — inside `Fixture::plan`, the multi-scan copy test, and the last preview test).

- [ ] **Step 4: Run the unit test**

```
cargo test --manifest-path src-tauri/Cargo.toml -p omnispace counts_groups_whose_every_member
```

Expected: `test operations::plan::tests::counts_groups_whose_every_member_is_in_the_plan ... ok`.

- [ ] **Step 5: Write the failing integration test for the preview warning**

Append to `src-tauri/tests/file_operations.rs` (after the acceptance tests; it uses the existing `fixture()` and `Fixture::refs`). Add `PlanGroup` to the `omnispace_lib::operations` import line at the top of the file:

```rust
use omnispace_lib::operations::{OperationItemRef, OperationPlan, PlanGroup};
```

Then:

```rust
#[test]
fn preview_warns_when_every_copy_in_a_group_is_selected() {
    let fx = fixture();
    let mut plan = fx.plan(
        OperationKind::PermanentDelete,
        &["alpha.txt", "beta.txt", "gamma.txt"],
    );
    plan.groups = vec![
        PlanGroup {
            group_id: 1,
            member_count: 2,
            items: fx.refs(&["alpha.txt", "beta.txt"]),
        },
        PlanGroup {
            group_id: 2,
            member_count: 3,
            items: fx.refs(&["gamma.txt"]),
        },
    ];
    let preview = fx.state.operations.preview(plan).expect("preview");
    assert!(
        preview
            .warnings
            .iter()
            .any(|w| w == "Every copy in 1 duplicate group is selected. Nothing of those files would stay where it is."),
        "warnings were {:?}",
        preview.warnings
    );

    // Without groups (every other view) the warning never appears.
    let plain = fx.plan(OperationKind::PermanentDelete, &["alpha.txt"]);
    let preview = fx.state.operations.preview(plain).expect("preview");
    assert!(!preview.warnings.iter().any(|w| w.starts_with("Every copy")));
}
```

- [ ] **Step 6: Run it and watch it fail**

```
cargo test --manifest-path src-tauri/Cargo.toml -p omnispace preview_warns_when_every_copy
```

Expected: the first assertion fails — `warnings were ["Permanently deleted items cannot be restored ..."]`.

- [ ] **Step 7: Emit the warning from `describe`**

In `src-tauri/src/operations/service.rs`, extend the `use super::plan::{...}` import to include `fully_selected_groups`:

```rust
use super::plan::{
    fully_selected_groups, resolve_items, OperationPlan, OperationPreview, PreviewItem,
    Recoverability, ResolvedItem, MAX_ITEMS_PER_OPERATION, PREVIEW_SAMPLE,
};
```

In `describe`, immediately after the `if unsupported > 0 { ... }` block and before `OperationPreview {`, add:

```rust
        let every_copy = fully_selected_groups(plan);
        if every_copy > 0 {
            warnings.push(every_copy_selected_warning(every_copy));
        }
```

Add a free function next to `preview_issue_message` (bottom of the file):

```rust
/// Spec §4 "all-copies warning": the selection covers every member of `groups`
/// duplicate groups. A warning, never a refusal — deleting every copy is a
/// legitimate choice, it just deserves to be said out loud (FR-903).
fn every_copy_selected_warning(groups: u64) -> String {
    let noun = if groups == 1 {
        "duplicate group is"
    } else {
        "duplicate groups are"
    };
    format!(
        "Every copy in {groups} {noun} selected. Nothing of those files would stay where it is."
    )
}
```

- [ ] **Step 8: Run the integration test and the whole operations suite**

```
cargo test --manifest-path src-tauri/Cargo.toml -p omnispace preview_warns_when_every_copy
cargo test --manifest-path src-tauri/Cargo.toml -p omnispace --test file_operations
cargo clippy --manifest-path src-tauri/Cargo.toml --workspace --all-targets -- -D warnings
```

Expected: both pass; clippy clean (no `unwrap`/`expect` was added outside tests).

- [ ] **Step 9: Commit**

```
git add src-tauri/src/operations/plan.rs src-tauri/src/operations/mod.rs src-tauri/src/operations/service.rs src-tauri/tests/file_operations.rs
git commit -m "feat(operations): warn when a selection covers every copy in a group"
```

---

### Task 2: TS DTO and mock parity

**Files:**

- Modify: `src/lib/tauri/dto/operations.ts` (`OperationItemRef`/`OperationPlan` at lines 60–71)
- Modify: `src/lib/tauri/index.ts` (operations export blocks at lines 100–125)
- Modify: `src/lib/backend/mock/operations.ts` (`describe`, lines 391–425)
- Test: `src/lib/backend/mock/__tests__/operations-groups.test.ts`

- [ ] **Step 1: Write the failing mock parity test**

Create `src/lib/backend/mock/__tests__/operations-groups.test.ts`:

```ts
import { describe, expect, it } from "vitest";

import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type { OperationItemRef, OperationPlan } from "@/lib/tauri";
import { everyCopySelectedWarning, fullySelectedGroups } from "@/lib/tauri";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

const ref = (nodeId: number): OperationItemRef => ({ scanId: "scan-completed-01", nodeId });

describe("fullySelectedGroups", () => {
  it("counts only groups whose every member is in the plan", () => {
    const plan: Pick<OperationPlan, "items" | "groups"> = {
      items: [ref(1), ref(2), ref(3)],
      groups: [
        { groupId: 10, memberCount: 2, items: [ref(1), ref(2)] },
        { groupId: 11, memberCount: 3, items: [ref(3)] },
        { groupId: 12, memberCount: 1, items: [ref(99)] },
        { groupId: 13, memberCount: 0, items: [] },
      ],
    };
    expect(fullySelectedGroups(plan)).toBe(1);
    expect(fullySelectedGroups({ items: plan.items })).toBe(0);
  });

  it("words the warning like the Rust service", () => {
    expect(everyCopySelectedWarning(1)).toBe(
      "Every copy in 1 duplicate group is selected. Nothing of those files would stay where it is.",
    );
    expect(everyCopySelectedWarning(2)).toBe(
      "Every copy in 2 duplicate groups are selected. Nothing of those files would stay where it is.",
    );
  });
});

describe("mock preview", () => {
  it("warns when every copy in a group is selected, and stays silent otherwise", async () => {
    const backend = mock();
    const scan = await backend.getScan("scan-completed-01");
    const page = await backend.listChildren({
      scanId: scan.scanId,
      parentId: null,
      page: { offset: 0, limit: 10 },
    });
    const files = page.items.filter((e) => e.node.objectType === "file").slice(0, 2);
    expect(files.length).toBe(2);
    const items = files.map((f) => ({ scanId: scan.scanId, nodeId: f.node.nodeId }));

    const withGroups = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
      groups: [{ groupId: 1, memberCount: 2, items }],
    });
    expect(withGroups.warnings).toContain(everyCopySelectedWarning(1));

    const without = await backend.previewOperation({
      kind: { kind: "permanentDelete" },
      items,
      collisionPolicy: "skip",
      initiatedBy: "test",
    });
    expect(without.warnings.some((w) => w.startsWith("Every copy"))).toBe(false);
    backend.dispose();
  });
});
```

`listChildren({ scanId, parentId: null, page })` is the shape in `src/lib/backend/types.ts` (line 111). The test only needs two file node ids from the completed scan; if the root holds fewer than two files, raise `limit` or list the first directory's children.

- [ ] **Step 2: Run it and watch it fail**

```
pnpm vitest run src/lib/backend/mock/__tests__/operations-groups.test.ts
```

Expected: typecheck/runtime failure — `fullySelectedGroups`, `everyCopySelectedWarning` are not exported from `@/lib/tauri`, and `groups` is not a known property of `OperationPlan`.

- [ ] **Step 3: Add the DTO, the helpers and the mock warning**

In `src/lib/tauri/dto/operations.ts`, replace the `OperationItemRef`/`OperationPlan` pair with:

```ts
export interface OperationItemRef {
  scanId: string;
  nodeId: number;
}

/**
 * One duplicate group the selection touches. Mirrors Rust `PlanGroup`: the
 * group's total member count plus the selected refs that belong to it.
 */
export interface OperationPlanGroup {
  groupId: number;
  memberCount: number;
  items: OperationItemRef[];
}

export interface OperationPlan {
  kind: OperationKind;
  items: OperationItemRef[];
  collisionPolicy: CollisionPolicy;
  /** Which UI affordance started this; recorded in the journal. */
  initiatedBy: string;
  /** Duplicate groups the items came from; omitted by every other view. */
  groups?: OperationPlanGroup[];
}

function refKey(ref: OperationItemRef): string {
  return `${ref.scanId}:${ref.nodeId}`;
}

/**
 * How many of `plan.groups` have every member inside `plan.items`. Same rule
 * as Rust `operations::plan::fully_selected_groups`: a group's refs are
 * intersected with the plan's items first, and an empty group never counts.
 */
export function fullySelectedGroups(plan: Pick<OperationPlan, "items" | "groups">): number {
  const selected = new Set(plan.items.map(refKey));
  return (plan.groups ?? []).filter((group) => {
    if (group.memberCount <= 0) return false;
    const inPlan = new Set(group.items.filter((i) => selected.has(refKey(i))).map(refKey));
    return inPlan.size >= group.memberCount;
  }).length;
}

/** Wording of the Rust preview warning, kept in step for the mock and the UI. */
export function everyCopySelectedWarning(groups: number): string {
  const noun = groups === 1 ? "duplicate group is" : "duplicate groups are";
  return `Every copy in ${groups} ${noun} selected. Nothing of those files would stay where it is.`;
}
```

In `src/lib/tauri/index.ts`, add `OperationPlanGroup,` to the `export type { ... } from "./dto/operations"` list (alphabetically after `OperationPlan,`) and add `everyCopySelectedWarning,` and `fullySelectedGroups,` to the value export block from `"./dto/operations"`.

In `src/lib/backend/mock/operations.ts`, extend the `@/lib/tauri` value import at line 19 to `import { everyCopySelectedWarning, fullySelectedGroups, removesOriginals } from "@/lib/tauri";` and, in `describe`, after the `permanentDelete` warning push, add:

```ts
const everyCopy = fullySelectedGroups(plan);
if (everyCopy > 0) warnings.push(everyCopySelectedWarning(everyCopy));
```

- [ ] **Step 4: Run the test and the typecheck**

```
pnpm vitest run src/lib/backend/mock/__tests__/operations-groups.test.ts
pnpm typecheck
```

Expected: 3 tests pass; typecheck clean.

- [ ] **Step 5: Commit**

```
git add src/lib/tauri/dto/operations.ts src/lib/tauri/index.ts src/lib/backend/mock/operations.ts src/lib/backend/mock/__tests__/operations-groups.test.ts
git commit -m "feat(mock): mirror the every-copy preview warning and plan groups"
```

---

### Task 3: Selection store module

**Files:**

- Create: `src/features/duplicates/selection.ts`
- Test: `src/features/duplicates/__tests__/selection.test.ts`

- [ ] **Step 1: Write the failing tests**

Create `src/features/duplicates/__tests__/selection.test.ts`:

```ts
import { act, renderHook } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import type { DuplicateFile } from "@/lib/tauri";

import {
  EMPTY_SELECTION,
  fileName,
  isFullySelected,
  isSelected,
  selectedInGroup,
  summarize,
  toItems,
  toPlanGroups,
  toggleMember,
  useDuplicateSelection,
} from "../selection";

function file(groupId: number, nodeId: number, scanId = "scan-a", size = 100): DuplicateFile {
  return {
    groupId,
    scanId,
    nodeId,
    displayPath: `C:\\data\\g${groupId}\\file-${nodeId}.bin`,
    size,
  };
}

describe("selection functions", () => {
  it("starts empty and toggles one member at a time", () => {
    const a = file(1, 10);
    const b = file(1, 11);
    expect(summarize(EMPTY_SELECTION)).toEqual({ count: 0, groups: 0, bytes: 0 });

    const one = toggleMember(EMPTY_SELECTION, a, 3);
    expect(isSelected(one, a)).toBe(true);
    expect(isSelected(one, b)).toBe(false);
    expect(selectedInGroup(one, 1)).toBe(1);

    const two = toggleMember(one, b, 3);
    expect(selectedInGroup(two, 1)).toBe(2);
    expect(toItems(two)).toEqual([
      { scanId: "scan-a", nodeId: 10 },
      { scanId: "scan-a", nodeId: 11 },
    ]);

    const back = toggleMember(two, a, 3);
    expect(isSelected(back, a)).toBe(false);
    expect(selectedInGroup(back, 1)).toBe(1);

    // Deselecting the last member drops the group entirely.
    expect(toggleMember(back, b, 3).size).toBe(0);
    // Inputs are never mutated.
    expect(isSelected(one, b)).toBe(false);
  });

  it("keys members by scan and node so equal node ids in different scans stay apart", () => {
    const x = file(2, 5, "scan-a");
    const y = file(2, 5, "scan-b");
    const both = toggleMember(toggleMember(EMPTY_SELECTION, x, 2), y, 2);
    expect(selectedInGroup(both, 2)).toBe(2);
    expect(isFullySelected(both, 2)).toBe(true);
  });

  it("summarises count, groups and bytes across groups", () => {
    const sel = toggleMember(
      toggleMember(toggleMember(EMPTY_SELECTION, file(1, 1, "s", 10), 2), file(1, 2, "s", 10), 2),
      file(7, 3, "s", 5),
      4,
    );
    expect(summarize(sel)).toEqual({ count: 3, groups: 2, bytes: 25 });
    expect(isFullySelected(sel, 1)).toBe(true);
    expect(isFullySelected(sel, 7)).toBe(false);
    expect(isFullySelected(sel, 99)).toBe(false);
    expect(toPlanGroups(sel)).toEqual([
      {
        groupId: 1,
        memberCount: 2,
        items: [
          { scanId: "s", nodeId: 1 },
          { scanId: "s", nodeId: 2 },
        ],
      },
      { groupId: 7, memberCount: 4, items: [{ scanId: "s", nodeId: 3 }] },
    ]);
  });

  it("derives a display name from either path separator", () => {
    expect(fileName("C:\\data\\a\\report.pdf")).toBe("report.pdf");
    expect(fileName("/srv/share/report.pdf")).toBe("report.pdf");
    expect(fileName("report.pdf")).toBe("report.pdf");
  });
});

describe("useDuplicateSelection", () => {
  it("is scoped to the run: switching runs clears it, switching back does not restore it", () => {
    const { result, rerender } = renderHook(({ runId }) => useDuplicateSelection(runId), {
      initialProps: { runId: "run-1" as string | null },
    });
    act(() => result.current.toggle(file(1, 10), 2));
    expect(summarize(result.current.selection).count).toBe(1);

    rerender({ runId: "run-2" });
    expect(summarize(result.current.selection).count).toBe(0);

    rerender({ runId: "run-1" });
    expect(summarize(result.current.selection).count).toBe(0);

    act(() => result.current.toggle(file(1, 10), 2));
    act(() => result.current.clear());
    expect(result.current.selection).toBe(EMPTY_SELECTION);
  });
});
```

- [ ] **Step 2: Run it and watch it fail**

```
pnpm vitest run src/features/duplicates/__tests__/selection.test.ts
```

Expected: fails to resolve `../selection`.

- [ ] **Step 3: Implement the module**

Create `src/features/duplicates/selection.ts`:

```ts
import { useCallback, useState } from "react";

import type { DuplicateFile, OperationItemRef, OperationPlanGroup } from "@/lib/tauri";

/**
 * Selection across every group and page of one duplicate run (spec §4).
 *
 * Pure, immutable maps: `groupId -> memberKey -> member`. Paging only ever
 * re-reads this, so a member ticked on page 1 is still ticked after a trip
 * to page 3. Nothing here selects on the user's behalf — there is no
 * "select all", no "keep newest", no preselection (PRD FR-805).
 */

export interface SelectedMember {
  scanId: string;
  nodeId: number;
  groupId: number;
  size: number;
  displayPath: string;
  /** Total members of the group, as the group row reported it. */
  memberCount: number;
}

export type MemberKey = `${string}:${number}`;
export type GroupSelection = ReadonlyMap<MemberKey, SelectedMember>;
export type Selection = ReadonlyMap<number, GroupSelection>;

export interface SelectionSummary {
  count: number;
  groups: number;
  bytes: number;
}

export const EMPTY_SELECTION: Selection = new Map();

export function memberKey(ref: OperationItemRef): MemberKey {
  return `${ref.scanId}:${ref.nodeId}`;
}

/** Last path segment, whichever separator the scan recorded. */
export function fileName(displayPath: string): string {
  const cut = Math.max(displayPath.lastIndexOf("\\"), displayPath.lastIndexOf("/"));
  return cut === -1 ? displayPath : displayPath.slice(cut + 1);
}

export function isSelected(selection: Selection, file: DuplicateFile): boolean {
  return selection.get(file.groupId)?.has(memberKey(file)) ?? false;
}

export function selectedInGroup(selection: Selection, groupId: number): number {
  return selection.get(groupId)?.size ?? 0;
}

/** Every member of the group is selected. False for a group nothing is selected in. */
export function isFullySelected(selection: Selection, groupId: number): boolean {
  const group = selection.get(groupId);
  if (!group || group.size === 0) return false;
  const first = group.values().next().value;
  return first !== undefined && first.memberCount > 0 && group.size >= first.memberCount;
}

export function toggleMember(
  selection: Selection,
  file: DuplicateFile,
  memberCount: number,
): Selection {
  const key = memberKey(file);
  const group = new Map(selection.get(file.groupId) ?? []);
  if (group.has(key)) {
    group.delete(key);
  } else {
    group.set(key, {
      scanId: file.scanId,
      nodeId: file.nodeId,
      groupId: file.groupId,
      size: file.size,
      displayPath: file.displayPath,
      memberCount,
    });
  }
  const next = new Map(selection);
  if (group.size === 0) next.delete(file.groupId);
  else next.set(file.groupId, group);
  return next;
}

export function summarize(selection: Selection): SelectionSummary {
  let count = 0;
  let bytes = 0;
  for (const group of selection.values()) {
    for (const member of group.values()) {
      count += 1;
      bytes += member.size;
    }
  }
  return { count, groups: selection.size, bytes };
}

export function toItems(selection: Selection): OperationItemRef[] {
  const items: OperationItemRef[] = [];
  for (const group of selection.values()) {
    for (const member of group.values()) {
      items.push({ scanId: member.scanId, nodeId: member.nodeId });
    }
  }
  return items;
}

/** The `groups` context `operations::preview` uses for the every-copy warning. */
export function toPlanGroups(selection: Selection): OperationPlanGroup[] {
  const groups: OperationPlanGroup[] = [];
  for (const [groupId, group] of selection) {
    const members = [...group.values()];
    const memberCount = members[0]?.memberCount ?? 0;
    groups.push({
      groupId,
      memberCount,
      items: members.map((m) => ({ scanId: m.scanId, nodeId: m.nodeId })),
    });
  }
  return groups;
}

/** First selected member, for the quarantine-root suggestion. */
export function firstMember(selection: Selection): SelectedMember | undefined {
  for (const group of selection.values()) {
    for (const member of group.values()) return member;
  }
  return undefined;
}

interface SelectionState {
  runId: string | null;
  selection: Selection;
}

/**
 * Run-scoped selection. Derived, not synchronised: state remembers the run it
 * belongs to, and any other run reads as empty, so switching runs clears the
 * selection without an effect and without a render of stale ticks.
 */
export function useDuplicateSelection(runId: string | null) {
  const [state, setState] = useState<SelectionState>({ runId, selection: EMPTY_SELECTION });
  const selection = state.runId === runId ? state.selection : EMPTY_SELECTION;

  const toggle = useCallback(
    (file: DuplicateFile, memberCount: number) =>
      setState((prev) => ({
        runId,
        selection: toggleMember(
          prev.runId === runId ? prev.selection : EMPTY_SELECTION,
          file,
          memberCount,
        ),
      })),
    [runId],
  );
  const clear = useCallback(() => setState({ runId, selection: EMPTY_SELECTION }), [runId]);

  return { selection, toggle, clear };
}
```

- [ ] **Step 4: Run the tests**

```
pnpm vitest run src/features/duplicates/__tests__/selection.test.ts
pnpm typecheck
```

Expected: 5 tests pass; typecheck clean.

- [ ] **Step 5: Commit**

```
git add src/features/duplicates/selection.ts src/features/duplicates/__tests__/selection.test.ts
git commit -m "feat(duplicates): run-scoped member selection store"
```

---

### Task 4: Checkboxes in `GroupMembers`, badge and note in `GroupsView`, test flip

**Files:**

- Modify: `src/features/duplicates/components/GroupMembers.tsx`
- Modify: `src/features/duplicates/components/GroupsView.tsx`
- Modify: `src/features/duplicates/__tests__/duplicates.test.tsx` (test at lines 127–145)

This task compiles only together with Task 6's `DuplicatesPage` change (new required props on `GroupsView`). Do the test flip first, implement both components, then wire the page in Task 6 before running the page tests. To keep the typecheck green at the commit boundary, `GroupsView` gets the new props as **required** and `DuplicatesPage` passes them in the same commit — see Step 3's note.

- [ ] **Step 1: Flip the "no checkboxes" test and add the selection tests**

In `src/features/duplicates/__tests__/duplicates.test.tsx`, replace the test `"never offers to delete a duplicate or preselects a copy"` with:

```ts
it("preselects nothing, offers no select-all and never nominates a copy", async () => {
  const { backend } = recording(mock());
  const user = userEvent.setup();
  renderApp(backend, "#/duplicates");

  const setup = await screen.findByRole("region", { name: "New analysis" });
  await startWithNoMinimum(user, setup);
  await finishRun(backend);

  const groups = await screen.findByRole("region", { name: /confirmed groups/i });
  await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
  const table = within(groups).getByRole("table");

  // Members are selectable one at a time, and none is selected on load.
  const boxes = within(table).getAllByRole("checkbox");
  expect(boxes.length).toBeGreaterThan(1);
  for (const box of boxes) expect(box).toHaveAttribute("aria-checked", "false");
  expect(within(groups).queryByRole("checkbox", { name: /select all/i })).toBeNull();
  expect(within(table).queryAllByRole("radio")).toHaveLength(0);

  // No control selects more than one row.
  await user.click(boxes[0]!);
  expect(within(table).getAllByRole("checkbox", { checked: true })).toHaveLength(1);
  expect(screen.queryByRole("region", { name: "Selection actions" })).not.toBeNull();

  // And nothing in the results says which copy to remove.
  expect(within(groups).queryByText(/safe to delete/i)).toBeNull();
  expect(within(groups).queryByRole("button", { name: /delete duplicates?/i })).toBeNull();
  expect(within(groups).queryByRole("button", { name: /clean ?up/i })).toBeNull();
});

it("shows k of n selected on the group and notes when every copy is selected", async () => {
  const { backend } = recording(mock());
  const user = userEvent.setup();
  renderApp(backend, "#/duplicates");

  const setup = await screen.findByRole("region", { name: "New analysis" });
  await startWithNoMinimum(user, setup);
  await finishRun(backend);

  const groups = await screen.findByRole("region", { name: /confirmed groups/i });
  const header = within(groups).getAllByRole("button", { expanded: false })[0]!;
  const memberCount = Number(/(\d+) identical files/.exec(header.textContent ?? "")?.[1]);
  expect(memberCount).toBeGreaterThan(1);
  await user.click(header);
  const table = within(groups).getByRole("table");
  const boxes = within(table).getAllByRole("checkbox");

  await user.click(boxes[0]!);
  expect(within(groups).getByText(`1 of ${memberCount} selected`)).toBeVisible();
  expect(within(groups).queryByText(/every copy in this group/i)).toBeNull();

  for (const box of boxes.slice(1, memberCount)) await user.click(box);
  expect(within(groups).getByText(`${memberCount} of ${memberCount} selected`)).toBeVisible();
  expect(within(groups).getByText(/every copy in this group is selected/i)).toBeVisible();
});
```

The group members page size is 100 (`DUPLICATE_LIMITS.membersPageSize`), so every member of a mock group is on the first page.

- [ ] **Step 2: Run the file and watch the new tests fail**

```
pnpm vitest run src/features/duplicates/__tests__/duplicates.test.tsx
```

Expected: both new tests fail — `getAllByRole("checkbox")` finds nothing inside the table.

- [ ] **Step 3: Add the checkbox column to `GroupMembers`**

Replace `src/features/duplicates/components/GroupMembers.tsx` with:

```tsx
import { ErrorState } from "@/components/states";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { Skeleton } from "@/components/ui/skeleton";
import { formatCount } from "@/lib/formatting/number";
import type { DuplicateFile, PageRequest } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";
import { useState } from "react";

import { DUPLICATE_LIMITS, useDuplicateGroupFiles } from "../hooks";
import { fileName, isSelected, type Selection } from "../selection";

interface GroupMembersProps {
  runId: string;
  groupId: number;
  /** Members in the group, from the group row, so a full selection is recognisable. */
  memberCount: number;
  selection: Selection;
  onToggle: (file: DuplicateFile, memberCount: number) => void;
}

/**
 * Members of one group: full paths, owners and modification times so the user
 * can tell the copies apart, each with its own checkbox. Nothing is
 * preselected, there is no select-all, and nothing is marked "safe to delete"
 * — that judgement is the user's (PRD FR-805).
 */
export function GroupMembers({
  runId,
  groupId,
  memberCount,
  selection,
  onToggle,
}: GroupMembersProps) {
  const [pageIndex, setPageIndex] = useState(0);
  const page: PageRequest = {
    offset: pageIndex * DUPLICATE_LIMITS.membersPageSize,
    limit: DUPLICATE_LIMITS.membersPageSize,
  };
  const members = useDuplicateGroupFiles(runId, groupId, page);

  if (members.isPending) return <Skeleton className="h-24" />;
  if (members.isError) {
    return (
      <ErrorState
        compact
        error={toAppError(members.error)}
        title="Could not load group members"
        onRetry={() => void members.refetch()}
      />
    );
  }

  const items = members.data?.items ?? [];
  const total = members.data?.total ?? items.length;
  const pageCount = Math.max(1, Math.ceil(total / DUPLICATE_LIMITS.membersPageSize));

  return (
    <div className="flex flex-col gap-2">
      <div className="overflow-x-auto">
        <table className="w-full min-w-[36rem] text-xs">
          <caption className="sr-only">
            Files proven identical. Choose for yourself which copies to keep.
          </caption>
          <thead className="text-muted-foreground">
            <tr className="text-left">
              <th scope="col" className="w-8 py-1 pr-2 font-medium">
                <span className="sr-only">Select</span>
              </th>
              <th scope="col" className="py-1 pr-3 font-medium">
                Path
              </th>
              <th scope="col" className="py-1 pr-3 font-medium">
                Owner
              </th>
              <th scope="col" className="py-1 font-medium">
                Modified
              </th>
            </tr>
          </thead>
          <tbody>
            {items.map((file) => (
              <tr key={`${file.scanId}-${file.nodeId}`} className="border-t">
                <td className="py-1 pr-2 align-middle">
                  <Checkbox
                    checked={isSelected(selection, file)}
                    onCheckedChange={() => onToggle(file, memberCount)}
                    aria-label={`Select ${fileName(file.displayPath)}`}
                  />
                </td>
                <td className="max-w-0 py-1 pr-3">
                  <span className="block truncate font-mono" title={file.displayPath}>
                    {file.displayPath}
                  </span>
                </td>
                <td className="py-1 pr-3 whitespace-nowrap">{file.ownerSid ?? "—"}</td>
                <td className="py-1 whitespace-nowrap tabular-nums">
                  {file.modifiedAt ? new Date(file.modifiedAt).toLocaleString() : "—"}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {pageCount > 1 && (
        <div className="flex items-center justify-end gap-1">
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={pageIndex === 0}
            onClick={() => setPageIndex((i) => Math.max(0, i - 1))}
          >
            Prev
          </Button>
          <span className="text-muted-foreground min-w-[6rem] text-center text-xs tabular-nums">
            {formatCount(pageIndex + 1)} / {formatCount(pageCount)}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            disabled={pageIndex + 1 >= pageCount}
            onClick={() => setPageIndex((i) => i + 1)}
          >
            Next
          </Button>
        </div>
      )}
    </div>
  );
}
```

Radix Checkbox is a `<button role="checkbox">`, so Space on the focused control toggles it natively; no key handler is needed.

- [ ] **Step 4: Thread selection through `GroupsView` and add the badge and note**

In `src/features/duplicates/components/GroupsView.tsx`:

Add to the imports:

```tsx
import type { DuplicateFile, DuplicateGroup, PageRequest } from "@/lib/tauri";
import { isFullySelected, selectedInGroup, type Selection } from "../selection";
```

(replace the existing `import type { DuplicateGroup, PageRequest }` line).

Change the props:

```tsx
interface GroupsViewProps {
  runId: string;
  /** Results only settle once the analysis has finished. */
  ready: boolean;
  selection: Selection;
  onToggleMember: (file: DuplicateFile, memberCount: number) => void;
}

export function GroupsView({ runId, ready, selection, onToggleMember }: GroupsViewProps) {
```

Pass them on in the `items.map`:

```tsx
<GroupRow
  key={group.groupId}
  runId={runId}
  group={group}
  open={openGroup === group.groupId}
  selected={selectedInGroup(selection, group.groupId)}
  allCopies={isFullySelected(selection, group.groupId)}
  selection={selection}
  onToggleMember={onToggleMember}
  onToggle={() => setOpenGroup((current) => (current === group.groupId ? null : group.groupId))}
/>
```

Replace `GroupRow` with:

```tsx
function GroupRow({
  runId,
  group,
  open,
  selected,
  allCopies,
  selection,
  onToggleMember,
  onToggle,
}: {
  runId: string;
  group: DuplicateGroup;
  open: boolean;
  /** Members of this group in the selection. */
  selected: number;
  /** Every member is selected: worth a note, never a block (spec decision 5). */
  allCopies: boolean;
  selection: Selection;
  onToggleMember: (file: DuplicateFile, memberCount: number) => void;
  onToggle: () => void;
}) {
  const panelId = `dup-group-${group.groupId}`;
  return (
    <li>
      <button
        type="button"
        onClick={onToggle}
        aria-expanded={open}
        aria-controls={panelId}
        className="hover:bg-accent flex w-full items-center gap-2 px-3 py-2 text-left text-sm"
      >
        {open ? (
          <ChevronDown aria-hidden="true" className="size-4 shrink-0" />
        ) : (
          <ChevronRight aria-hidden="true" className="size-4 shrink-0" />
        )}
        <span className="min-w-0 flex-1">
          <span className="font-medium">
            {formatCount(group.memberCount)} identical files · {formatBytes(group.size)} each
          </span>
          <span className="text-muted-foreground block truncate font-mono text-[11px]">
            {group.contentHash.slice(0, 16)}…{group.verified && " · byte-verified"}
          </span>
        </span>
        {selected > 0 && (
          <span className="bg-secondary text-secondary-foreground shrink-0 rounded-full px-2 py-0.5 text-xs tabular-nums">
            {formatCount(selected)} of {formatCount(group.memberCount)} selected
          </span>
        )}
        <span className="shrink-0 text-right text-xs tabular-nums">
          <span className="block font-medium">{formatBytes(group.redundantBytes)}</span>
          <span className="text-muted-foreground block">recoverable</span>
        </span>
      </button>
      {allCopies && (
        <p role="note" className="text-warning-foreground dark:text-warning px-3 pb-2 text-xs">
          Every copy in this group is selected. If this operation removes files, nothing of this
          file stays where it is.
        </p>
      )}
      {open && (
        <div id={panelId} className="border-t px-3 py-2">
          <GroupMembers
            runId={runId}
            groupId={group.groupId}
            memberCount={group.memberCount}
            selection={selection}
            onToggle={onToggleMember}
          />
        </div>
      )}
    </li>
  );
}
```

The `text-warning-foreground dark:text-warning` classes are the ones `SelectionOperations` already uses for the Recycle/Quarantine buttons.

- [ ] **Step 5: Confirm the typecheck now fails only in `DuplicatesPage`**

```
pnpm typecheck
```

Expected: one error — `DuplicatesPage.tsx` renders `<GroupsView>` without `selection`/`onToggleMember`. Task 6 resolves it; proceed to Task 5 and Task 6 before committing this task together with Task 6 (single commit in Task 6, Step 6). Do **not** commit a red typecheck.

---

### Task 5: `SelectionOperations` becomes the bottom action bar

**Files:**

- Modify: `src/features/operations/components/SelectionOperations.tsx`
- Modify: `src/features/operations/index.ts`
- Modify: `src/features/explorer/components/FilesView.tsx` (lines 258–295)
- Test: `src/features/operations/__tests__/selection-bar.test.tsx`
- Keep green: `src/features/operations/__tests__/imported-scan-gate.test.tsx`, `operations.test.tsx`, `operation-started-announcement.test.tsx`, `src/features/explorer/__tests__/workspace.test.tsx`

- [ ] **Step 1: Write the failing bar test**

Create `src/features/operations/__tests__/selection-bar.test.tsx`:

```tsx
import { screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { renderWithProviders } from "@/features/explorer/__tests__/helpers";
import { SelectionOperations } from "@/features/operations";
import { MOCK_NOW, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

function mock() {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
  });
}

describe("selection action bar", () => {
  it("renders nothing for an empty selection", () => {
    const backend = mock();
    renderWithProviders(<SelectionOperations items={[]} initiatedBy="test" />, backend);
    expect(screen.queryByRole("region", { name: "Selection actions" })).toBeNull();
    backend.dispose();
  });

  it("is a labelled region with the summary, Clear and the operation group", async () => {
    const backend = mock();
    const user = userEvent.setup();
    const onClear = vi.fn();
    renderWithProviders(
      <SelectionOperations
        items={[
          { scanId: "scan-completed-01", nodeId: 1 },
          { scanId: "scan-completed-01", nodeId: 2 },
          { scanId: "scan-completed-01", nodeId: 3 },
        ]}
        initiatedBy="test"
        selectedBytes={3 * 1024 * 1024}
        groupCount={2}
        onClear={onClear}
      />,
      backend,
    );

    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("3 selected across 2 groups · 3.0 MiB")).toBeVisible();
    expect(within(bar).getByRole("group", { name: "File operations" })).toBeInTheDocument();

    // First appearance is announced through a live region that starts empty.
    expect(await within(bar).findByRole("status")).toHaveTextContent("Selection actions available");

    await user.click(within(bar).getByRole("button", { name: /clear/i }));
    expect(onClear).toHaveBeenCalledTimes(1);
    backend.dispose();
  });

  it("omits the groups clause and the size when it has neither", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-completed-01", nodeId: 1 }]}
        initiatedBy="test"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("1 selected")).toBeVisible();
    expect(within(bar).queryByRole("button", { name: /clear/i })).toBeNull();
    backend.dispose();
  });

  it("keeps the summary but swaps the actions for the explanation when blocked", () => {
    const backend = mock();
    renderWithProviders(
      <SelectionOperations
        items={[{ scanId: "scan-imported-01", nodeId: 1 }]}
        initiatedBy="test"
        disabledReason="it's an offline snapshot"
      />,
      backend,
    );
    const bar = screen.getByRole("region", { name: "Selection actions" });
    expect(within(bar).getByText("1 selected")).toBeVisible();
    expect(within(bar).queryByRole("group", { name: "File operations" })).toBeNull();
    expect(within(bar).getAllByRole("status")).toHaveLength(1);
    expect(within(bar).getByRole("status")).toHaveTextContent(/offline snapshot/i);
    backend.dispose();
  });
});
```

`formatBytes(3 * 1024 * 1024)` renders `3.0 MiB` (binary units, one fraction digit — `src/lib/formatting/bytes.ts`).

- [ ] **Step 2: Run it and watch it fail**

```
pnpm vitest run src/features/operations/__tests__/selection-bar.test.tsx
```

Expected: the region query fails (the component renders a `group`, not a region) and `selectedBytes`/`groupCount`/`onClear` are type errors.

- [ ] **Step 3: Restyle the component into the bar**

In `src/features/operations/components/SelectionOperations.tsx`:

Change the lucide import and React import:

```tsx
import {
  Archive,
  Copy,
  FolderInput,
  PencilLine,
  ShieldAlert,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import { useEffect, useState } from "react";
```

Add after the `@/components/ui/label` import:

```tsx
import { formatBytes } from "@/lib/formatting/bytes";
import { formatCount } from "@/lib/formatting/number";
```

Extend the `@/lib/tauri` type import with `OperationPlanGroup`:

```tsx
import type {
  OperationItemRef,
  OperationKind,
  OperationKindId,
  OperationPlanGroup,
  OperationPreview,
} from "@/lib/tauri";
```

Add, right after `NEEDS_DESTINATION`:

```tsx
/**
 * Why an imported scan's selection cannot be operated on (ADR-012 "Known
 * gaps"). Shared by the explorer and the duplicates view so the two never
 * drift. Finding duplicates only reads, so that stays available (#13).
 */
export const IMPORTED_SCAN_DISABLED_REASON =
  "it's an offline snapshot — its paths must be revalidated against this machine's live filesystem before anything can be moved, copied or deleted. Rescan this location to do that. You can still find duplicates in it.";

/**
 * Announces the bar the first time it appears. Mounted empty and filled in an
 * effect, like `RouteAnnouncer`: assistive technology does not reliably read
 * content a live region was created with.
 */
function SelectionAnnouncer() {
  const [message, setMessage] = useState("");
  useEffect(() => {
    setMessage("Selection actions available.");
  }, []);
  return (
    <div role="status" aria-live="polite" className="sr-only">
      {message}
    </div>
  );
}
```

Replace the props interface with:

```tsx
interface SelectionOperationsProps {
  items: readonly OperationItemRef[];
  /** Where the selection came from; recorded in the journal (PRD FR-906). */
  initiatedBy: string;
  /** A path from the selection, used to suggest a quarantine root. */
  contextPath?: string;
  /** Duplicate groups the items came from (duplicates view only). */
  groups?: readonly OperationPlanGroup[];
  /** Logical bytes of the selection, for the summary line. */
  selectedBytes?: number;
  /** Duplicate groups the selection spans, for the summary line. */
  groupCount?: number;
  /** Renders a Clear button when provided. */
  onClear?: () => void;
  onCompleted?: (operationId: string) => void;
  /**
   * When set, every action is disabled and this explanation is shown instead
   * (e.g. an imported scan: its paths have not been revalidated against this
   * machine's filesystem — see ADR-012 "Known gaps"). No reconciliation flow
   * is invented here; the selection is simply blocked.
   */
  disabledReason?: string;
}
```

Update the doc comment above the component to describe the bar:

```tsx
/**
 * The bottom action bar for a selection (UX_SPEC §12): "N selected across M
 * groups · size · Clear", then the actions. Rendered only while something is
 * selected, as a landmark region so it can be reached directly, and announced
 * once on appearance. The explorer and the duplicates view share it.
 *
 * Nothing here mutates anything: each button previews a plan, and the preview
 * dialog is what the user confirms. Recycle is offered only where a Recycle
 * Bin exists, and permanent delete is always a separate button — never a
 * fallback for a refused recycle.
 */
```

Change the destructuring to include the new props:

```tsx
export function SelectionOperations({
  items,
  initiatedBy,
  contextPath,
  groups,
  selectedBytes,
  groupCount,
  onClear,
  onCompleted,
  disabledReason,
}: SelectionOperationsProps) {
```

Replace the early `if (blocked) { return (<p role="status" ...>) }` block with an empty-selection guard (the blocked message moves into the bar):

```tsx
if (items.length === 0) return null;
```

In `start`, pass the groups through:

```tsx
    preview.mutate(
      {
        kind,
        items: [...items],
        collisionPolicy: DEFAULT_COLLISION_POLICY,
        initiatedBy,
        ...(groups && groups.length > 0 ? { groups: [...groups] } : {}),
      },
```

Build the summary just before the `return`:

```tsx
const summary = [
  `${formatCount(items.length)} selected${
    groupCount !== undefined
      ? ` across ${formatCount(groupCount)} group${groupCount === 1 ? "" : "s"}`
      : ""
  }`,
  ...(selectedBytes !== undefined ? [formatBytes(selectedBytes)] : []),
].join(" · ");
```

Replace the outer `<div className="flex flex-wrap items-center gap-1.5" role="group" aria-label="File operations">…</div>` and the following `{error && ...}` with:

```tsx
<div
  role="region"
  aria-label="Selection actions"
  className="bg-secondary text-secondary-foreground sticky bottom-0 z-30 -mx-1 flex flex-wrap items-center gap-2 rounded-md border px-3 py-1.5 text-xs shadow-md"
>
  <span className="font-medium">{summary}</span>
  {onClear && (
    <Button variant="ghost" size="sm" className="ml-auto h-7" onClick={onClear}>
      <X aria-hidden="true" /> Clear
    </Button>
  )}
  <div className="basis-full" />
  {blocked ? (
    <p role="status" className="text-muted-foreground text-xs">
      File operations are disabled for this scan: {disabledReason}
    </p>
  ) : (
    <>
      <SelectionAnnouncer />
      <div
        className="flex flex-wrap items-center gap-1.5"
        role="group"
        aria-label="File operations"
      >
        {/* the seven existing buttons, unchanged */}
      </div>
    </>
  )}
  {error && (
    <p role="alert" className="text-destructive basis-full text-xs">
      {error}
    </p>
  )}
</div>
```

Keep the seven `<Button>` elements exactly as they are inside the `role="group"` div. The `disabled` computation is unchanged; `blocked` still comes from `disabledReason !== undefined`.

`sticky bottom-0` rather than `fixed`: the bar is rendered last in each page's flow, so it sits at the bottom of the scroll container without covering content and without the page needing bottom padding. `OperationStartedAnnouncement` (fixed, `bottom-4`) never coexists with it — `onCompleted` clears the selection in the same render that starts the operation.

In `src/features/operations/index.ts`, change the `SelectionOperations` line to:

```ts
export {
  IMPORTED_SCAN_DISABLED_REASON,
  SelectionOperations,
} from "./components/SelectionOperations";
```

- [ ] **Step 4: Rewire the explorer's `FilesSection`**

In `src/features/explorer/components/FilesView.tsx`:

Change the operations import to:

```tsx
import { IMPORTED_SCAN_DISABLED_REASON, SelectionOperations } from "@/features/operations";
```

Remove `X` from the lucide import (it becomes unused) — the line becomes:

```tsx
import { ChevronLeft, ChevronRight, Columns3, Rows3 } from "lucide-react";
```

Replace the `return (<> {selectedIds.length > 0 && (<div role="status" ...>…</div>)} <FilesGrid … /> </>)` in `FilesSection` with:

```tsx
return (
  <>
    <FilesGrid
      rows={rows}
      sort={state.sort}
      onSortChange={(sort) => update({ sort, page: 0 })}
      columnVisibility={columnVisibility}
      onColumnVisibilityChange={onColumnVisibilityChange}
      selection={selection}
      onSelectionChange={setSelection}
      density={density}
      onActivate={onActivate}
      loading={loading}
      className={cn(loading && "opacity-80")}
    />
    {selectedIds.length > 0 && (
      <SelectionOperations
        items={selectedItems}
        initiatedBy="Scan workspace selection"
        contextPath={selectedRows[0]?.node.displayPath}
        selectedBytes={selectedRows.length > 0 ? selectedBytes : undefined}
        onClear={() => setSelection({})}
        onCompleted={() => setSelection({})}
        disabledReason={scan.source === "imported" ? IMPORTED_SCAN_DISABLED_REASON : undefined}
      />
    )}
  </>
);
```

If `formatBytes` and `formatCount` are now unused in `FilesView.tsx`, remove them from the imports (the lint gate fails on unused imports); `formatCount` is still used by the pager further down — check before removing.

- [ ] **Step 5: Run the new test and every test that touches the toolbar**

```
pnpm vitest run src/features/operations/__tests__/selection-bar.test.tsx
pnpm vitest run src/features/operations src/features/explorer
pnpm lint
pnpm typecheck
```

Expected: the bar test passes (4 tests). `imported-scan-gate.test.tsx` still passes: the isolated blocked render has exactly one `role="status"` (the explanation) and the workspace test still finds `/1 selected/`, `/file operations are disabled/` and `/revalidated against this machine/`. `operations.test.tsx` and `operation-started-announcement.test.tsx` still find `role="group"` `File operations`. `workspace.test.tsx` still finds `/1 selected/`, `/3 selected/`, and no `/selected/` after Escape. Typecheck reports only the `DuplicatesPage` error from Task 4 — fix it in Task 6 before committing.

- [ ] **Step 6: Commit (together with Task 6 if the typecheck is still red — see Task 6 Step 6)**

If Task 4 has not been started in this worktree, the typecheck is green here and this can be its own commit:

```
git add src/features/operations/components/SelectionOperations.tsx src/features/operations/index.ts src/features/explorer/components/FilesView.tsx src/features/operations/__tests__/selection-bar.test.tsx
git commit -m "feat(operations): selection actions move to a bottom action bar"
```

---

### Task 6: Wire `DuplicatesPage` — selection, bar, imported-scan gate

**Files:**

- Modify: `src/features/duplicates/DuplicatesPage.tsx`
- Test: `src/features/duplicates/__tests__/duplicates.test.tsx`

- [ ] **Step 1: Write the failing page-level tests**

Append to the `describe("duplicates workspace")` block in `src/features/duplicates/__tests__/duplicates.test.tsx`:

```ts
it("keeps the selection across group pages and totals it in the bottom bar", async () => {
  const { backend } = recording(mock());
  const user = userEvent.setup();
  renderApp(backend, "#/duplicates");

  const setup = await screen.findByRole("region", { name: "New analysis" });
  // Two scopes make enough groups to page at 50 per page in the mock.
  const scopes = within(setup).getAllByRole("checkbox");
  await user.click(scopes[0]!);
  if (scopes[1]) await user.click(scopes[1]);
  await user.selectOptions(within(setup).getByLabelText("Smallest file to consider"), "No minimum");
  await user.click(within(setup).getByRole("button", { name: /start analysis/i }));
  await finishRun(backend);

  const groups = await screen.findByRole("region", { name: /confirmed groups/i });
  const [first, second] = within(groups).getAllByRole("button", { expanded: false });
  await user.click(first!);
  const firstBoxes = within(within(groups).getByRole("table")).getAllByRole("checkbox");
  await user.click(firstBoxes[0]!);

  const bar = await screen.findByRole("region", { name: "Selection actions" });
  expect(within(bar).getByText(/^1 selected across 1 group · /)).toBeVisible();

  await user.click(second!);
  const secondBoxes = within(within(groups).getByRole("table")).getAllByRole("checkbox");
  await user.click(secondBoxes[0]!);
  expect(within(bar).getByText(/^2 selected across 2 groups · /)).toBeVisible();

  // Paging away and back does not lose the ticks.
  const next = within(groups).queryByRole("button", { name: "Next" });
  if (next) {
    await user.click(next);
    await user.click(within(groups).getByRole("button", { name: "Prev" }));
    expect(within(bar).getByText(/^2 selected across 2 groups · /)).toBeVisible();
  }

  // The bar carries the same actions the explorer offers, and Clear empties it.
  expect(within(bar).getByRole("group", { name: "File operations" })).toBeInTheDocument();
  await user.click(within(bar).getByRole("button", { name: /clear/i }));
  await waitFor(() =>
    expect(screen.queryByRole("region", { name: "Selection actions" })).toBeNull(),
  );
});

it("clears the selection when the user switches to another analysis", async () => {
  const { backend } = recording(mock());
  const user = userEvent.setup();
  renderApp(backend, "#/duplicates");

  const setup = await screen.findByRole("region", { name: "New analysis" });
  await startWithNoMinimum(user, setup);
  await finishRun(backend);
  await startWithNoMinimum(user, setup);
  await finishRun(backend);

  const groups = await screen.findByRole("region", { name: /confirmed groups/i });
  await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
  await user.click(within(within(groups).getByRole("table")).getAllByRole("checkbox")[0]!);
  expect(await screen.findByRole("region", { name: "Selection actions" })).toBeVisible();

  const picker = screen.getByLabelText("Choose a duplicate analysis");
  const other = [...picker.querySelectorAll("option")].find(
    (o) => o.value !== (picker as HTMLSelectElement).value,
  )!;
  await user.selectOptions(picker, other.value);
  await waitFor(() =>
    expect(screen.queryByRole("region", { name: "Selection actions" })).toBeNull(),
  );
});
```

`startWithNoMinimum` ticks the first scope checkbox; on the second call that scope is already ticked, so the second `user.click` unticks it and Start stays disabled. Make the helper idempotent — replace its first line with:

```ts
const box = within(setup).getAllByRole("checkbox")[0]!;
if (box.getAttribute("aria-checked") !== "true") await user.click(box);
```

- [ ] **Step 2: Run the file and watch the new tests fail**

```
pnpm vitest run src/features/duplicates/__tests__/duplicates.test.tsx
```

Expected: typecheck error from `GroupsView` props (Task 4) and, at runtime, no `Selection actions` region.

- [ ] **Step 3: Wire the page**

Replace `src/features/duplicates/DuplicatesPage.tsx` with:

```tsx
import { useMemo, useState } from "react";

import { ErrorState } from "@/components/states";
import { NativeSelect } from "@/components/ui/native-select";
import { Skeleton } from "@/components/ui/skeleton";
import { IMPORTED_SCAN_DISABLED_REASON, SelectionOperations } from "@/features/operations";
import { useScans } from "@/features/scans/hooks";
import type { DuplicateRunConfig } from "@/lib/tauri";
import { isActiveDuplicateRun, toAppError } from "@/lib/tauri";

import { FailuresView } from "./components/FailuresView";
import { GroupsView } from "./components/GroupsView";
import { RunProgress } from "./components/RunProgress";
import { RunSetup } from "./components/RunSetup";
import {
  useCancelDuplicateRun,
  useDeleteDuplicateRun,
  useDuplicateEvents,
  useDuplicateRun,
  useDuplicateRuns,
  useStartDuplicateRun,
} from "./hooks";
import { firstMember, summarize, toItems, toPlanGroups, useDuplicateSelection } from "./selection";

/**
 * Duplicate workspace (UX_SPEC §10): choose scopes, run the staged analysis,
 * read the confirmed groups and what could be recovered, then pick members
 * by hand and act on them with the same operations the explorer offers.
 *
 * Two things this screen deliberately does not do: start on its own, and
 * nominate a copy for deletion.
 */
export function DuplicatesPage() {
  const scans = useScans();
  const runs = useDuplicateRuns();
  const start = useStartDuplicateRun();
  const cancel = useCancelDuplicateRun();
  const remove = useDeleteDuplicateRun();
  const [pinnedRunId, setPinnedRunId] = useState<string | null>(null);
  useDuplicateEvents();

  const list = runs.data ?? [];
  // Derived, not synchronised: follow the newest run until the user pins one,
  // and fall back to the newest again if the pinned run is deleted.
  const selectedRunId =
    pinnedRunId !== null && list.some((r) => r.runId === pinnedRunId)
      ? pinnedRunId
      : (list[0]?.runId ?? null);

  const run = useDuplicateRun(selectedRunId);
  const active = list.some(isActiveDuplicateRun);
  const current = run.data;
  const ready = current !== undefined && !isActiveDuplicateRun(current);

  const { selection, toggle, clear } = useDuplicateSelection(selectedRunId);
  const summary = summarize(selection);
  const items = useMemo(() => toItems(selection), [selection]);
  const planGroups = useMemo(() => toPlanGroups(selection), [selection]);
  // Imported scans are read-only for file operations (ADR-012); a duplicate
  // run only reads, so the selection is offered but its actions are blocked.
  const importedScanIds = useMemo(
    () => new Set((scans.data ?? []).filter((s) => s.source === "imported").map((s) => s.scanId)),
    [scans.data],
  );
  const touchesImported = items.some((item) => importedScanIds.has(item.scanId));

  const onStart = (config: DuplicateRunConfig) =>
    start.mutate(config, { onSuccess: (started) => setPinnedRunId(started.runId) });

  return (
    <div className="mx-auto flex max-w-[1600px] flex-col gap-6">
      <div>
        <h2 className="text-lg font-semibold tracking-tight">Duplicates</h2>
        <p className="text-muted-foreground text-sm">
          Staged analysis: files are grouped by size, sampled, then hashed. Only files with
          identical contents are reported — matching names and sizes are never enough.
        </p>
      </div>

      {scans.isPending && <Skeleton className="h-48" />}
      {scans.isError && (
        <ErrorState error={toAppError(scans.error)} onRetry={() => void scans.refetch()} />
      )}
      {scans.isSuccess && (
        <RunSetup
          scans={scans.data}
          busy={start.isPending}
          disabledReason={
            active
              ? "An analysis is already running; cancel it before starting another."
              : undefined
          }
          onStart={onStart}
        />
      )}

      {start.isError && (
        <ErrorState error={toAppError(start.error)} title="Could not start the analysis" />
      )}

      {list.length > 1 && (
        <label className="flex items-center gap-2 text-sm">
          <span className="text-muted-foreground">Analysis</span>
          <NativeSelect
            aria-label="Choose a duplicate analysis"
            className="max-w-md"
            value={selectedRunId ?? ""}
            onChange={(e) => setPinnedRunId(e.target.value)}
          >
            {list.map((item) => (
              <option key={item.runId} value={item.runId}>
                {new Date(item.startedAt).toLocaleString()} — {item.scopeSummary}
              </option>
            ))}
          </NativeSelect>
        </label>
      )}

      {run.isError && (
        <ErrorState
          error={toAppError(run.error)}
          title="Could not load the analysis"
          onRetry={() => void run.refetch()}
        />
      )}

      {current && (
        <>
          <RunProgress
            run={current}
            busy={cancel.isPending || remove.isPending}
            onCancel={() => cancel.mutate(current.runId)}
            onDelete={() => remove.mutate(current.runId)}
          />
          <GroupsView
            runId={current.runId}
            ready={ready}
            selection={selection}
            onToggleMember={toggle}
          />
          <FailuresView runId={current.runId} ready={ready} />
        </>
      )}

      {summary.count > 0 && (
        <SelectionOperations
          items={items}
          groups={planGroups}
          initiatedBy="Duplicates selection"
          contextPath={firstMember(selection)?.displayPath}
          selectedBytes={summary.bytes}
          groupCount={summary.groups}
          onClear={clear}
          onCompleted={clear}
          disabledReason={touchesImported ? IMPORTED_SCAN_DISABLED_REASON : undefined}
        />
      )}
    </div>
  );
}
```

- [ ] **Step 4: Run the duplicates suite and the typecheck**

```
pnpm vitest run src/features/duplicates
pnpm typecheck
pnpm lint
```

Expected: all duplicates tests pass (the original four, minus the replaced one, plus the four added in Tasks 4 and 6, plus the selection unit tests); typecheck and lint clean.

- [ ] **Step 5: Run the accessibility suite**

```
pnpm vitest run src/app/__tests__/accessibility.test.tsx
```

Expected: pass. If axe flags the checkbox column header, the `sr-only` "Select" text in the `<th>` is what gives it a name — confirm it is present.

- [ ] **Step 6: Commit**

If Task 4 and Task 5 were left uncommitted because of the shared typecheck, commit them now in dependency order, then this task:

```
git add src/features/operations/components/SelectionOperations.tsx src/features/operations/index.ts src/features/explorer/components/FilesView.tsx src/features/operations/__tests__/selection-bar.test.tsx
git commit -m "feat(operations): selection actions move to a bottom action bar"

git add src/features/duplicates/components/GroupMembers.tsx src/features/duplicates/components/GroupsView.tsx src/features/duplicates/DuplicatesPage.tsx src/features/duplicates/__tests__/duplicates.test.tsx
git commit -m "feat(duplicates): select group members and act on them"
```

(If Task 5 already committed on its own, run only the second `git add`/`git commit`.)

---

### Task 7: Imported scans in the run scope picker

**Files:**

- Modify: `src/features/duplicates/components/RunSetup.tsx` (eligible list at lines 41–46; scope list at lines 92–110)
- Test: `src/features/duplicates/__tests__/duplicates.test.tsx`

`RunSetup` filters only on `isActiveScan`, and neither `commands/duplicates.rs::start` nor `DuplicateManager::start` checks `ScanSource`, so an imported scan is already startable in code. What is missing is (a) a test that proves it and keeps it that way, and (b) a visible hint in the picker that the scan is an imported snapshot, since the explorer badges it and the duplicates view otherwise gives no clue why later operations on it are blocked.

- [ ] **Step 1: Write the failing test**

Append to `duplicates.test.tsx`:

```ts
it("lets an imported scan start an analysis and labels it as a snapshot", async () => {
  const { backend } = recording(mock());
  const user = userEvent.setup();
  renderApp(backend, "#/duplicates");

  const setup = await screen.findByRole("region", { name: "New analysis" });
  const imported = within(setup).getByRole("checkbox", {
    name: /include imported: fs03 finance/i,
  });
  expect(within(setup).getByText("imported snapshot")).toBeVisible();

  await user.click(imported);
  await user.selectOptions(within(setup).getByLabelText("Smallest file to consider"), "No minimum");
  await user.click(within(setup).getByRole("button", { name: /start analysis/i }));
  await waitFor(async () => expect((await backend.listDuplicateRuns()).length).toBe(1));
  await finishRun(backend);

  expect(await screen.findByRole("region", { name: /confirmed groups/i })).toBeVisible();

  // The run reads; operating on its members does not.
  const groups = screen.getByRole("region", { name: /confirmed groups/i });
  await user.click(within(groups).getAllByRole("button", { expanded: false })[0]!);
  await user.click(within(within(groups).getByRole("table")).getAllByRole("checkbox")[0]!);
  const bar = await screen.findByRole("region", { name: "Selection actions" });
  expect(within(bar).queryByRole("group", { name: "File operations" })).toBeNull();
  expect(within(bar).getByRole("status")).toHaveTextContent(/still find duplicates in it/i);
});
```

The mock seed names the imported scan "Imported: FS03 Finance (Q2 snapshot)" (`src/lib/backend/mock/seed.ts` line 140).

- [ ] **Step 2: Run it and watch it fail**

```
pnpm vitest run src/features/duplicates/__tests__/duplicates.test.tsx -t "imported scan"
```

Expected: `getByText("imported snapshot")` fails — the picker shows the name and size only. If the checkbox itself is absent, the mock `listScans` is hiding it; the assertion pinpoints which.

- [ ] **Step 3: Label imported scans in the picker**

In `src/features/duplicates/components/RunSetup.tsx`, replace the `<label>` body inside `eligible.map` with:

```tsx
<label className="hover:bg-accent flex items-center gap-2 rounded-md px-2 py-1.5 text-sm">
  <Checkbox
    checked={selected.includes(scan.scanId)}
    onCheckedChange={() => toggle(scan.scanId)}
    aria-label={`Include ${scan.displayName}`}
  />
  <span className="min-w-0 flex-1 truncate">{scan.displayName}</span>
  {scan.source === "imported" && (
    <span className="text-muted-foreground shrink-0 text-xs">imported snapshot</span>
  )}
  <span className="text-muted-foreground shrink-0 text-xs tabular-nums">
    {formatBytes(scan.logicalBytes)}
  </span>
</label>
```

And extend the scopes help text so the reason is stated where the choice is made:

```tsx
<p className="text-muted-foreground text-xs">
  Select one or more scans. A group may span every scope you pick. Imported snapshots can be
  analysed; acting on their files needs a rescan first.
</p>
```

- [ ] **Step 4: Run the test**

```
pnpm vitest run src/features/duplicates/__tests__/duplicates.test.tsx
```

Expected: all pass, including the new one. If the mock's imported scan yields no groups (its tree has no same-size same-bucket files at "No minimum"), the test's `findByRole("region", { name: /confirmed groups/i })` will time out: in that case check `query.duplicateCandidates("scan-imported-01", null, 1)` in a quick `vitest` REPL and, if empty, tick the completed scan too (`/include .*archive/i` or whichever local scan the first test uses) so the run has groups; the imported member gate then needs a member whose `scanId` is the imported one — pick the group whose table row `title` starts with `\\fs03.corp.example`.

- [ ] **Step 5: Commit**

```
git add src/features/duplicates/components/RunSetup.tsx src/features/duplicates/__tests__/duplicates.test.tsx
git commit -m "feat(duplicates): let imported snapshots start an analysis"
```

---

### Task 8: Documentation — PRD AT-08, UX_SPEC §10 and §12, ACCESSIBILITY.md

**Files:**

- Modify: `PRD.md` (line 1009)
- Modify: `UX_SPEC.md` (§10 at lines 239–264; §12 at lines 294–316)
- Modify: `docs/ACCESSIBILITY.md` (after the "Files grid" table, before "### Dialogs and batch operations" at line 141)

- [ ] **Step 1: Amend AT-08**

In `PRD.md`, replace line 1009:

```
Export a completed scan, delete its local app copy, import exported package, and reproduce summary/filters/duplicate metadata.
```

with:

```
Export a completed scan, delete its local app copy, import the exported package, re-run duplicates, and reproduce summary, filters and duplicate results.
```

- [ ] **Step 2: Amend UX_SPEC §10**

In `UX_SPEC.md`, after the `Group:` bullet list (ending `- path comparison.`) and before `No default "delete duplicates" one-click action.`, insert:

```
Selection:

- one checkbox per member (`aria-label="Select <name>"`); Space toggles the focused row;
- selection spans every group and every page of the run; switching runs clears it;
- group header shows "k of n selected";
- no group-level or run-level select-all; nothing preselected (FR-805);
- the bottom action bar (§12) shows "N selected across M groups · size · Clear" and the operations;
- selecting every copy in a group shows an inline note under the group and a preview warning; nothing blocks.

Imported snapshots appear in the scope picker (an analysis only reads); file operations on their members stay disabled until the location is rescanned (ADR-012).
```

- [ ] **Step 3: Amend UX_SPEC §12**

In `UX_SPEC.md`, after `## 12. Operations UX` and before `### Preview drawer/modal`, insert:

```
### Bottom action bar

The house pattern for every selectable view (Files table, Duplicates). A
`role="region"` landmark labelled "Selection actions", rendered only while the
selection is non-empty, pinned to the bottom of the view:

- summary first: "N selected across M groups · size" (the groups clause only where groups exist);
- Clear;
- then the operation buttons in the danger hierarchy below;
- announced once on first appearance through a polite live region that starts empty;
- for an imported snapshot the buttons are replaced by the explanation, which ends "You can still find duplicates in it."

No top or sticky-header toolbar remains.
```

- [ ] **Step 4: Record the keyboard behaviour in ACCESSIBILITY.md**

In `docs/ACCESSIBILITY.md`, insert before `### Dialogs and batch operations`:

```
### Selection action bar (Files grid and Duplicates)

`role="region"` labelled "Selection actions", mounted only while something is
selected, so landmark navigation reaches it directly. Its first appearance is
spoken through a polite `role="status"` region that starts empty and is filled
in an effect ("Selection actions available.") — the same mount-empty rule as
the route announcer. The summary text ("N selected across M groups · size") is
plain text, not a live region, so ticking a fifth row is not read out as a
whole sentence each time.

### Duplicate group members

Each member row carries one Radix checkbox named "Select <file name>". No
control selects more than one row: there is no select-all at group or run
level and nothing is checked on load (PRD FR-805).

| Key   | Behaviour                                           |
| ----- | --------------------------------------------------- |
| Tab   | Moves between member checkboxes and the pager       |
| Space | Toggles the focused member                          |

The group header shows "k of n selected" as text; when every member is
selected a `role="note"` under the header says so. Neither is a live region.
```

- [ ] **Step 5: Format check and commit**

```
pnpm format:check
```

Expected: clean (Prettier covers Markdown in this repo; if it reports the new blocks, run `pnpm format` and re-check).

```
git add PRD.md UX_SPEC.md docs/ACCESSIBILITY.md
git commit -m "docs: bottom action bar, duplicate selection, and AT-08 with a re-run"
```

---

### Task 9: Full gate

**Files:** none new.

- [ ] **Step 1: Run the gate**

```
pnpm check
```

Expected: lint, typecheck, vitest, format check, rustfmt, clippy and `cargo test --workspace` all pass. Windows-only code (`operations/windows.rs`) compiles only in CI — untouched by this PR.

- [ ] **Step 2: Real-browser sanity pass (per `memory/browser-verification.md`)**

```
pnpm dev
```

Open `#/duplicates` with the mock backend: start an analysis with "No minimum", open a group, tick two members, confirm the bar appears at the bottom with "2 selected across 1 group · …", page the groups list and back, confirm the ticks persist, tick every member of one group, confirm the inline note and — via Permanent delete → preview — the "Every copy in 1 duplicate group is selected…" warning, then Cancel the preview. Open `#/scans/scan-completed-01/files`, select rows, confirm the same bar. Nothing to commit from this step.

- [ ] **Step 3: Push and open the PR**

```
git push -u origin feat/9-13-duplicate-selection
gh pr create --title "feat(duplicates): select members and act on them" --body "Closes #9, closes #13. Spec: docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md §4–5. Plan: docs/superpowers/plans/2026-08-30-pr3-duplicate-selection.md"
```

---

## Spec coverage

| Spec requirement (§4–§5)                                                                                                                                                                  | Task                                                                                                       |
| ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| §4 Store: selection keyed by run id, `Map<groupId, Map<member, {scanId, nodeId, size, name}>>`, switching runs clears it                                                                  | Task 3 (module + hook), Task 6 (page owns it)                                                              |
| §4 Store: paging re-renders checkboxes from the map; selection survives paging                                                                                                            | Task 3 (pure map), Task 4 (`GroupMembers` reads it), Task 6 test "keeps the selection across group pages"  |
| §4 Rows: leading checkbox column, `aria-label="Select <name>"`, Space toggles                                                                                                             | Task 4                                                                                                     |
| §4 Rows: group header shows "k of n selected"                                                                                                                                             | Task 4                                                                                                     |
| §4 Rows: no group-level or run-level select-all; nothing preselected (FR-805)                                                                                                             | Task 4 (test flip asserts both)                                                                            |
| §4 Bar: `SelectionOperations` is a bottom action bar, `role="region"` `aria-label="Selection actions"`, rendered only when non-empty                                                      | Task 5                                                                                                     |
| §4 Bar: "N selected across M groups · size · Clear" then operation buttons                                                                                                                | Task 5 (summary), Task 6 (groups/bytes/Clear wired)                                                        |
| §4 Bar: same imported-scan `disabledReason` gate                                                                                                                                          | Task 5 (`IMPORTED_SCAN_DISABLED_REASON`), Task 6 (`touchesImported`), Task 7 test                          |
| §4 Bar: explorer picks up the bottom bar by sharing the component; explorer tests keep passing                                                                                            | Task 5 (FilesView rewire + suite run)                                                                      |
| §4 Bar: first appearance announced via the existing live-region mechanism                                                                                                                 | Task 5 (`SelectionAnnouncer`, mount-empty like `RouteAnnouncer`)                                           |
| §4 All-copies: plan gains optional `groups: [{groupId, memberCount}]`                                                                                                                     | Task 1 (Rust `PlanGroup`), Task 2 (TS `OperationPlanGroup`), Task 3 (`toPlanGroups`), Task 5 (passthrough) |
| §4 All-copies: `operations::preview` counts selected per group and adds the every-copy warning; nothing blocks                                                                            | Task 1 (`fully_selected_groups`, `describe`), Task 2 (mock parity)                                         |
| §4 All-copies: inline note under a fully-selected group, derived client-side                                                                                                              | Task 3 (`isFullySelected`), Task 4 (`role="note"` in `GroupRow`)                                           |
| §4 Test change: "no checkboxes" becomes "none checked on load, no control selects more than one row"                                                                                      | Task 4 Step 1                                                                                              |
| §5 Duplicates "New run" scope picker accepts imported scans                                                                                                                               | Task 7                                                                                                     |
| §5 Explorer imported-scan `disabledReason` adds "You can still find duplicates in it."                                                                                                    | Task 5 (constant), Task 7 (asserted)                                                                       |
| §5 PRD AT-08 amended                                                                                                                                                                      | Task 8 Step 1                                                                                              |
| §8 Docs: UX_SPEC §10 (duplicate selection) and §12 (bottom action bar is the house pattern)                                                                                               | Task 8 Steps 2–3                                                                                           |
| §7 Testing: Rust every-copy counting; frontend selection across pages, bar totals, no preselection, no select-all, explorer still works, imported scan can start a run; full `pnpm check` | Tasks 1, 4, 5, 6, 7, 9                                                                                     |
| ACCESSIBILITY.md records the new keyboard surface                                                                                                                                         | Task 8 Step 4                                                                                              |
