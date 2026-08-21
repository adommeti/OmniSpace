import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import type * as TauriModule from "@/lib/tauri";

const scanList = vi.fn<() => { data: { state: string }[] }>();
vi.mock("@/features/scans/hooks", () => ({ useScans: () => scanList() }));

const checkForUpdate = vi.fn();
const installUpdate = vi.fn();
const isBackendAvailable = vi.fn();

vi.mock("@/lib/tauri", async (importOriginal) => ({
  ...(await importOriginal<typeof TauriModule>()),
  checkForUpdate: (...args: unknown[]) => checkForUpdate(...args),
  installUpdate: (...args: unknown[]) => installUpdate(...args),
  isBackendAvailable: () => isBackendAvailable(),
}));

const { UpdatesCard } = await import("../components/UpdatesCard");

function setup({ seedScans = false }: { seedScans?: boolean } = {}) {
  const backend = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    storage: memoryStorage(),
    // `tickMs: null` freezes the mock's scan engine, so a seeded scan stays in
    // an active state for the length of the test instead of racing to done.
    seed: seedScans,
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>
          <UpdatesCard />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
}

beforeEach(() => {
  vi.clearAllMocks();
  isBackendAvailable.mockReturnValue(true);
  scanList.mockReturnValue({ data: [] });
});

describe("the updates card", () => {
  it("does not reach the network until asked", () => {
    setup();
    expect(checkForUpdate).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: /check for updates/i })).toBeInTheDocument();
  });

  it("says so plainly when the application is current", async () => {
    checkForUpdate.mockResolvedValue(null);
    setup();
    await userEvent.click(screen.getByRole("button", { name: /check for updates/i }));
    await waitFor(() => expect(screen.getByText(/up to date/i)).toBeInTheDocument());
    expect(screen.queryByRole("button", { name: /install/i })).not.toBeInTheDocument();
  });

  it("offers an install, and warns that it needs administrator approval", async () => {
    checkForUpdate.mockResolvedValue({ version: "1.2.0", currentVersion: "1.0.0" });
    setup();
    await userEvent.click(screen.getByRole("button", { name: /check for updates/i }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /install 1\.2\.0/i })).toBeInTheDocument(),
    );
    // A per-machine install cannot be swapped silently, and the user is told
    // before they commit rather than by a surprise UAC dialog.
    expect(screen.getByText(/administrator approval/i)).toBeInTheDocument();
  });

  it("says the application will close and reopen, not that the user must restart it", async () => {
    checkForUpdate.mockResolvedValue({ version: "1.2.0", currentVersion: "1.0.0" });
    installUpdate.mockResolvedValue(undefined);
    setup();
    await userEvent.click(screen.getByRole("button", { name: /check for updates/i }));
    await userEvent.click(await screen.findByRole("button", { name: /install 1\.2\.0/i }));
    await waitFor(() => expect(screen.getByText(/reopen omnispace ai/i)).toBeInTheDocument());
  });

  it("surfaces a failed check instead of reporting the app is current", async () => {
    checkForUpdate.mockRejectedValue(new Error("endpoint unreachable"));
    setup();
    await userEvent.click(screen.getByRole("button", { name: /check for updates/i }));
    await waitFor(() => expect(screen.queryByText(/up to date/i)).not.toBeInTheDocument());
  });

  it("refuses to install while a scan is running, and says why", async () => {
    // Installing runs the machine-wide installer, which terminates this
    // process outright -- a scan in flight never reaches the code that
    // persists its partial state.
    scanList.mockReturnValue({ data: [{ state: "running" }] });
    checkForUpdate.mockResolvedValue({ version: "1.2.0", currentVersion: "1.0.0" });
    setup();
    await userEvent.click(screen.getByRole("button", { name: /check for updates/i }));

    const installButton = await screen.findByRole("button", { name: /install 1\.2\.0/i });
    expect(installButton).toBeDisabled();
    expect(screen.getByText(/a scan is still running/i)).toBeInTheDocument();

    await userEvent.click(installButton);
    expect(installUpdate).not.toHaveBeenCalled();
  });

  it("allows the install once no scan is active", async () => {
    scanList.mockReturnValue({ data: [{ state: "completed" }] });
    checkForUpdate.mockResolvedValue({ version: "1.2.0", currentVersion: "1.0.0" });
    setup();
    await userEvent.click(screen.getByRole("button", { name: /check for updates/i }));
    expect(await screen.findByRole("button", { name: /install 1\.2\.0/i })).toBeEnabled();
  });

  it("offers nothing in a browser preview, where there is nothing to update", () => {
    isBackendAvailable.mockReturnValue(false);
    setup();
    expect(screen.getByText(/browser preview/i)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /check for updates/i })).not.toBeInTheDocument();
  });
});
