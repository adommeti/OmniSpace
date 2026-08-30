import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";

import { OperationsCard } from "../components/OperationsCard";

function setup(ui: React.ReactElement, options: Parameters<typeof createMockBackend>[0] = {}) {
  const backend = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    storage: memoryStorage(),
    ...options,
  });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>{ui}</ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return backend;
}

describe("Settings: file operations", () => {
  it("saves the collision default and both folders", async () => {
    const user = userEvent.setup();
    const backend = setup(<OperationsCard />);
    const save = await screen.findByRole("button", { name: "Save file operations" });
    expect(save).toBeDisabled();
    expect(
      screen.getByRole("radiogroup", { name: "When a file already exists" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("radio", { name: "Skip it and report" })).toBeChecked();
    expect(screen.getByText(/Overwrite is never a default/)).toBeInTheDocument();

    await user.click(screen.getByRole("radio", { name: "Keep both (suffix the new one)" }));
    await user.type(
      screen.getByRole("textbox", { name: "Default archive folder" }),
      "D:\\Archives",
    );
    const copyMove = screen.getByRole("textbox", { name: "Default copy / move destination" });
    expect(copyMove).toHaveAttribute("placeholder", "Leave empty to always ask");
    await user.type(copyMove, "\\\\fs01\\eng\\staging");
    expect(screen.getByText("Unsaved changes")).toBeInTheDocument();
    await user.click(save);
    expect(await screen.findByText("Saved")).toBeInTheDocument();

    expect((await backend.getAppSettings()).operations).toEqual({
      collisionPolicy: "keepBoth",
      archiveFolder: "D:\\Archives",
      copyMoveDestination: "\\\\fs01\\eng\\staging",
    });
  });

  it("shows what the backend kept when a folder is not a full path", async () => {
    const user = userEvent.setup();
    setup(<OperationsCard />);
    const archive = await screen.findByRole("textbox", { name: "Default archive folder" });
    await user.type(archive, "archives");
    await user.click(screen.getByRole("button", { name: "Save file operations" }));
    expect(await screen.findByText("Saved")).toBeInTheDocument();
    expect(archive).toHaveValue("");
  });

  it("fills a field from the native picker and leaves it alone on cancel", async () => {
    const user = userEvent.setup();
    setup(<OperationsCard />, {
      pickDestination: (_kind, startIn) => (startIn === null ? "D:\\Picked" : null),
    });
    const archive = await screen.findByRole("textbox", { name: "Default archive folder" });
    await user.click(screen.getByRole("button", { name: "Edit default archive folder" }));
    expect(await screen.findByDisplayValue("D:\\Picked")).toBe(archive);
    // Second pick: startIn is now "D:\\Picked", the script cancels, value stays.
    await user.click(screen.getByRole("button", { name: "Edit default archive folder" }));
    expect(archive).toHaveValue("D:\\Picked");
  });

  it("shows the picker error and leaves the field untouched when the dialog rejects", async () => {
    const user = userEvent.setup();
    setup(<OperationsCard />, {
      pickDestination: () => {
        throw new Error("Dialog failed to open.");
      },
    });
    const archive = await screen.findByRole("textbox", { name: "Default archive folder" });
    await user.type(archive, "D:\\Archives");
    await user.click(screen.getByRole("button", { name: "Edit default archive folder" }));
    expect(await screen.findByText("Dialog failed to open.")).toBeInTheDocument();
    expect(archive).toHaveValue("D:\\Archives");
  });
});
