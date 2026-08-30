# PR 2 — Native destination picker — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The destination prompt that `SelectionOperations` opens for copy, move, archive and quarantine gains an **Edit…** button beside its text field. The button opens the native folder picker (copy / move / quarantine) or the native save dialog (archive, default file name `<selection>.zip`), a pick replaces the field value, a cancel leaves it untouched, a plugin error is shown in the prompt and the field stays usable, and a typed path is still validated exactly as before by `operations::plan`. ADR-010 stops calling the picker deferred; UX_SPEC §12 describes the prompt and the picker. Closes issue #7; spec section 3 of `docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md`.

**Architecture:** PR 1 (`feat(settings): file-operation defaults and per-share quarantine roots`) already ships the Rust `pick_destination` command on the initialised `tauri-plugin-dialog`, its `start_dir` chain, the TS wrapper and the mock. PR 2 is frontend-only: a pure module `src/features/operations/destination.ts` decides which picker a prompt kind gets and what `startIn` to send (field value, else the prefilled default; for archive, with the default file name appended so the save dialog has something to show); a `usePickDestination` mutation in `hooks.ts` calls `backend.pickDestination`; a small `DestinationPickerButton` component renders the accessible button and routes success / cancel / failure to callbacks; `SelectionOperations` mounts it beside the existing `Input` and keeps every other prompt behaviour. Errors use the same `AppError` message pattern the component already uses for preview/execute failures (`role="alert"`), rendered inside the prompt so the modal does not hide it.

**Tech Stack:** React 19 + TypeScript strict, TanStack Query (`useMutation`), shadcn `Button`/`Input`/`Label`/`Dialog`, lucide icons, vitest + Testing Library (`renderWithProviders` from `src/features/explorer/__tests__/helpers.tsx`, `createMockBackend`), Rust/Tauri 2 only for the Task 1 verification.

---

## Assumptions inherited from PR 1

Stated here so a worker can check them in Task 1 rather than discover them mid-task.

| Item                      | Assumed shape (from PR 1)                                                                                                                                                                                                                                                        |
| ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Rust command              | `#[tauri::command] pub async fn pick_destination(app: AppHandle<R>, kind: PickKind /* "folder" \| "archive" */, start_in: Option<String>) -> AppResult<Option<String>>` in `src-tauri/src/commands/operations.rs`, registered in `src-tauri/src/lib.rs`                          |
| Rust start directory      | pure `fn start_dir(...)` in the same module: current value if it is an existing directory → relevant Settings default → OS default. Existence checks live there, **not** in the frontend.                                                                                        |
| Archive default file name | For `kind == "archive"`, `start_in` may name a **file** (`…\selection.zip`); the command opens the dialog in its parent directory and passes the file name to `set_file_name(...)`. Task 1 verifies this and adds it if PR 1 did not.                                            |
| TS wrapper                | `export function pickDestination(kind: "folder" \| "archive", startIn?: string): Promise<string \| null>` in `src/lib/tauri/commands/operations.ts`; `COMMANDS.pickDestination = "pick_destination"` in `src/lib/tauri/invoke.ts`                                                |
| Backend contract          | `pickDestination(kind: "folder" \| "archive", startIn?: string): Promise<string \| null>` on `OmniSpaceBackend` (`src/lib/backend/types.ts`), wired in `src/lib/backend/tauri.ts` and `src/lib/backend/mock/index.ts` (mock body in `src/lib/backend/mock/operations.ts`)        |
| Prompt prefill            | `SelectionOperations.openPrompt` prefills copy/move from `operations.copyMoveDestination`, archive from `operations.archiveFolder`, quarantine from `resolve_quarantine_roots`. The prompt state is still `{ kind: OperationKindId; value: string }` (plus whatever PR 1 added). |

`null` from `pickDestination` means the user cancelled. A rejected promise carries an `AppErrorException` (plugin failure).

---

## File structure

| Path                                                                   | Action                                                                     | Responsibility                                                                                                                         |
| ---------------------------------------------------------------------- | -------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------- |
| `src/features/operations/destination.ts`                               | Create                                                                     | Pure helpers: which picker a prompt kind gets, the `<selection>.zip` name, and the `startIn` to send. No React, no backend.            |
| `src/features/operations/__tests__/destination.test.ts`                | Create                                                                     | Unit tests for the helpers above.                                                                                                      |
| `src/features/operations/hooks.ts`                                     | Modify                                                                     | Add `usePickDestination` (a `useMutation` over `backend.pickDestination`).                                                             |
| `src/features/operations/components/DestinationPickerButton.tsx`       | Create                                                                     | The **Edit…** button: accessible name per picker kind, disabled while a dialog is open, routes pick / cancel / error to callbacks.     |
| `src/features/operations/__tests__/destination-picker-button.test.tsx` | Create                                                                     | RTL tests for the button in isolation (name, pending state, callbacks).                                                                |
| `src/features/operations/components/SelectionOperations.tsx`           | Modify                                                                     | Mount the button beside the prompt's `Input`; keep `prefilled` in prompt state; show picker errors inside the prompt.                  |
| `src/features/operations/__tests__/operations.test.tsx`                | Modify                                                                     | End-to-end prompt tests: pick replaces the field, cancel leaves it, error is shown and typed paths still submit, archive default name. |
| `docs/adr/ADR-010-manual-file-operations.md`                           | Modify                                                                     | Dated revision section: the picker is no longer deferred; how it is reached.                                                           |
| `UX_SPEC.md` (§12)                                                     | Modify                                                                     | "Destination prompt" subsection: text field + Edit…, picker kinds, start directory, cancel/error behaviour.                            |
| `src-tauri/src/commands/operations.rs`                                 | Verify (modify only if Task 1 finds the archive file name is not honoured) | Archive save dialog uses the file-name component of `start_in`.                                                                        |

---

### Task 1: Verify the PR 1 picker surface and the archive file-name contract

**Files:**

- Verify: `src-tauri/src/commands/operations.rs`, `src-tauri/src/lib.rs`
- Verify: `src/lib/tauri/commands/operations.ts`, `src/lib/tauri/invoke.ts`, `src/lib/backend/types.ts`, `src/lib/backend/tauri.ts`, `src/lib/backend/mock/index.ts`, `src/lib/backend/mock/operations.ts`
- Modify (only if the grep in Step 2 shows no `set_file_name` in the archive branch): `src-tauri/src/commands/operations.rs`

- [ ] **Step 1: Confirm the branch and that PR 1 is merged under you**

```bash
cd /Users/adommeti/source/omnispace
git status --short
git log --oneline -5
git log --oneline --grep="file-operation defaults" -1
```

Expected: a clean tree; the last command prints PR 1's merge/squash commit. If it prints nothing, stop — this plan is built on PR 1 and must be executed on a branch that contains it.

- [ ] **Step 2: Grep for every name this plan relies on**

```bash
cd /Users/adommeti/source/omnispace
grep -n "pick_destination\|fn start_dir\|PickKind\|set_file_name" src-tauri/src/commands/operations.rs src-tauri/src/lib.rs
grep -n "pickDestination\|pick_destination" src/lib/tauri/commands/operations.ts src/lib/tauri/invoke.ts src/lib/backend/types.ts src/lib/backend/tauri.ts src/lib/backend/mock/index.ts src/lib/backend/mock/operations.ts
```

Expected: every file in the second command has at least one hit; the first command shows `pub async fn pick_destination`, `fn start_dir`, the `PickKind` enum and the `generate_handler!` registration in `lib.rs`.

If PR 1 used different names (for example `pickFolder`/`pickArchiveFile`, or `choose_destination`), do **not** rename PR 1's code. Instead substitute PR 1's names for `pickDestination` / `pick_destination` throughout the rest of this plan before continuing; the shapes assumed above are what matter, and every later task calls the backend only through `backend.pickDestination(kind, startIn)`.

- [ ] **Step 3: Check that the archive branch honours a file name in `start_in`**

```bash
cd /Users/adommeti/source/omnispace
sed -n "$(grep -n 'pub async fn pick_destination' src-tauri/src/commands/operations.rs | cut -d: -f1),+45p" src-tauri/src/commands/operations.rs
```

Expected: in the `PickKind::Archive` arm the dialog builder chain contains `.set_file_name(...)` fed from the file-name component of `start_in`, and `.set_directory(...)` fed from `start_dir(...)` over its parent. If it does, skip to Step 7.

- [ ] **Step 4: (only if Step 3 found no `set_file_name`) Write the failing Rust unit test**

Append inside the existing `#[cfg(test)] mod tests { ... }` block at the bottom of `src-tauri/src/commands/operations.rs` (create the block if the module has none):

```rust
    #[test]
    fn archive_file_name_is_taken_from_a_zip_start_in() {
        assert_eq!(
            archive_file_name(Some("D:\\out\\report.zip")),
            Some("report.zip".to_string())
        );
        assert_eq!(archive_file_name(Some("report.zip")), Some("report.zip".to_string()));
        assert_eq!(archive_file_name(Some("D:\\out")), None);
        assert_eq!(archive_file_name(Some("D:\\out\\")), None);
        assert_eq!(archive_file_name(None), None);
    }
```

- [ ] **Step 5: Run it and watch it fail to compile**

```bash
cd /Users/adommeti/source/omnispace/src-tauri && cargo test --workspace archive_file_name_is_taken 2>&1 | tail -20
```

Expected: `error[E0425]: cannot find function `archive_file_name``.

- [ ] **Step 6: Add the helper and call it from the archive arm**

Add above the `#[tauri::command]` for `pick_destination` in `src-tauri/src/commands/operations.rs`:

```rust
/// The file-name half of an archive `start_in`. The frontend sends
/// `<folder>\<selection>.zip` so the save dialog can open in the folder with
/// the name filled in; a value that is not a `.zip` file is a folder only.
fn archive_file_name(start_in: Option<&str>) -> Option<String> {
    let path = std::path::Path::new(start_in?);
    let name = path.file_name()?.to_str()?;
    if name.to_ascii_lowercase().ends_with(".zip") {
        Some(name.to_string())
    } else {
        None
    }
}
```

In the `PickKind::Archive` arm, compute the directory from the **parent** when a file name is present and pass the name to the builder. The arm should read (keep PR 1's `start_dir` call and arguments exactly as they are; only the two marked lines are new):

```rust
        PickKind::Archive => {
            let file_name = archive_file_name(start_in.as_deref()); // new
            let folder = match &file_name {
                Some(_) => start_in
                    .as_deref()
                    .and_then(|p| std::path::Path::new(p).parent())
                    .map(|p| p.to_string_lossy().into_owned()),
                None => start_in.clone(),
            }; // new: the directory half feeds start_dir below
            let mut dialog = app.dialog().file().add_filter("ZIP archive", &["zip"]);
            if let Some(dir) = start_dir(folder.as_deref(), settings_default.as_deref()) {
                dialog = dialog.set_directory(dir);
            }
            if let Some(name) = file_name {
                dialog = dialog.set_file_name(&name); // new
            }
            dialog.blocking_save_file()
        }
```

If PR 1's `start_dir` takes different parameters, keep its call as PR 1 wrote it and feed it `folder` where it previously received `start_in`.

```bash
cd /Users/adommeti/source/omnispace/src-tauri && cargo test --workspace archive_file_name_is_taken 2>&1 | tail -5 && cargo clippy --workspace --all-targets -- -D warnings 2>&1 | tail -3
```

Expected: `test result: ok. 1 passed`; clippy clean.

- [ ] **Step 7: Run the frontend typecheck to confirm the TS surface compiles as assumed**

```bash
cd /Users/adommeti/source/omnispace && pnpm typecheck
```

Expected: exit 0.

- [ ] **Step 8: Commit (only if Step 6 changed anything)**

```bash
cd /Users/adommeti/source/omnispace
git add src-tauri/src/commands/operations.rs
git commit -m "fix(picker): let the archive save dialog open with a file name"
```

---

### Task 2: Pure destination helpers

**Files:**

- Create: `src/features/operations/destination.ts`
- Test: `src/features/operations/__tests__/destination.test.ts`

- [ ] **Step 1: Write the failing tests**

Create `src/features/operations/__tests__/destination.test.ts`:

```ts
import { describe, expect, it } from "vitest";

import { archiveFileName, pickerKindFor, pickerStartIn } from "@/features/operations/destination";

describe("pickerKindFor", () => {
  it("gives copy, move and quarantine a folder picker", () => {
    expect(pickerKindFor("copy")).toBe("folder");
    expect(pickerKindFor("move")).toBe("folder");
    expect(pickerKindFor("quarantine")).toBe("folder");
  });

  it("gives archive a save dialog", () => {
    expect(pickerKindFor("archiveZip")).toBe("archive");
  });

  it("gives rename nothing: a name is not a path", () => {
    expect(pickerKindFor("rename")).toBeNull();
    expect(pickerKindFor("recycle")).toBeNull();
    expect(pickerKindFor("permanentDelete")).toBeNull();
  });
});

describe("archiveFileName", () => {
  it("names a single item's archive after the item, without its extension", () => {
    expect(archiveFileName("D:\\data\\report.pdf", 1)).toBe("report.zip");
    expect(archiveFileName("/srv/data/photos", 1)).toBe("photos.zip");
    expect(archiveFileName("D:\\data\\photos\\", 1)).toBe("photos.zip");
  });

  it("keeps a leading dot: '.env' is a name, not an extension", () => {
    expect(archiveFileName("D:\\data\\.env", 1)).toBe(".env.zip");
  });

  it("falls back to selection.zip for many items or no path", () => {
    expect(archiveFileName("D:\\data\\report.pdf", 3)).toBe("selection.zip");
    expect(archiveFileName(undefined, 1)).toBe("selection.zip");
    expect(archiveFileName("", 1)).toBe("selection.zip");
  });
});

describe("pickerStartIn", () => {
  it("prefers what is typed over what was prefilled", () => {
    expect(pickerStartIn("folder", "D:\\typed", "D:\\default", "x.zip")).toBe("D:\\typed");
    expect(pickerStartIn("folder", "  D:\\typed  ", "D:\\default", "x.zip")).toBe("D:\\typed");
  });

  it("uses the prefilled default when the field is empty", () => {
    expect(pickerStartIn("folder", "", "D:\\default", "x.zip")).toBe("D:\\default");
    expect(pickerStartIn("folder", "   ", "D:\\default", "x.zip")).toBe("D:\\default");
  });

  it("sends nothing when there is neither, so the backend picks its own start", () => {
    expect(pickerStartIn("folder", "", "", "x.zip")).toBeUndefined();
  });

  it("appends the archive name to a folder so the save dialog has a default", () => {
    expect(pickerStartIn("archive", "D:\\out", "", "report.zip")).toBe("D:\\out\\report.zip");
    expect(pickerStartIn("archive", "D:\\out\\", "", "report.zip")).toBe("D:\\out\\report.zip");
    expect(pickerStartIn("archive", "", "/srv/out", "report.zip")).toBe("/srv/out/report.zip");
  });

  it("leaves a typed .zip path alone", () => {
    expect(pickerStartIn("archive", "D:\\out\\mine.zip", "", "report.zip")).toBe(
      "D:\\out\\mine.zip",
    );
    expect(pickerStartIn("archive", "D:\\out\\MINE.ZIP", "", "report.zip")).toBe(
      "D:\\out\\MINE.ZIP",
    );
  });

  it("sends just the archive name when no folder is known", () => {
    expect(pickerStartIn("archive", "", "", "report.zip")).toBe("report.zip");
  });
});
```

- [ ] **Step 2: Run the test and watch it fail**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/destination.test.ts
```

Expected: fails with `Failed to resolve import "@/features/operations/destination"`.

- [ ] **Step 3: Implement the helpers**

Create `src/features/operations/destination.ts`:

```ts
import type { OperationKindId } from "@/lib/tauri";

/** The two native dialogs `pick_destination` can open (spec §3). */
export type PickerKind = "folder" | "archive";

/** Fallback archive name when the selection has no single name to borrow. */
export const DEFAULT_ARCHIVE_NAME = "selection.zip";

const TRAILING_SEPARATORS = /[\\/]+$/;
const ZIP_SUFFIX = /\.zip$/i;

/**
 * Which native dialog a prompt gets. Rename asks for a name, not a path, and
 * gets none; recycle and permanent delete never open a prompt at all.
 */
export function pickerKindFor(kind: OperationKindId): PickerKind | null {
  switch (kind) {
    case "copy":
    case "move":
    case "quarantine":
      return "folder";
    case "archiveZip":
      return "archive";
    default:
      return null;
  }
}

function baseName(path: string): string {
  const trimmed = path.replace(TRAILING_SEPARATORS, "");
  const cut = Math.max(trimmed.lastIndexOf("\\"), trimmed.lastIndexOf("/"));
  return cut === -1 ? trimmed : trimmed.slice(cut + 1);
}

/**
 * `<selection>.zip`: a single item is named after itself without its
 * extension; anything else is `selection.zip`. `contextPath` is the first
 * selected row's display path, as `SelectionOperations` already receives it.
 */
export function archiveFileName(contextPath: string | undefined, count: number): string {
  if (count !== 1 || !contextPath) return DEFAULT_ARCHIVE_NAME;
  const name = baseName(contextPath);
  const dot = name.lastIndexOf(".");
  const stem = dot > 0 ? name.slice(0, dot) : name;
  return stem === "" ? DEFAULT_ARCHIVE_NAME : `${stem}.zip`;
}

/**
 * Where the picker opens. The typed value wins, then the prefilled default,
 * then nothing -- the Rust `start_dir` chain checks existence and falls back
 * to the Settings default and the OS default, so nothing here touches the
 * filesystem. For the save dialog the file name rides along so the dialog
 * can show it; a value that already names a `.zip` is sent as is.
 */
export function pickerStartIn(
  kind: PickerKind,
  fieldValue: string,
  prefilled: string,
  archiveName: string,
): string | undefined {
  const base = fieldValue.trim() || prefilled.trim();
  if (kind === "folder") return base === "" ? undefined : base;
  if (base === "") return archiveName;
  if (ZIP_SUFFIX.test(base)) return base;
  const separator = base.includes("\\") ? "\\" : "/";
  return `${base.replace(TRAILING_SEPARATORS, "")}${separator}${archiveName}`;
}
```

- [ ] **Step 4: Run the test and watch it pass**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/destination.test.ts
```

Expected: `Tests  12 passed`.

- [ ] **Step 5: Commit**

```bash
cd /Users/adommeti/source/omnispace
git add src/features/operations/destination.ts src/features/operations/__tests__/destination.test.ts
git commit -m "feat(operations): decide picker kind and start folder in one place"
```

---

### Task 3: `usePickDestination` hook

**Files:**

- Modify: `src/features/operations/hooks.ts` (append after `useDeleteOperation`, before `useOperationEvents`)
- Test: `src/features/operations/__tests__/destination-picker-button.test.tsx` (the hook is exercised through the button in Task 4; this task adds only a compile-level check)

- [ ] **Step 1: Write the failing test**

Create `src/features/operations/__tests__/destination-picker-button.test.tsx` with the hook's contract test first (the component tests are added in Task 4):

```tsx
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { renderHook, waitFor } from "@testing-library/react";
import type { ReactNode } from "react";
import { describe, expect, it, vi } from "vitest";

import { usePickDestination } from "@/features/operations/hooks";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

function mock() {
  return createMockBackend({ tickMs: null, latencyMs: 0, storage: memoryStorage() });
}

function wrapper(backend: ReturnType<typeof mock>) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return ({ children }: { children: ReactNode }) => (
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    </BackendProvider>
  );
}

describe("usePickDestination", () => {
  it("forwards the kind and start folder to the backend and resolves with the pick", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => "D:\\picked");
    const { result } = renderHook(() => usePickDestination(), { wrapper: wrapper(backend) });

    result.current.mutate({ kind: "folder", startIn: "D:\\start" });

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toBe("D:\\picked");
    expect(backend.pickDestination).toHaveBeenCalledWith("folder", "D:\\start");
    backend.dispose();
  });
});
```

- [ ] **Step 2: Run it and watch it fail**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/destination-picker-button.test.tsx
```

Expected: fails with `SyntaxError: The requested module '/src/features/operations/hooks.ts' does not provide an export named 'usePickDestination'`.

- [ ] **Step 3: Add the hook**

In `src/features/operations/hooks.ts`, add this import below the existing `import { isActiveOperation } from "@/lib/tauri";` line:

```ts
import type { PickerKind } from "./destination";
```

Then append after `useDeleteOperation` (before the `useOperationEvents` doc comment):

```ts
/** What `usePickDestination` needs: which native dialog, and where it opens. */
export interface PickDestinationRequest {
  kind: PickerKind;
  /** Existing folder, or for `archive` a folder plus the default file name. */
  startIn?: string;
}

/**
 * Opens the native folder picker or save dialog through the backend. Resolves
 * with the chosen path, or `null` when the user cancelled -- a cancel is an
 * answer, not an error, so callers see it in `onSuccess`. A plugin failure
 * rejects with `AppErrorException` like every other backend call.
 */
export function usePickDestination() {
  const backend = useBackend();
  return useMutation({
    mutationFn: ({ kind, startIn }: PickDestinationRequest) =>
      backend.pickDestination(kind, startIn),
  });
}
```

- [ ] **Step 4: Run the test and watch it pass**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/destination-picker-button.test.tsx && pnpm typecheck
```

Expected: `Tests  1 passed`; typecheck exit 0.

- [ ] **Step 5: Commit**

```bash
cd /Users/adommeti/source/omnispace
git add src/features/operations/hooks.ts src/features/operations/__tests__/destination-picker-button.test.tsx
git commit -m "feat(operations): expose the native picker as a mutation hook"
```

---

### Task 4: `DestinationPickerButton` component

**Files:**

- Create: `src/features/operations/components/DestinationPickerButton.tsx`
- Test: `src/features/operations/__tests__/destination-picker-button.test.tsx` (extend)

- [ ] **Step 1: Write the failing component tests**

Append to `src/features/operations/__tests__/destination-picker-button.test.tsx`. Add these imports at the top of the file (merge with the existing ones):

```tsx
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { DestinationPickerButton } from "@/features/operations/components/DestinationPickerButton";
import { AppErrorException } from "@/lib/tauri";
```

Then add a second `describe` block at the bottom:

```tsx
describe("DestinationPickerButton", () => {
  it("is a keyboard-reachable button named for the folder it chooses", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => "D:\\picked");
    const onPicked = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn="D:\\start"
          onPicked={onPicked}
          onError={vi.fn()}
        />
      </Wrapper>,
    );

    const button = screen.getByRole("button", { name: "Choose destination folder" });
    expect(button).toHaveTextContent("Edit…");
    expect(button).toHaveAttribute("type", "button");

    await user.tab();
    expect(button).toHaveFocus();
    await user.keyboard("{Enter}");

    await waitFor(() => expect(onPicked).toHaveBeenCalledWith("D:\\picked"));
    expect(backend.pickDestination).toHaveBeenCalledWith("folder", "D:\\start");
    backend.dispose();
  });

  it("names the archive dialog differently", () => {
    const backend = mock();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="archive"
          startIn={undefined}
          onPicked={vi.fn()}
          onError={vi.fn()}
        />
      </Wrapper>,
    );
    expect(screen.getByRole("button", { name: "Choose archive file" })).toBeVisible();
    backend.dispose();
  });

  it("does nothing on cancel", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => null);
    const onPicked = vi.fn();
    const onError = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={undefined}
          onPicked={onPicked}
          onError={onError}
        />
      </Wrapper>,
    );

    await user.click(screen.getByRole("button", { name: "Choose destination folder" }));
    await waitFor(() => expect(backend.pickDestination).toHaveBeenCalledTimes(1));
    expect(backend.pickDestination).toHaveBeenCalledWith("folder", undefined);
    expect(onPicked).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
    backend.dispose();
  });

  it("hands a plugin failure to onError as an AppError", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => {
      throw new AppErrorException({
        code: "DIALOG_FAILED",
        category: "internal",
        message: "The system dialog could not be opened.",
        retryable: true,
      });
    });
    const onError = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={undefined}
          onPicked={vi.fn()}
          onError={onError}
        />
      </Wrapper>,
    );

    await user.click(screen.getByRole("button", { name: "Choose destination folder" }));
    await waitFor(() =>
      expect(onError).toHaveBeenCalledWith(
        expect.objectContaining({
          code: "DIALOG_FAILED",
          message: "The system dialog could not be opened.",
        }),
      ),
    );
    backend.dispose();
  });

  it("is disabled while the native dialog is open", async () => {
    const backend = mock();
    let resolvePick: (value: string | null) => void = () => undefined;
    backend.pickDestination = vi.fn(
      () => new Promise<string | null>((resolve) => (resolvePick = resolve)),
    );
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={undefined}
          onPicked={vi.fn()}
          onError={vi.fn()}
        />
      </Wrapper>,
    );

    const button = screen.getByRole("button", { name: "Choose destination folder" });
    await user.click(button);
    await waitFor(() => expect(button).toBeDisabled());
    resolvePick(null);
    await waitFor(() => expect(button).toBeEnabled());
    backend.dispose();
  });
});
```

- [ ] **Step 2: Run it and watch it fail**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/destination-picker-button.test.tsx
```

Expected: fails with `Failed to resolve import "@/features/operations/components/DestinationPickerButton"`.

- [ ] **Step 3: Implement the component**

Create `src/features/operations/components/DestinationPickerButton.tsx`:

```tsx
import { FolderOpen } from "lucide-react";

import { Button } from "@/components/ui/button";
import type { AppError } from "@/lib/tauri";
import { toAppError } from "@/lib/tauri";

import type { PickerKind } from "../destination";
import { usePickDestination } from "../hooks";

/** Accessible names; the visible label is the same "Edit…" for both. */
export const PICKER_BUTTON_NAMES: Record<PickerKind, string> = {
  folder: "Choose destination folder",
  archive: "Choose archive file",
};

interface DestinationPickerButtonProps {
  kind: PickerKind;
  /** Passed straight through; see `pickerStartIn`. */
  startIn: string | undefined;
  /** Called with the chosen path. Never called on cancel. */
  onPicked: (path: string) => void;
  /** Called when the dialog itself failed; the caller decides where to show it. */
  onError: (error: AppError) => void;
}

/**
 * The "Edit…" button beside a destination text field (UX_SPEC §12). It opens
 * the native folder picker or save dialog through the backend and reports the
 * result to its owner; it never changes the field itself, so a cancelled
 * dialog cannot touch what the user typed.
 */
export function DestinationPickerButton({
  kind,
  startIn,
  onPicked,
  onError,
}: DestinationPickerButtonProps) {
  const pick = usePickDestination();
  return (
    <Button
      type="button"
      variant="outline"
      aria-label={PICKER_BUTTON_NAMES[kind]}
      disabled={pick.isPending}
      onClick={() =>
        pick.mutate(
          { kind, startIn },
          {
            onSuccess: (path) => {
              if (path !== null) onPicked(path);
            },
            onError: (e) => onError(toAppError(e)),
          },
        )
      }
    >
      <FolderOpen aria-hidden="true" /> Edit…
    </Button>
  );
}
```

- [ ] **Step 4: Run the test and watch it pass**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/destination-picker-button.test.tsx
```

Expected: `Tests  6 passed`.

- [ ] **Step 5: Lint and format the new files**

```bash
cd /Users/adommeti/source/omnispace && pnpm eslint src/features/operations && pnpm prettier --check src/features/operations
```

Expected: both exit 0. If prettier reports a file, run `pnpm prettier --write <that file>` and re-run the check.

- [ ] **Step 6: Commit**

```bash
cd /Users/adommeti/source/omnispace
git add src/features/operations/components/DestinationPickerButton.tsx src/features/operations/__tests__/destination-picker-button.test.tsx
git commit -m "feat(operations): add an Edit… button that opens the native picker"
```

---

### Task 5: Mount the picker in the destination prompt

**Files:**

- Modify: `src/features/operations/components/SelectionOperations.tsx` — imports (lines 1–30), prompt state (`useState` near line 80), `openPrompt` (near line 117), the prompt `Dialog` (the block that renders `<Label htmlFor="operation-destination">` and `<Input id="operation-destination">`)
- Test: `src/features/operations/__tests__/operations.test.tsx`

Line numbers refer to the file as it stands before PR 1; PR 1 will have moved them. Find each anchor by the quoted identifier, not by number.

- [ ] **Step 1: Write the failing prompt tests**

In `src/features/operations/__tests__/operations.test.tsx`, change the vitest import to include `vi`:

```ts
import { beforeEach, describe, expect, it, vi } from "vitest";
```

and add `AppErrorException` to the `@/lib/tauri` import:

```ts
import type { OperationItemRef } from "@/lib/tauri";
import { AppErrorException } from "@/lib/tauri";
```

Then add a new `describe` block after the existing `describe("file operations", ...)` block (at the end of the file):

```tsx
describe("destination picker in the prompt", () => {
  beforeEach(() => installMatchMedia(1920));

  async function openPrompt(
    backend: ReturnType<typeof mock>,
    user: ReturnType<typeof userEvent.setup>,
    button: RegExp,
    props: { contextPath?: string; count?: number } = {},
  ) {
    const items = await selection(backend, props.count ?? 2);
    renderWithProviders(
      <SelectionOperations
        items={items}
        initiatedBy="test selection"
        contextPath={props.contextPath}
      />,
      backend,
    );
    const bar = await screen.findByRole("group", { name: "File operations" });
    await user.click(within(bar).getByRole("button", { name: button }));
    return screen.findByRole("dialog");
  }

  it("replaces the path with what the folder picker returns, and submits it", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => "D:\\picked");
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.click(within(prompt).getByRole("button", { name: "Choose destination folder" }));

    const field = within(prompt).getByLabelText("Path");
    await waitFor(() => expect(field).toHaveValue("D:\\picked"));
    await user.click(within(prompt).getByRole("button", { name: /^copy$/i }));

    const preview = await screen.findByRole("dialog");
    expect(within(preview).getByText("D:\\picked")).toBeVisible();
    backend.dispose();
  });

  it("opens the picker where the user has typed", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => null);
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^move$/i);

    await user.type(within(prompt).getByLabelText("Path"), "D:\\typed");
    await user.click(within(prompt).getByRole("button", { name: "Choose destination folder" }));

    await waitFor(() =>
      expect(backend.pickDestination).toHaveBeenCalledWith("folder", "D:\\typed"),
    );
    backend.dispose();
  });

  it("opens the picker at the prefilled default when nothing has been typed", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => null);
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /quarantine/i, {
      contextPath: "D:\\data\\a.bin",
    });

    const field = within(prompt).getByLabelText("Path");
    const prefilled = (field as HTMLInputElement).value;
    expect(prefilled).not.toBe("");
    await user.clear(field);
    await user.click(within(prompt).getByRole("button", { name: "Choose destination folder" }));

    await waitFor(() => expect(backend.pickDestination).toHaveBeenCalledWith("folder", prefilled));
    backend.dispose();
  });

  it("leaves a typed path untouched when the picker is cancelled", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => null);
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    const field = within(prompt).getByLabelText("Path");
    await user.type(field, "D:\\typed");
    await user.click(within(prompt).getByRole("button", { name: "Choose destination folder" }));

    await waitFor(() => expect(backend.pickDestination).toHaveBeenCalledTimes(1));
    expect(field).toHaveValue("D:\\typed");
    expect(within(prompt).getByRole("button", { name: /^copy$/i })).toBeEnabled();
    backend.dispose();
  });

  it("shows a picker failure in the prompt and still accepts a typed path", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => {
      throw new AppErrorException({
        code: "DIALOG_FAILED",
        category: "internal",
        message: "The system dialog could not be opened.",
        retryable: true,
      });
    });
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.click(within(prompt).getByRole("button", { name: "Choose destination folder" }));
    const alert = await within(prompt).findByRole("alert");
    expect(alert).toHaveTextContent("The system dialog could not be opened.");

    const field = within(prompt).getByLabelText("Path");
    expect(field).toBeEnabled();
    await user.type(field, "D:\\out");
    await user.click(within(prompt).getByRole("button", { name: /^copy$/i }));

    const preview = await screen.findByRole("dialog");
    expect(within(preview).getByText("D:\\out")).toBeVisible();
    backend.dispose();
  });

  it("still refuses an empty path: the picker does not bypass validation", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => null);
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /^copy$/i);

    await user.clear(within(prompt).getByLabelText("Path"));
    await user.click(within(prompt).getByRole("button", { name: "Choose destination folder" }));
    await waitFor(() => expect(backend.pickDestination).toHaveBeenCalledTimes(1));

    expect(within(prompt).getByRole("button", { name: /^copy$/i })).toBeDisabled();
    expect(await backend.listOperations()).toEqual([]);
    backend.dispose();
  });

  it("asks the save dialog for <selection>.zip inside the typed folder", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => "D:\\out\\report.zip");
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /archive/i, {
      contextPath: "D:\\data\\report.pdf",
      count: 1,
    });

    await user.clear(within(prompt).getByLabelText("Path"));
    await user.type(within(prompt).getByLabelText("Path"), "D:\\out");
    await user.click(within(prompt).getByRole("button", { name: "Choose archive file" }));

    await waitFor(() =>
      expect(backend.pickDestination).toHaveBeenCalledWith("archive", "D:\\out\\report.zip"),
    );
    await waitFor(() =>
      expect(within(prompt).getByLabelText("Path")).toHaveValue("D:\\out\\report.zip"),
    );
    backend.dispose();
  });

  it("names a multi-item archive selection.zip", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => null);
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /archive/i, {
      contextPath: "D:\\data\\report.pdf",
      count: 3,
    });

    await user.clear(within(prompt).getByLabelText("Path"));
    await user.click(within(prompt).getByRole("button", { name: "Choose archive file" }));

    await waitFor(() =>
      expect(backend.pickDestination).toHaveBeenCalledWith("archive", "selection.zip"),
    );
    backend.dispose();
  });

  it("offers no picker for rename", async () => {
    const backend = mock();
    backend.pickDestination = vi.fn(async () => "D:\\never");
    const user = userEvent.setup();
    const prompt = await openPrompt(backend, user, /rename/i, { count: 1 });

    expect(within(prompt).getByLabelText("New name")).toBeVisible();
    expect(within(prompt).queryByRole("button", { name: /^choose/i })).toBeNull();
    expect(backend.pickDestination).not.toHaveBeenCalled();
    backend.dispose();
  });
});
```

Note on the quarantine test: it relies on PR 1's prefill (`resolve_quarantine_roots`) or, if PR 1 kept the pre-existing `suggestedQuarantineRoot` path, on the mock's `capabilities(forPath)` — either way the field is non-empty for `contextPath: "D:\\data\\a.bin"`. If PR 1 renders quarantine as one row per share, the single `getByLabelText("Path")` still finds it for a one-share selection; if PR 1 changed the label, use PR 1's label in this test only.

- [ ] **Step 2: Run the new tests and watch them fail**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations/__tests__/operations.test.tsx -t "destination picker in the prompt"
```

Expected: 9 failures, each `Unable to find an accessible element with the role "button" and name "Choose destination folder"` (or `"Choose archive file"`), except "offers no picker for rename", which passes already.

- [ ] **Step 3: Wire the button into `SelectionOperations`**

In `src/features/operations/components/SelectionOperations.tsx`:

(a) Add imports. After the existing `import { DEFAULT_COLLISION_POLICY, OPERATION_LABELS } from "@/lib/tauri";` add:

```tsx
import { archiveFileName, pickerKindFor, pickerStartIn } from "../destination";
```

and after `import { OperationPreviewDialog } from "./OperationPreviewDialog";` add:

```tsx
import { DestinationPickerButton } from "./DestinationPickerButton";
```

(b) Extend the prompt state. Replace

```tsx
const [prompt, setPrompt] = useState<{ kind: OperationKindId; value: string } | null>(null);
```

with

```tsx
const [prompt, setPrompt] = useState<{
  kind: OperationKindId;
  value: string;
  /** What the field opened with, so the picker can start there after the user clears it. */
  prefilled: string;
} | null>(null);
const [pickError, setPickError] = useState<string | null>(null);
```

If PR 1 already widened this state (for example with per-share rows), keep PR 1's fields and add `prefilled: string` and the `pickError` state alongside them.

(c) Record the prefill in `openPrompt`. Bind whatever expression PR 1 uses for the initial value to `prefilled` and store it twice. Against the pre-PR-1 shape this reads:

```tsx
const openPrompt = (kind: OperationKindId) => {
  const prefilled = kind === "quarantine" ? (capabilities.data?.suggestedQuarantineRoot ?? "") : "";
  setPickError(null);
  setPrompt({ kind, value: prefilled, prefilled });
};
```

With PR 1 merged, `prefilled` is PR 1's computed default for copy/move (`operations.copyMoveDestination ?? ""`), archive (`operations.archiveFolder ?? ""`) and quarantine (the resolved root); the rest of the function stays as PR 1 wrote it.

(d) Clear the picker error when the prompt closes. In the `<Dialog open={prompt !== null} onOpenChange=...>` line change the handler to:

```tsx
      <Dialog
        open={prompt !== null}
        onOpenChange={(open) => {
          if (open) return;
          setPrompt(null);
          setPickError(null);
        }}
      >
```

and in the footer's `Cancel` button `onClick={() => setPrompt(null)}` becomes `onClick={() => { setPrompt(null); setPickError(null); }}`.

(e) Render the button beside the field. Replace the block

```tsx
<div className="flex flex-col gap-1.5">
  <Label htmlFor="operation-destination">{prompt?.kind === "rename" ? "New name" : "Path"}</Label>
  <Input
    id="operation-destination"
    value={prompt?.value ?? ""}
    autoComplete="off"
    onChange={(e) => setPrompt((p) => (p ? { ...p, value: e.target.value } : p))}
    onKeyDown={(e) => {
      if (e.key === "Enter") submitPrompt();
    }}
  />
</div>
```

with

```tsx
<div className="flex flex-col gap-1.5">
  <Label htmlFor="operation-destination">{prompt?.kind === "rename" ? "New name" : "Path"}</Label>
  <div className="flex items-center gap-2">
    <Input
      id="operation-destination"
      value={prompt?.value ?? ""}
      autoComplete="off"
      onChange={(e) => setPrompt((p) => (p ? { ...p, value: e.target.value } : p))}
      onKeyDown={(e) => {
        if (e.key === "Enter") submitPrompt();
      }}
    />
    {prompt && picker && (
      <DestinationPickerButton
        kind={picker}
        startIn={pickerStartIn(
          picker,
          prompt.value,
          prompt.prefilled,
          archiveFileName(contextPath, items.length),
        )}
        onPicked={(path) => {
          setPickError(null);
          setPrompt((p) => (p ? { ...p, value: path } : p));
        }}
        onError={(e) => setPickError(e.message)}
      />
    )}
  </div>
  {pickError && (
    <p role="alert" className="text-destructive text-xs">
      {pickError}
    </p>
  )}
</div>
```

and add, next to the existing `const promptCopy = prompt ? NEEDS_DESTINATION[prompt.kind] : undefined;` line:

```tsx
const picker = prompt ? pickerKindFor(prompt.kind) : null;
```

`submitPrompt` is unchanged: it still trims, still refuses empty, and still hands the value to `start(...)`, so `operations::plan` remains the gate for typed and picked paths alike.

- [ ] **Step 4: Run the prompt tests and the whole operations suite**

```bash
cd /Users/adommeti/source/omnispace && pnpm vitest run src/features/operations
```

Expected: every test in `operations.test.tsx`, `destination.test.ts`, `destination-picker-button.test.tsx`, `imported-scan-gate.test.tsx` and `operation-started-announcement.test.tsx` passes; the new `describe` reports 9 passed.

- [ ] **Step 5: Frontend gate for the touched tree**

```bash
cd /Users/adommeti/source/omnispace && pnpm lint && pnpm typecheck && pnpm format:check
```

Expected: all exit 0. If `format:check` names a file, run `pnpm prettier --write <file>` and re-run.

- [ ] **Step 6: Commit**

```bash
cd /Users/adommeti/source/omnispace
git add src/features/operations/components/SelectionOperations.tsx src/features/operations/__tests__/operations.test.tsx
git commit -m "feat(operations): pick a destination natively instead of typing it"
```

---

### Task 6: Documentation — ADR-010 revision and UX_SPEC §12

**Files:**

- Modify: `docs/adr/ADR-010-manual-file-operations.md` (append after the last bullet of "## Consequences"; the bullet beginning "Destinations are typed as text." stays as the historical record)
- Modify: `UX_SPEC.md` §12 (append after the line "Never style Quarantine/Recycle and Permanent Delete identically." and before "## 13. Import/export UX")

- [ ] **Step 1: Check the anchors exist**

```bash
cd /Users/adommeti/source/omnispace
grep -n "Destinations are typed as text" docs/adr/ADR-010-manual-file-operations.md
grep -n "Never style Quarantine/Recycle and Permanent Delete identically\|^## 13\. Import/export UX" UX_SPEC.md
```

Expected: one hit in the ADR; two hits in UX_SPEC (the sentence, then the §13 heading a few lines later).

- [ ] **Step 2: Append the ADR revision**

Append to the end of `docs/adr/ADR-010-manual-file-operations.md` (after the final Consequences bullet, following the dated-revision convention of `docs/adr/ADR-003-*.md`):

```markdown
## Revision — native destination picker (2026-08-30)

The last consequence above records that destinations are typed as text
because the Tauri dialog plugin was not part of the build. It has been since
ADR-012 (import/export calls it from Rust for `.omniscan` and report files),
so the deferral no longer holds. Issue #7 closes it, with the design in
`docs/superpowers/specs/2026-08-30-operation-defaults-picker-and-duplicate-selection-design.md`
§3.

**What was added.** A Rust command `pick_destination(kind, start_in)` on the
already-initialised plugin — `folder` opens the native folder picker, `archive`
the native save dialog — returning `None` on cancel. No new capability
entries: the webview still cannot reach the plugin's own commands (ADR-012),
it can only ask this command, which returns a path and touches nothing. The
destination prompt keeps its text field and gains **Edit…** beside it; a pick
replaces the field value, a cancel leaves it alone, and a dialog failure is
shown in the prompt while the field stays usable.

**What did not change.** `operations::plan` validates the destination exactly
as before, whether it was typed or picked. Decision 8 stands: the picker feeds
the plan a string, it does not reserve or create anything, and the preview
remains the only thing the user confirms. The start directory is chosen by a
pure `start_dir` chain — current field value if it is an existing directory,
then the relevant Settings default, then the OS default — so the frontend
never checks the filesystem to decide where a dialog opens.
```

- [ ] **Step 3: Append the UX_SPEC §12 subsection**

Insert into `UX_SPEC.md` immediately after the line `Never style Quarantine/Recycle and Permanent Delete identically.` (keep one blank line on each side):

```markdown
### Destination prompt

Copy, Move, Archive and SMB Quarantine open a prompt before the preview; the
preview is still what the user confirms.

- A labelled text field ("Path") prefilled from Settings when a default exists
  (File operations card; SMB quarantine table per share). The prompt always
  opens — a default never skips it.
- An **Edit…** button beside the field opens the native dialog: a folder picker
  for Copy, Move and Quarantine (accessible name "Choose destination folder"),
  a save dialog for Archive (accessible name "Choose archive file", default
  file name `<selection>.zip` — the single item's name, else `selection.zip`).
- The dialog opens at the typed path when there is one, else at the prefilled
  default, else where the backend chooses (Settings default, then OS default).
- A pick replaces the field value. Cancel leaves it untouched. A dialog failure
  is shown inline in the prompt (`role="alert"`) and the field stays editable.
- Rename asks for a name, not a path, and has no picker.
- The confirm button stays disabled while the field is empty; a typed or picked
  path is validated by the backend when the plan is previewed, never by the
  prompt.
```

- [ ] **Step 4: Format check on the docs**

```bash
cd /Users/adommeti/source/omnispace && pnpm prettier --check docs/adr/ADR-010-manual-file-operations.md UX_SPEC.md
```

Expected: exit 0 (run `pnpm prettier --write` on either file if it reports and re-check).

- [ ] **Step 5: Commit**

```bash
cd /Users/adommeti/source/omnispace
git add docs/adr/ADR-010-manual-file-operations.md UX_SPEC.md
git commit -m "docs: record that the destination picker is no longer deferred"
```

---

### Task 7: Full gate

**Files:** none modified.

- [ ] **Step 1: Run the full gate**

```bash
cd /Users/adommeti/source/omnispace && pnpm check
```

Expected: lint, typecheck, vitest, prettier, `rust:toolchain`, `cargo fmt --all --check`, `cargo clippy --workspace -D warnings` and `cargo test --workspace` all pass. If anything fails, fix it in the task that owns the file and re-run; do not commit a red gate.

- [ ] **Step 2: Confirm the branch is clean and PR-ready**

```bash
cd /Users/adommeti/source/omnispace && git status --short && git log --oneline main..HEAD
```

Expected: no uncommitted changes; the log shows the commits from Tasks 1 (if any), 2, 3, 4, 5 and 6. The PR title is `feat(operations): native destination picker` and its body references `Closes #7`.

---

## Spec coverage (spec §3, plus §6 and §7 as they apply to #7)

| Requirement (spec §3 / §6 / §7)                                                                                     | Task                                                                                         |
| ------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------- |
| `pick_destination(kind: "folder" \| "archive", start_in)` exists on the initialised dialog plugin; `None` on cancel | PR 1; verified in Task 1                                                                     |
| `start_dir` chain (field value → Settings default → OS default), unit-tested, no new capability entries             | PR 1; verified in Task 1                                                                     |
| Archive save dialog defaults to `<selection>.zip`                                                                   | Task 1 (Rust honours file name), Task 2 (`archiveFileName`, `pickerStartIn`), Task 5 (wired) |
| Prompt keeps its text field and gains **Edit…** beside it                                                           | Task 4, Task 5                                                                               |
| Folder picker for copy / move / quarantine rows; save dialog for archive; none for rename                           | Task 2 (`pickerKindFor`), Task 5                                                             |
| A pick replaces the field value                                                                                     | Task 4, Task 5                                                                               |
| Cancel leaves the field untouched                                                                                   | Task 4, Task 5                                                                               |
| Picker start directory = current field value if non-empty, else the prefilled default                               | Task 2 (`pickerStartIn`), Task 5 (`prefilled` in prompt state)                               |
| Keyboard-accessible button with an accessible name naming the field                                                 | Task 4                                                                                       |
| Picker failure surfaces as an `AppError` message and the field remains usable (§6)                                  | Task 4 (`onError`), Task 5 (inline `role="alert"`)                                           |
| `operations::plan` validation unchanged; typed paths still validated; empty path still refused                      | Task 5 (`submitPrompt` untouched; empty-path test)                                           |
| Settings cards use the same command                                                                                 | PR 1 (out of scope here; same `backend.pickDestination`)                                     |
| Frontend tests: prompt picker pick / cancel / error (§7)                                                            | Task 3, Task 4, Task 5                                                                       |
| ADR-010: picker no longer deferred (§8)                                                                             | Task 6                                                                                       |
| UX_SPEC §12: prompt + picker (§8)                                                                                   | Task 6                                                                                       |
| Full `pnpm check` green (§7)                                                                                        | Task 7                                                                                       |
