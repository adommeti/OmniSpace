import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

import { SettingsPage } from "../SettingsPage";

function setup() {
  const storage = memoryStorage();
  const backend = createMockBackend({ tickMs: null, latencyMs: 0, storage });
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
});
