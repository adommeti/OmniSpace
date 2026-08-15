import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { HomePage } from "@/app/HomePage";
import { ThemeProvider } from "@/app/theme";
import { BackendProvider, MOCK_NOW, createMockBackend, createSeedScans } from "@/lib/backend";

import { ActiveScanCard } from "../components/ActiveScanCard";
import { scanProgressPercent } from "../progress";

const MOCK_SCANS = createSeedScans(MOCK_NOW);

function renderWithProviders(ui: React.ReactElement) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const backend = createMockBackend({ tickMs: null, latencyMs: 0, now: () => MOCK_NOW });
  return render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>{ui}</ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
}

describe("HomePage with mock scans", () => {
  it("shows every key scan state across active and recent sections", async () => {
    renderWithProviders(<HomePage />);
    expect(await screen.findAllByRole("article")).toHaveLength(3);
    const active = screen.getByRole("region", { name: /active scans/i });
    expect(within(active).getAllByText("Scanning")).toHaveLength(2);
    expect(within(active).getByText("Cancelling")).toBeInTheDocument();

    const recent = screen.getByRole("region", { name: /recent scans/i });
    expect(within(recent).getAllByText("Completed")).toHaveLength(2);
    expect(within(recent).getByText("Completed with errors")).toBeInTheDocument();
    expect(within(recent).getByText("Cancelled")).toBeInTheDocument();
    expect(within(recent).getByText("Failed")).toBeInTheDocument();
    expect(within(recent).getByText("Imported snapshot")).toBeInTheDocument();
    // Unknown allocated size is reported, not substituted.
    expect(within(recent).getAllByText("Unavailable").length).toBeGreaterThan(0);

    const locations = screen.getByRole("region", { name: /saved locations/i });
    expect(within(locations).getAllByRole("listitem")).toHaveLength(4);
    expect(within(locations).getByRole("button", { name: "Scan Offline NAS" })).toBeDisabled();
  });

  it("exposes accessible progress and confirms before cancelling", async () => {
    const user = userEvent.setup();
    renderWithProviders(<HomePage />);
    await screen.findAllByRole("article");
    const active = screen.getByRole("region", { name: /active scans/i });
    const bars = within(active).getAllByRole("progressbar");
    expect(bars).toHaveLength(3);
    const determinate = within(active).getByRole("progressbar", {
      name: "Scan progress for D: Data volume",
    });
    expect(determinate).toHaveAttribute("aria-valuenow", "58");
    const indeterminate = within(active).getByRole("progressbar", {
      name: "Scan progress for FS01 Engineering share",
    });
    expect(indeterminate).not.toHaveAttribute("aria-valuenow");
    expect(indeterminate).toHaveAttribute("aria-valuetext", "In progress");

    await user.click(within(active).getByRole("button", { name: "Cancel scan D: Data volume" }));
    const dialog = await screen.findByRole("dialog", { name: "Cancel this scan?" });
    await user.click(within(dialog).getByRole("button", { name: "Cancel scan" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(await within(active).findAllByText("Cancelling")).toHaveLength(2);
    expect(
      within(active).getByRole("button", { name: "Cancel scan D: Data volume" }),
    ).toBeDisabled();
  });
});

describe("ActiveScanCard", () => {
  it("computes progress from estimated objects and caps below 100", () => {
    const running = MOCK_SCANS.find((s) => s.scanId === "scan-running-01");
    if (!running) throw new Error("fixture missing");
    expect(Math.round(scanProgressPercent(running) ?? 0)).toBe(58);
    expect(scanProgressPercent({ ...running, estimatedObjects: 10 })).toBe(99);
    expect(scanProgressPercent({ ...running, estimatedObjects: undefined })).toBeNull();
  });

  it("calls onOpen and keeps 'Keep scanning' as the safe default", async () => {
    const user = userEvent.setup();
    const onOpen = vi.fn();
    const onCancel = vi.fn();
    const running = MOCK_SCANS[0];
    if (!running) throw new Error("fixture missing");
    render(<ActiveScanCard scan={running} now={MOCK_NOW} onOpen={onOpen} onCancel={onCancel} />);
    await user.click(screen.getByRole("button", { name: `Open scan ${running.displayName}` }));
    expect(onOpen).toHaveBeenCalledWith(running.scanId);
    await user.click(screen.getByRole("button", { name: `Cancel scan ${running.displayName}` }));
    await user.click(await screen.findByRole("button", { name: "Keep scanning" }));
    expect(onCancel).not.toHaveBeenCalled();
  });
});
