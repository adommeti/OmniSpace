import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend, type OmniSpaceBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

import { SettingsPage } from "../SettingsPage";

function setup(wrap: (b: OmniSpaceBackend) => OmniSpaceBackend = (b) => b) {
  const storage = memoryStorage();
  const backend = wrap(createMockBackend({ tickMs: null, latencyMs: 0, storage }));
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const utils = render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>
          <SettingsPage />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return { ...utils, backend, storage };
}

/** Holds every updateAppSettings call until `release()` so two saves can be started while the first is in flight. */
function gatedSaves(inner: OmniSpaceBackend): { backend: OmniSpaceBackend; release: () => void } {
  let open: () => void = () => {};
  const gate = new Promise<void>((resolve) => {
    open = resolve;
  });
  const backend: OmniSpaceBackend = {
    ...inner,
    updateAppSettings: async (next) => {
      await gate;
      return inner.updateAppSettings(next);
    },
  };
  return { backend, release: () => open() };
}

describe("Settings: scan defaults and performance", () => {
  it("edits, validates and persists non-secret scan defaults", async () => {
    const user = userEvent.setup();
    const { backend, storage } = setup();
    const profile = await screen.findByRole("combobox", { name: "Default profile" });
    const save = screen.getByRole("button", { name: "Save scan defaults" });
    expect(save).toBeDisabled();

    await user.selectOptions(profile, "admin");
    await user.click(screen.getByRole("switch", { name: "Owner enrichment by default" }));
    const exclusions = screen.getByRole("textbox", { name: "Default exclusions" });
    await user.type(exclusions, "C:\\Windows\\WinSxS{Enter}bad|x");
    expect(await screen.findByText(/bad\|x: Exclusion contains/)).toBeInTheDocument();
    expect(save).toBeDisabled();
    await user.clear(exclusions);
    await user.type(exclusions, "C:\\Windows\\WinSxS");
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument();
    await user.click(save);
    expect(await screen.findByText("Saved")).toBeInTheDocument();

    const stored = await backend.getAppSettings();
    expect(stored.scanDefaults).toMatchObject({
      profile: "admin",
      collectOwner: true,
      exclusions: ["C:\\Windows\\WinSxS"],
    });
    expect(storage.getItem("omnispace.mock.settings.v1")).toContain("WinSxS");
  });

  it("validates worker ranges and saves performance settings", async () => {
    const user = userEvent.setup();
    const { backend } = setup();
    const workers = await screen.findByRole("spinbutton", { name: "Metadata workers per scan" });
    const save = screen.getByRole("button", { name: "Save performance" });
    await user.clear(workers);
    await user.type(workers, "99");
    expect(screen.getByText(/whole number from 1 to 32/)).toBeInTheDocument();
    expect(save).toBeDisabled();
    await user.clear(workers);
    await user.type(workers, "16");
    await user.click(save);
    const card = screen.getByText("Performance").closest("[data-slot=card]") as HTMLElement;
    expect(await within(card).findByText("Saved")).toBeInTheDocument();
    expect((await backend.getAppSettings()).performance.metadataWorkers).toBe(16);
  });

  it("names the data source", async () => {
    setup();
    expect(await screen.findByText("Simulated backend")).toBeInTheDocument();
  });

  it("places file operations and SMB quarantine after Performance and before AI provider", async () => {
    setup();
    await screen.findByText("Performance");
    const titles = screen
      .getAllByText(/^(Performance|File operations|SMB quarantine|AI provider)$/)
      .map((el) => el.textContent);
    expect(titles).toEqual(["Performance", "File operations", "SMB quarantine", "AI provider"]);
  });

  it("overlapping saves from two cards keep both sections", async () => {
    const user = userEvent.setup();
    let release = () => {};
    const { backend } = setup((inner) => {
      const g = gatedSaves(inner);
      release = g.release;
      return g.backend;
    });
    const workers = await screen.findByRole("spinbutton", { name: "Metadata workers per scan" });
    await user.clear(workers);
    await user.type(workers, "16");
    await user.selectOptions(screen.getByRole("combobox", { name: "Default profile" }), "admin");
    await user.click(screen.getByRole("button", { name: "Save performance" }));
    await user.click(screen.getByRole("button", { name: "Save scan defaults" }));
    release();
    const perfCard = screen.getByText("Performance").closest("[data-slot=card]") as HTMLElement;
    const scanCard = screen.getByText("Scan defaults").closest("[data-slot=card]") as HTMLElement;
    expect(await within(perfCard).findByText("Saved")).toBeInTheDocument();
    expect(await within(scanCard).findByText("Saved")).toBeInTheDocument();
    const stored = await backend.getAppSettings();
    expect(stored.performance.metadataWorkers).toBe(16);
    expect(stored.scanDefaults.profile).toBe("admin");
    await waitFor(() =>
      expect(screen.getByRole("spinbutton", { name: "Metadata workers per scan" })).toHaveValue(16),
    );
    expect(screen.getByRole("combobox", { name: "Default profile" })).toHaveValue("admin");
  });
});
