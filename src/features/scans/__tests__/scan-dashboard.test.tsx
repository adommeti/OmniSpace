import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, MOCK_NOW, createMockBackend } from "@/lib/backend";

import { ScanDetailPage } from "../ScanDetailPage";
import { ScansPage } from "../ScansPage";

function renderDashboard() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const backend = createMockBackend({ tickMs: null, latencyMs: 0, now: () => MOCK_NOW });
  const utils = render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>
          <ScansPage onOpenScan={() => undefined} />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return { ...utils, backend };
}

describe("active scan dashboard", () => {
  it("shows the shared worker budgets and per-scan throughput", async () => {
    renderDashboard();
    const panel = await screen.findByTestId("resource-panel");

    // Every budget is a labelled meter, not a bare percentage.
    for (const name of [/Scan slots/, /Enumeration workers/, /Network workers/, /Owner lookups/]) {
      expect(within(panel).getByRole("meter", { name })).toBeInTheDocument();
    }
    const slots = within(panel).getByRole("meter", { name: /Scan slots/ });
    expect(Number(slots.getAttribute("aria-valuenow"))).toBeLessThanOrEqual(
      Number(slots.getAttribute("aria-valuemax")),
    );
    expect(within(panel).getByText(/Batch size/)).toBeInTheDocument();
    expect(within(panel).getByText(/Backpressure waits/)).toBeInTheDocument();

    const stats = await screen.findAllByTestId("scan-runtime-stats");
    expect(stats.length).toBeGreaterThan(0);
    expect(within(stats[0]!).getByText(/workers/)).toBeInTheDocument();
    expect(within(stats[0]!).getByText(/objects\/s/)).toBeInTheDocument();
  });

  it("pauses and resumes a running scan from its card", async () => {
    const user = userEvent.setup();
    renderDashboard();
    await screen.findByTestId("resource-panel");

    // The first *enumerating* scan is the one that can be parked.
    const card = (await screen.findAllByTestId("active-scan-card")).find((el) =>
      within(el).queryByText(/Enumerating files/),
    )!;
    const pause = within(card).getByRole("button", { name: /^Pause scan/ });
    expect(pause).toBeEnabled();
    await user.click(pause);

    await waitFor(() => expect(screen.getAllByText("Paused").length).toBeGreaterThan(0));
    const paused = screen
      .getAllByTestId("active-scan-card")
      .find((el) => within(el).queryByText("Paused"))!;
    expect(within(paused).getByText(/workers released to other scans/i)).toBeInTheDocument();
    expect(within(paused).getByText(/0 of \d+ workers/)).toBeInTheDocument();
    // Partial results stay reachable while parked.
    expect(within(paused).getByRole("button", { name: /^Open scan/ })).toHaveTextContent(
      /Inspect partial results/,
    );

    await user.click(within(paused).getByRole("button", { name: /^Resume scan/ }));
    await waitFor(() => expect(screen.queryByText("Paused")).not.toBeInTheDocument());
  });

  it("does not offer pause once a scan is past enumeration", async () => {
    renderDashboard();
    await screen.findByTestId("resource-panel");
    const cards = await screen.findAllByTestId("active-scan-card");
    // The seeded "cancelling" scan cannot be paused or cancelled again.
    const cancelling = cards.find((el) => within(el).queryByText("Cancelling"))!;
    expect(within(cancelling).getByRole("button", { name: /^Pause scan/ })).toBeDisabled();
    expect(within(cancelling).getByRole("button", { name: /^Cancel scan/ })).toBeDisabled();
  });
});

describe("network interruption", () => {
  it("keeps the scan browsable and explains that it ended early", async () => {
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    const backend = createMockBackend({
      tickMs: null,
      latencyMs: 0,
      now: () => MOCK_NOW,
      seed: false,
    });
    const started = await backend.startScans({
      targets: [
        {
          displayPath: "\\\\fs01.corp.example\\engineering",
          targetKind: "uncPath",
          saveLocation: false,
        },
      ],
      options: {
        profile: "standard",
        collectOwner: false,
        collectAllocatedSize: true,
        collectReparseMetadata: true,
        collectFileIdentity: true,
        reparsePolicy: "never",
        performancePreset: "balanced",
        exclusions: [],
      },
    });
    const scanId = started.started[0]!.scanId;
    backend.tick(4);
    backend.simulateDisconnect(scanId);

    render(
      <BackendProvider backend={backend}>
        <QueryClientProvider client={client}>
          <ThemeProvider>
            <ScanDetailPage
              scanId={scanId}
              onBack={() => undefined}
              onWorkspaceChange={() => undefined}
            />
          </ThemeProvider>
        </QueryClientProvider>
      </BackendProvider>,
    );

    expect(await screen.findByText(/ended early/i)).toBeInTheDocument();
    expect(screen.getByText(/Lost the connection to/i)).toBeInTheDocument();
    expect(screen.getByText("Completed with errors")).toBeInTheDocument();
    // Partial results are still explorable: the workspace renders, not an empty state.
    expect(await screen.findByTestId("scan-workspace")).toBeInTheDocument();
  });
});
