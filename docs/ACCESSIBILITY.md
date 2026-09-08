# Accessibility — verification record

Phase 16. This is the manual half of the acceptance criterion: what was checked
by hand, on what, and what the automated suite cannot reach. The automated half
lives in `src/app/__tests__/accessibility.test.tsx` (axe-core over every major
route) and `src/components/__tests__/token-contrast.test.ts` (computed WCAG
ratios for the design tokens).

Everything below is a measurement. Where a number appears, it was computed or
read off a running build, not estimated.

## Environment

|                 |                                                              |
| --------------- | ------------------------------------------------------------ |
| Date            | 2026-08-19                                                   |
| Build           | `feat/phase-16-accessibility`, vite dev server, mock backend |
| Engine          | Chromium via Playwright                                      |
| Shipping engine | WebView2 (Chromium) on Windows — see the caveat at the end   |
| Window floor    | `tauri.conf.json`: `minWidth: 1024`, `minHeight: 700`        |

## Automated coverage, and its limits

`expectNoAxeViolations()` runs the WCAG 2.1 A/AA ruleset over each route at
1280px and again at the 1024px floor, plus every scan-workspace view.

Two rule families are **disabled deliberately**, because jsdom has no layout
engine and they would otherwise report false passes:

- `color-contrast` — needs composited colours; jsdom returns unresolved values.
  Covered instead by `token-contrast.test.ts`, which parses `globals.css` and
  computes the ratios directly.
- `target-size` — every element measures 0×0 in jsdom, so the rule can never
  fail. Covered by the manual measurement below.

A rule that cannot fail is worse than no rule, because it looks like coverage.

## Viewport and scaling matrix

UX_SPEC §17 lists physical resolutions and scale factors. Layout only ever sees
CSS pixels, so the matrix collapses: 3840×2160 at 200% _is_ a 1920px viewport.
The binding case is therefore the smallest CSS viewport, not the longest list
entry.

| Physical × scaling           | CSS viewport | Horizontal scroll  | Result |
| ---------------------------- | ------------ | ------------------ | ------ |
| 1024×700 @100% (app minimum) | 1024×700     | none, 12/12 routes | pass   |
| 1024×768 @100%               | 1024×768     | none, 15/15 routes | pass   |
| 1366×768 @100%               | 1366×768     | none               | pass   |
| 1920×1080 @125%              | 1536×864     | none               | pass   |
| 2560×1440 @150%              | 1707×960     | none               | pass   |
| 2560×1440 @125%              | 2048×1152    | none               | pass   |
| 3840×2160 @150%              | 2560×1440    | none               | pass   |
| 3840×2160 @200%              | 1920×1080    | none               | pass   |

Measured by walking every route and comparing `documentElement.scrollWidth`
against `clientWidth`, plus collecting any element whose right edge passed the
viewport.

**The acceptance criterion says 1024×768, but the app permits 1024×700.**
`minHeight` is 700, so a user can make the window 68px shorter than the tested
floor. That case was measured too and is clean; the criterion simply does not
describe the real minimum.

One route (scan workspace → Overview) has content extending past the right edge
at 1024px. It sits inside an `overflow-auto` panel and every control in it stays
reachable, so it is horizontal scrolling _within a panel_, which UX_SPEC §3
prescribes for the narrow tier — not page-level breakage.

### Target size

At the 1024×700 minimum, all 40 treemap tiles measure ≥24×24px, meeting
WCAG 2.5.8 (Target Size, Minimum). This is the case most at risk, since treemap
tiles shrink with the viewport.

## Manual keyboard review

Performed against a running build. "Verified" means the key was pressed and the
resulting focus or state was read from the live DOM.

### Application shell

| Key                | Behaviour                                                      | Verified |
| ------------------ | -------------------------------------------------------------- | -------- |
| Tab (from load)    | Focus lands on "Skip to main content", which becomes visible   | yes      |
| Enter on skip link | Focus moves to `<main>`; the hash route is preserved           | yes      |
| Tab                | Walks the nav rail; active route carries `aria-current="page"` | yes      |
| Ctrl/Cmd+B         | Toggles rail expand/collapse; state persists                   | yes      |

The skip link's focus move is scripted rather than left to fragment navigation,
because a repeat click with an unchanged hash is a no-op in real browsers.
Crucially it does **not** rewrite `location.hash` — that would hand `#main` to
the hash router and navigate the app away.

Route changes are announced (issue #35). Activating a nav item swaps the `<h1>`
and moves `aria-current`, but neither is spoken on its own and focus correctly
stays on the activated button, so a visually-hidden `role="status"` /
`aria-live="polite"` region in the command bar (`src/app/route-announcer.tsx`)
is filled with "`<Page> page`" whenever the page title changes. It starts
empty: filling it on first render would double-announce the page just opened.
Covered by `App.test.tsx`.

### Directory tree — WAI-ARIA treeview

`role="tree"` / `treeitem` / `group`, with `aria-level`, `aria-expanded`,
`aria-selected`, and a roving tabindex giving the tree one primary tab stop.

| Key           | Behaviour                                                    |
| ------------- | ------------------------------------------------------------ |
| ↑ / ↓         | Previous / next visible node                                 |
| →             | Expand a collapsed branch, else descend to first child       |
| ←             | Collapse an open branch, else ascend to parent               |
| Home / End    | First / last visible node                                    |
| Enter / Space | Activate (scope to folder, or reveal file in Files)          |
| a–z, 0–9, …   | Type-ahead: next visible node starting with the typed prefix |

Type-ahead is case-insensitive and wraps at the end of the tree. Characters
typed within 500ms of each other accumulate into a prefix ("pu" lands on
"Public" rather than "Projects"); repeating one character cycles through every
node that starts with it. Keys held with Ctrl, Alt or Meta are left alone so
application shortcuts still work with focus in the tree.

### Files grid

`role="grid"`, virtualized. `aria-rowindex` carries the absolute dataset index,
not the virtual-window offset, so announced positions stay correct while
scrolling.

| Key               | Behaviour                                        |
| ----------------- | ------------------------------------------------ |
| ↑ / ↓             | Move row focus                                   |
| Shift+↑ / ↓       | Extend range selection from the anchor           |
| Shift+Home / End  | Extend selection to first / last row of the page |
| PageUp / PageDown | Move focus one viewport of rows                  |
| Home / End        | First / last row on the page                     |
| Space             | Toggle selection on the focused row              |
| Enter             | Activate (drill into a directory)                |
| Ctrl/Cmd+A        | Select all rows on the page; voiced (see below)  |
| Escape            | Clear selection                                  |

Select-all is voiced (#74). The old selection strip was a `role="status"` that
read "N selected" on every change; the bottom bar's summary is deliberately
plain text (below), so Ctrl/Cmd+A would otherwise be silent. `FilesGrid`
therefore carries a visually-hidden polite status region labelled "Files
selection" whose text is derived from the table: "All N rows on this page
selected." while every row on the page is selected, empty otherwise. Deriving
it (rather than setting it on the keystroke) is what makes a second
select-all after Escape audible — the region really changes from empty to
filled again — and keeps it empty on mount like the route announcer. It fires
for any gesture that selects every row, Shift+End from the first row
included, which is accurate.

### Selection action bar (Files grid and Duplicates)

`role="region"` labelled "Selection actions", mounted only while something is
selected, so landmark navigation reaches it directly. Its first appearance is
spoken through a polite `role="status"` region that starts empty and is filled
in an effect ("Selection actions available.") — the same mount-empty rule as
the route announcer. The summary text ("N selected across M groups · size") is
plain text, not a live region, so ticking a fifth row is not read out as a
whole sentence each time; the one selection change that is announced is
select-all, from the grid itself (above).

### Duplicate group members

Each member row carries one Radix checkbox named "Select <file name> in
<directory>" — copies in a group share a basename, and some screen-reader
verbosity levels suppress `aria-describedby`, so the directory is part of the
name rather than a description (#71). No control selects more than one row:
there is no select-all at group or run level and nothing is checked on load
(PRD FR-805).

| Key   | Behaviour                                     |
| ----- | --------------------------------------------- |
| Tab   | Moves between member checkboxes and the pager |
| Space | Toggles the focused member                    |

The group header shows "k of n selected" as text; when every member is
selected a `role="note"` under the header says so. Neither is a live region.

### Dialogs and batch operations

Every modal is Radix-backed (`components/ui/dialog.tsx`, `sheet.tsx`), so focus
trap, Escape, scroll lock, `aria-modal` and focus restoration are structural
rather than reimplemented per dialog. No hand-rolled modal exists.

Add Location: opening moves focus to the dialog container — permitted by the
ARIA authoring practices, and what causes the dialog to be announced — and one
Tab reaches the first control. Verified in a real browser.

Batch operations are keyboard-complete end to end: select in the grid →
open the preview → confirm → observe progress. Progress is now observable from
any route (see below), which it was not before this phase.

### AI Analyst

Streaming responses use `aria-live="off"` while pending and `"polite"` once
settled, so a screen reader hears the finished answer once rather than every
token. This satisfies UX_SPEC §16's requirement to announce without excessive
chatter.

## Contrast

Computed from `globals.css` at test time — no colour values are hardcoded in the
tests, so a future token edit recomputes and fails rather than silently shipping.

Method: parse `oklch()` → OKLab → linear sRGB (Ottosson's matrices) → gamma sRGB
→ alpha-composite over the real backdrop → WCAG relative luminance → ratio.

**Alpha compositing happens in gamma space, not linear-light.** This is not a
detail: an earlier pass composited in linear space and produced wrong numbers for
every translucent pair, both overstating some failures and inventing others. The
test suite pins the model with the known result that 50% black over white is
`#808080` (≈3.98:1), and it was confirmed against real composited canvas pixels
(`rgb(127,127,127)`).

| Pair                                       | Before             | After              | Minimum |
| ------------------------------------------ | ------------------ | ------------------ | ------- |
| Focus ring vs background — light / dark    | 1.84 / 2.06        | 3.66 / 3.89        | 3.0     |
| Focus ring vs card — light / dark          | 1.86 / 2.06        | 3.71 / 3.81        | 3.0     |
| Destructive button ring — light / dark     | 1.77 / 1.45        | 4.22 / 3.51        | 3.0     |
| `--input` boundary — light / dark          | 1.27 / 1.54        | 3.40 / 3.27        | 3.0     |
| Destructive button text — dark             | 3.41               | 5.53               | 4.5     |
| Badge success / info / destructive — light | 3.30 / 3.45 / 3.99 | 5.13 / 5.26 / 4.68 | 4.5     |
| Warning progress fill vs track — light     | 2.03               | 3.31               | 3.0     |

### Two deliberate departures

**`--border` sits at 2.01:1 (light) and is not held to 3:1.** WCAG 1.4.11 binds
boundaries that are the _only_ means of identifying a control. `--border` draws
card edges, table dividers and dialog outlines, where the surface is already
distinguishable and cards additionally carry `shadow-sm` as a non-colour cue.
Forcing 3:1 would put a heavy line around every card in the application. It was
raised from 1.27:1, which genuinely was invisible.

`--input` is a different case — it is the sole boundary of every form control —
and does clear 3:1.

**Dark `--destructive` was left alone; its foreground changed instead.** Lowering
the background token fixes the solid button but breaks the already-passing
inline destructive _text_ that uses the same token. The token's OKLCH lightness
of 0.65 reads as mid-light, but its relative luminance is 0.245 — below the
crossover where dark text beats light text — so a dark foreground reaches
5.53:1 where pure white caps at 3.56:1.

## Reduced motion

Already implemented before this phase, and verified rather than rebuilt:
`globals.css` reduces all animation and transition durations to `0.01ms` under
`prefers-reduced-motion: reduce`.

The `0.01ms` is load-bearing. `0` would suppress `animationend` / `transitionend`
entirely, and Radix `Dialog` / `Sheet` wait for those events before unmounting —
so a "cleaner" `animation: none` would strand dialogs mounted forever for exactly
the users who asked for less motion.

The universal selector covers the whole inventory: Radix enter/exit animations,
skeleton shimmer, the indeterminate progress bar that runs for a scan's full
duration, all 13 spinner sites, and tooltips.

## Status is never colour alone

Scan and run states pair an icon and a text label in `StatusBadge`. Ranking bars
render their value as text with the coloured bar marked `aria-hidden`. Treemap
tiles carry name and size in their accessible name. Duplicate-group tables are
plain data tables with `<th scope="col">`.

## Windows high-contrast (forced colours)

Chromium's `forced-colors: active` mode (what Windows high-contrast themes
trigger, including under WebView2) drops `box-shadow` entirely and forces
`color`, `background-color` and `border-color` on every element to one of a
handful of system keywords (`Canvas`, `CanvasText`, `GrayText`, `ButtonFace`,
`ButtonText`, `Highlight`, `HighlightText`). Author-specified system-colour
keywords are still honoured — that is the only lever this app has.

`globals.css` has one `@media (forced-colors: active)` block, appended after
the reduced-motion block and deliberately **unlayered**: Tailwind v4 emits
utilities inside a cascade layer, and an unlayered author rule beats a layered
one regardless of specificity, so `outline-none`, `bg-primary/10` and similar
utilities lose to this block without touching a single component. It does
four things:

- Remaps most painted design tokens (`--background`, `--primary`, `--border`,
  …) in both `:root` and `.dark` to a system colour, so every component that
  already reads those tokens repaints correctly for free. The `--chart-*`
  series is the deliberate exception — it stays brand-coloured outside
  selection (folder icons, treemap/age-view fills), and Chromium leaves it
  alone since it's authored as `oklch()`, not a keyword; `--chart-3` gets its
  own local remap inside the selection rule below, since that's the token the
  folder icon reads once a row is selected. Icons and charts otherwise are
  outside this audit's scope — see "What this does not cover" below.
- Gives every `:focus-visible` element a real `outline` — the box-shadow rings
  used across `ui/*` (`focus-visible:ring-[3px]`) are invisible under forced
  colours, so this is the only surviving focus indicator. A selected row or
  tree item swaps the outline to `HighlightText`: Space and Shift+Arrow select
  the focused row/item during normal keyboard use, and the default `Highlight`
  outline would otherwise sit invisibly on top of the `Highlight` selection
  fill below.
- Repaints selection state (`aria-selected`, `aria-current="page"`,
  `aria-pressed`, and the hand-rolled `aria-checked` segmented controls) as
  `Highlight`/`HighlightText`, since those states are plain background tints
  (`bg-primary/10`, `bg-secondary`) that forced colours would otherwise erase.
  This needs no `forced-color-adjust` opt-out: `Highlight`/`HighlightText` are
  themselves system-colour keywords, which Chromium honours whether or not
  the element opts out, so the design tokens are re-scoped inside the same
  rule purely so full-opacity descendant utilities (`text-muted-foreground`,
  …) keep resolving to a keyword too — verified by forcing
  `forced-color-adjust: auto` back over the rule, which rendered identically.
- Gives the progress fill and the switch thumb/track an explicit colour with
  `forced-color-adjust: none`, since both are background-colour-only with no
  border and would otherwise render as an invisible white-on-white bar. This
  covers both switch states: unchecked now gets a `Canvas` track with a
  `CanvasText` border so the `CanvasText` thumb reads against it, not just the
  `Highlight`-filled checked state.

`forced-color-adjust: none` appears only on those narrow, single-control
targets (never on a row, a container, or the app shell) — it is an
**inherited** property, so putting it on `:root`, `body`, `#root`, a page
wrapper, or a selection/current/pressed container would opt the whole subtree
out of the user's chosen high-contrast palette, which defeats the point of
the mode.

Nothing in the automated suite can exercise this: jsdom has no forced-colors
media query, no layout, and axe's `color-contrast` rule is disabled here (see
above) for the same reason. `src/components/__tests__/forced-colors.test.ts`
is a text-level regression test — it reads `globals.css` and asserts the
block exists, maps every painted token to a system colour, leaks no brand
colour, and never opts out a whole subtree — but it cannot render the page.
The real verification was visual: on 2026-09-08, every route was loaded in
Chromium under `page.emulateMedia({ forcedColors: 'active' })`. Selected
rows and tree nodes filled solid `Highlight` with `HighlightText` text where
they had previously been a nearly-invisible white tint; a keyboard-focused
button or row showed a `Highlight` outline where the box-shadow ring had been
fully dropped, and a focused _and selected_ row (the normal state while
multi-selecting with Space or Shift+Arrow) kept a visible `HighlightText`
outline rather than the same colour as the fill it sits on; the progress bar
kept a visible `CanvasText`-bordered track with a `Highlight` fill instead of
vanishing (white fill on a white, borderless track); and the settings switch
showed a `CanvasText` thumb against a `Canvas` track when unchecked and a
`HighlightText` thumb against a `Highlight` fill when checked, instead of a
featureless solid-colour pill in either state. `StatusBadge` needed no
change — it already keeps a solid border and system text colour under forced
colours, so it was left alone.

Not covered by this pass: the `--chart-*` tokens stay brand-`oklch()` outside
selection, so folder icons (`text-chart-3`) and the treemap/age-view fills
keep their normal colour under forced colours (`--chart-3` only becomes
`HighlightText` once its row is selected); and a disabled primary button
(e.g. "Save scan defaults" before a change is made) paints a solid `Highlight`
fill with `GrayText` text, legible only because `disabled:opacity-50` washes
it out. Neither is a regression — both predate this change — but neither is
audited here either.

This does not verify real Windows high-contrast: Chromium's emulated palette
(measured today: `Canvas` #fff, `CanvasText` #000, `Highlight`
`rgba(5,0,73,0.8)`, `HighlightText` #fff) is one theme among several, actual
Windows themes are usually dark, and none of the values above are hardcoded
anywhere in the app or its tests — only the system-colour _keywords_ are.

## What this does not cover

- **Real assistive technology.** Nothing here was tested with NVDA, JAWS or
  Narrator. axe checks that the markup permits a correct announcement; it cannot
  tell you what a screen reader actually says.
- **Windows.** Every measurement was taken on macOS Chromium. The app ships on
  WebView2, which is Chromium — so the layout and ARIA results should transfer.
  Forced-colors (high-contrast) handling is now implemented and checked under
  Chromium's forced-colors emulation (see above); real Windows high-contrast
  themes, Narrator, and OS-level text scaling remain unverified.
- **Real user testing.** No one who depends on assistive technology has used
  this build.
- **Physical DPI.** Scaling was emulated as CSS-pixel viewports, which is what
  layout responds to, but it does not reproduce subpixel rendering or how the
  OS actually rasterises at 150%.
