import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it } from "vitest";

import { App } from "@/app/App";
import { createMockBackend, type MockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

const NOW = new Date("2026-08-15T14:00:00Z");

let backend: MockBackend;

beforeEach(() => {
  window.location.hash = "";
  backend = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    now: () => NOW,
    storage: memoryStorage(),
  });
});

async function openDialog(user: ReturnType<typeof userEvent.setup>) {
  render(<App backend={backend} />);
  await user.click(await screen.findByRole("button", { name: "Add location" }));
  return screen.findByRole("dialog", { name: "Add location" });
}

describe("Add location → start scans (Phase 02 acceptance)", () => {
  it("adds C:, Z: and \\\\server\\share, configures options, starts 3 scans, cancels one and opens another", async () => {
    const user = userEvent.setup();
    const dialog = await openDialog(user);

    // Step 1: local volume, mapped drive, UNC path.
    await user.click(await within(dialog).findByRole("checkbox", { name: "Select C: System" }));
    await user.click(within(dialog).getByRole("checkbox", { name: "Select Z: Archive" }));
    // Disconnected mapped drive / empty removable are not selectable.
    expect(within(dialog).getByRole("checkbox", { name: "Select Y:" })).toBeDisabled();
    expect(within(dialog).getByRole("checkbox", { name: "Select F:" })).toBeDisabled();

    const unc = within(dialog).getByRole("textbox", { name: "UNC path or folder" });
    await user.type(unc, "\\\\server");
    await user.click(within(dialog).getByRole("button", { name: "Check and add" }));
    expect(await within(dialog).findByText(/needs both a server and a share/i)).toBeInTheDocument();
    expect(unc).toHaveAttribute("aria-invalid", "true");
    await user.clear(unc);
    await user.type(unc, "\\\\nas-old\\archive");
    await user.click(within(dialog).getByRole("button", { name: "Check and add" }));
    expect(await within(dialog).findByText(/network path was not found/i)).toBeInTheDocument();
    await user.clear(unc);
    await user.type(unc, "\\\\server\\share{Enter}");
    const selected = await within(dialog).findByRole("region", { name: /selected locations/i });
    expect(await within(selected).findByText("\\\\server\\share")).toBeInTheDocument();
    expect(within(selected).getAllByRole("listitem")).toHaveLength(3);
    expect(within(selected).getAllByText("Available")).toHaveLength(3);

    // Friendly name.
    const nameInput = within(selected).getByRole("textbox", {
      name: "Friendly name for \\\\server\\share",
    });
    await user.clear(nameInput);
    await user.type(nameInput, "Team share");

    await user.click(within(dialog).getByRole("button", { name: "Next" }));

    // Step 2: profile + owner + advanced.
    const admin = await within(dialog).findByRole("radio", { name: /Admin/ });
    await user.click(admin);
    expect(within(dialog).getByRole("switch", { name: "Owner enrichment" })).toBeChecked();
    await user.click(within(dialog).getByRole("radio", { name: /Custom/ }));
    expect(within(dialog).getByRole("checkbox", { name: "Allocated size" })).toBeChecked();
    await user.click(within(dialog).getByRole("button", { name: "Advanced settings" }));
    await user.selectOptions(
      within(dialog).getByRole("combobox", { name: "Reparse points and links" }),
      "mountPointsOnly",
    );
    const exclusions = within(dialog).getByRole("textbox", { name: "Exclusions" });
    await user.type(exclusions, "C:\\Windows\\WinSxS{Enter}bad|entry");
    expect(await within(dialog).findByText(/bad\|entry: Exclusion contains/)).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Start 3 scans" })).toBeDisabled();
    await user.clear(exclusions);
    await user.type(exclusions, "C:\\Windows\\WinSxS");

    await user.click(within(dialog).getByRole("button", { name: "Start 3 scans" }));
    await screen.findByRole("heading", { level: 2, name: "Storage overview" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // Three new active scans (plus the 3 seeded ones), each independent.
    const active = screen.getByRole("region", { name: /active scans/i });
    expect(await within(active).findAllByRole("article")).toHaveLength(6);
    expect(within(active).getByRole("heading", { name: "Team share" })).toBeInTheDocument();
    expect(within(active).getByRole("heading", { name: "C: System" })).toBeInTheDocument();
    expect(within(active).getByRole("heading", { name: "Z: Archive" })).toBeInTheDocument();

    // Concurrency 4 with three seeded active scans → new ones queue, then run as slots free.
    expect(within(active).getAllByText("Queued").length).toBeGreaterThan(0);
    act(() => backend.tick(6));
    await within(active).findByRole("heading", { name: "Z: Archive" });
    for (const name of ["C: System", "Z: Archive", "Team share"]) {
      const card = within(active).getByRole("heading", { name }).closest("article") as HTMLElement;
      expect(within(card).getByText("Scanning")).toBeInTheDocument();
    }

    // Cancel one; the others keep their state.
    await user.click(within(active).getByRole("button", { name: "Cancel scan Z: Archive" }));
    await user.click(
      within(await screen.findByRole("dialog", { name: "Cancel this scan?" })).getByRole("button", {
        name: "Cancel scan",
      }),
    );
    const zCard = within(active)
      .getByRole("heading", { name: "Z: Archive" })
      .closest("article") as HTMLElement;
    expect(await within(zCard).findByText("Cancelling")).toBeInTheDocument();
    const cCard = within(active).getByRole("heading", { name: "C: System" }).closest("article");
    expect(cCard).not.toBeNull();
    expect(within(cCard as HTMLElement).getByText("Scanning")).toBeInTheDocument();
    act(() => backend.tick(2));

    // Open another scan while it runs.
    await user.click(within(active).getByRole("button", { name: "Open scan Team share" }));
    expect(window.location.hash).toMatch(/^#\/scans\/scan-/);
    expect(await screen.findByRole("heading", { level: 2, name: "Team share" })).toBeVisible();
    expect(screen.getByRole("progressbar", { name: "Scan progress for Team share" })).toBeVisible();
    const before = screen.getByText(/Files/).closest("[data-slot=metric-card]")?.textContent;
    act(() => backend.tick(2));
    // Live progress reaches the detail view via events.
    await waitFor(() =>
      expect(screen.getByText(/Files/).closest("[data-slot=metric-card]")?.textContent).not.toBe(
        before,
      ),
    );
    await user.click(
      within(screen.getByRole("navigation", { name: "Breadcrumb" })).getByRole("button", {
        name: "Scans",
      }),
    );
    expect(await screen.findByRole("heading", { level: 2, name: "Scans" })).toBeVisible();
    expect(window.location.hash).toBe("#/scans");

    // The saved locations were remembered with the friendly name (non-secret only).
    await user.click(
      within(screen.getByRole("navigation", { name: "Primary" })).getByRole("button", {
        name: "Home",
      }),
    );
    const saved = await screen.findByRole("region", { name: /saved locations/i });
    expect(await within(saved).findByText("Team share")).toBeInTheDocument();
  });

  it("scans a saved location straight from step 2 and can pin/remove locations", async () => {
    const user = userEvent.setup();
    render(<App backend={backend} />);
    const saved = await screen.findByRole("region", { name: /saved locations/i });
    await user.click(await within(saved).findByRole("button", { name: "Scan D: Data volume" }));
    const dialog = await screen.findByRole("dialog", { name: "Add location" });
    expect(within(dialog).getByText(/Step 2 of 2/)).toBeInTheDocument();
    // A scan of D:\ is already running → typed per-target rejection with a way back.
    await user.click(within(dialog).getByRole("button", { name: "Start scan" }));
    expect(await screen.findByRole("dialog", { name: "Scan results" })).toBeInTheDocument();
    expect(screen.getByText(/already running/i)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Done" }));

    await user.click(within(saved).getByRole("button", { name: "Unpin D: Data volume" }));
    expect(
      await within(saved).findByRole("button", { name: "Pin D: Data volume" }),
    ).toBeInTheDocument();
    await user.click(within(saved).getByRole("button", { name: "Remove Offline NAS" }));
    await user.click(
      within(await screen.findByRole("dialog", { name: "Remove saved location?" })).getByRole(
        "button",
        {
          name: "Remove",
        },
      ),
    );
    expect(await within(saved).findAllByRole("listitem")).toHaveLength(3);
  });

  it("shows loading and error states for the drive list", async () => {
    const user = userEvent.setup();
    const failing = { ...backend, listVolumes: () => Promise.reject(new Error("WMI unavailable")) };
    render(<App backend={failing} />);
    await user.click(await screen.findByRole("button", { name: "Add location" }));
    const dialog = await screen.findByRole("dialog", { name: "Add location" });
    expect(await within(dialog).findByText("WMI unavailable")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Next" })).toBeDisabled();
    // UNC entry still works when the drive list fails.
    await user.type(
      within(dialog).getByRole("textbox", { name: "UNC path or folder" }),
      "\\\\server\\share{Enter}",
    );
    expect(await within(dialog).findByText("\\\\server\\share")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Next" })).toBeEnabled();
  });
});
