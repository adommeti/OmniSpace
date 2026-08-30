import { screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { renderWithProviders } from "@/features/explorer/__tests__/helpers";
import { ElevatedBadge, ElevationPanel, ElevationTaskBadge } from "@/features/elevation";
import { MOCK_NOW, createMockBackend, type MockBackendOptions } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { ELEVATED_BADGE_LABEL, ELEVATION_STATE_LABELS } from "@/lib/tauri";

/** The seeded scan that finished with denied folders under a UNC root. */
const SCAN_ID = "scan-errors-01";
const ROOT = "\\\\fs02.corp.example\\home$";

function mock(options: MockBackendOptions = {}) {
  return createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => MOCK_NOW,
    storage: memoryStorage(),
    ...options,
  });
}

function elevateButton() {
  return screen.getByRole("button", { name: /rescan elevated/i });
}

describe("ElevationPanel", () => {
  it("disables the affordance and shows the platform's reason when elevation is unsupported", async () => {
    const backend = mock({ elevationSupported: false });
    renderWithProviders(<ElevationPanel scanId={SCAN_ID} root={ROOT} />, backend);

    const button = await screen.findByRole("button", { name: /rescan elevated/i });
    expect(button).toBeDisabled();

    // Refuse loudly: the reason is on screen, and the button points at it.
    const reason = await screen.findByText(/elevated scanning is a windows feature/i);
    expect(reason).toBeVisible();
    expect(button).toHaveAttribute("aria-describedby", reason.getAttribute("id"));
    backend.dispose();
  });

  it("lists the denied paths elevation would go back for", async () => {
    const backend = mock();
    renderWithProviders(<ElevationPanel scanId={SCAN_ID} root={ROOT} />, backend);

    expect(await screen.findByText(/folders the current account could not read/i)).toBeVisible();
    expect(screen.getAllByText(/Win32 5 · Access is denied\./).length).toBeGreaterThan(0);
    backend.dispose();
  });

  it("warns that the unsigned build will prompt as an unknown publisher", async () => {
    const backend = mock();
    const user = userEvent.setup();
    renderWithProviders(<ElevationPanel scanId={SCAN_ID} root={ROOT} />, backend);

    await user.click(await screen.findByRole("button", { name: /rescan elevated/i }));

    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent(/user account control prompt/i);
    // Required honesty, not a nice-to-have (ADR-015 decision 5).
    expect(dialog).toHaveTextContent(/not code-signed/i);
    expect(dialog).toHaveTextContent(/publisher is unknown/i);
    // The prompt is tied to one named folder, and the dialog says which.
    expect(dialog).toHaveTextContent(ROOT);
    backend.dispose();
  });

  it("reports a declined prompt as declined, not as an error", async () => {
    const backend = mock({ elevationOutcome: "declined" });
    const user = userEvent.setup();
    renderWithProviders(<ElevationPanel scanId={SCAN_ID} root={ROOT} />, backend);

    await user.click(await screen.findByRole("button", { name: /rescan elevated/i }));
    await user.click(await screen.findByRole("button", { name: /show the windows prompt/i }));

    expect(await screen.findByText(ELEVATION_STATE_LABELS.declined)).toBeVisible();
    // Announced as status, not as an alert: a decision, not a fault.
    const outcome = screen.getByText(/nothing was read with administrator rights/i);
    expect(outcome).toBeVisible();
    expect(outcome).toHaveAttribute("role", "status");
    // The panel itself is an alert (it explains the partial scan); nothing in
    // it reports the declined prompt as a failure.
    for (const alert of screen.getAllByRole("alert")) {
      expect(alert).not.toHaveTextContent(/failed|could not be started/i);
    }
    expect(screen.queryByText(ELEVATION_STATE_LABELS.failed)).toBeNull();
    // ...and asking again is still possible.
    expect(elevateButton()).toBeEnabled();
    backend.dispose();
  });

  it("runs the task to completion when the prompt is approved", async () => {
    const backend = mock();
    const user = userEvent.setup();
    renderWithProviders(<ElevationPanel scanId={SCAN_ID} root={ROOT} />, backend);

    await user.click(await screen.findByRole("button", { name: /rescan elevated/i }));
    await user.click(await screen.findByRole("button", { name: /show the windows prompt/i }));

    expect(await screen.findByText(ELEVATION_STATE_LABELS.running)).toBeVisible();
    backend.tick(3);
    await waitFor(() => expect(screen.getByText(ELEVATION_STATE_LABELS.completed)).toBeVisible());
    backend.dispose();
  });

  it("reports a stopped task as cancelled, not as failed or declined", async () => {
    const backend = mock();
    const user = userEvent.setup();
    renderWithProviders(<ElevationPanel scanId={SCAN_ID} root={ROOT} />, backend);

    await user.click(await screen.findByRole("button", { name: /rescan elevated/i }));
    await user.click(await screen.findByRole("button", { name: /show the windows prompt/i }));
    expect(await screen.findByText(ELEVATION_STATE_LABELS.running)).toBeVisible();

    await user.click(screen.getByRole("button", { name: /^cancel$/i }));

    expect(await screen.findByText(ELEVATION_STATE_LABELS.cancelled)).toBeVisible();
    // The user's choice, said as status: not a fault, and not a declined prompt.
    const outcome = screen.getByText(/you stopped the elevated scan/i);
    expect(outcome).toHaveAttribute("role", "status");
    expect(screen.queryByText(ELEVATION_STATE_LABELS.failed)).toBeNull();
    expect(screen.queryByText(ELEVATION_STATE_LABELS.declined)).toBeNull();
    expect(elevateButton()).toBeEnabled();
    backend.dispose();
  });
});

describe("elevation badges", () => {
  it("labels the elevated marker instead of relying on colour", () => {
    const backend = mock();
    renderWithProviders(<ElevatedBadge />, backend);

    // Text, not a swatch: the badge still says what it is with styling off.
    const badge = screen.getByText(ELEVATED_BADGE_LABEL);
    expect(badge).toBeVisible();
    expect(badge.textContent?.trim()).toBe(ELEVATED_BADGE_LABEL);
    backend.dispose();
  });

  it("gives every task state its own words, not just its own colour", () => {
    const backend = mock();
    const states = Object.keys(ELEVATION_STATE_LABELS) as (keyof typeof ELEVATION_STATE_LABELS)[];
    renderWithProviders(
      <>
        {states.map((state) => (
          <ElevationTaskBadge key={state} state={state} />
        ))}
      </>,
      backend,
    );

    const labels = states.map((state) => ELEVATION_STATE_LABELS[state]);
    for (const label of labels) expect(screen.getByText(label)).toBeVisible();
    expect(new Set(labels).size).toBe(labels.length);
    backend.dispose();
  });
});
