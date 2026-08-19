import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import type { MockBackendOptions } from "@/lib/backend/mock";

import { DiagnosticsPage } from "../DiagnosticsPage";

function setup(options: Partial<MockBackendOptions> = {}) {
  const backend = createMockBackend({ tickMs: null, latencyMs: 0, ...options });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const spy = vi.spyOn(backend, "exportDiagnostics");
  const utils = render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>
          <DiagnosticsPage />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return { ...utils, backend, spy };
}

describe("DiagnosticsPage", () => {
  it("renders the build, the machine and the resource picture", async () => {
    setup();
    expect(await screen.findByText("System")).toBeInTheDocument();
    // The application half comes from the Rust core, so it must survive the
    // mock backend too -- browser preview is a supported way to run this page.
    expect(await screen.findByText(/OmniSpace/i)).toBeInTheDocument();
  });

  /**
   * The load-bearing one. A diagnostics bundle leaves the machine, so the
   * default must be the redacted one: an export nobody thought about is an
   * export that carries no paths (ADR-016 decision 12).
   */
  it("exports without paths unless the user explicitly asks for them", async () => {
    const user = userEvent.setup();
    const { spy } = setup();

    await user.click(await screen.findByRole("button", { name: /export diagnostics/i }));
    await waitFor(() => expect(spy).toHaveBeenCalledTimes(1));
    expect(spy.mock.calls[0]?.[0]).toMatchObject({ includePaths: false });

    await user.click(screen.getByRole("radio", { name: /with paths/i }));
    await user.click(screen.getByRole("button", { name: /export diagnostics/i }));
    await waitFor(() => expect(spy).toHaveBeenCalledTimes(2));
    expect(spy.mock.calls[1]?.[0]).toMatchObject({ includePaths: true });
  });

  it("says which mode the next export will use", async () => {
    const user = userEvent.setup();
    setup();
    const status = await screen.findByRole("status");
    expect(status).toHaveTextContent(/without paths/i);

    await user.click(screen.getByRole("radio", { name: /with paths/i }));
    expect(status).toHaveTextContent(/with real paths/i);
  });

  /** Dismissing the save dialog is a decision, not a failure. */
  it("reports a dismissed save dialog without raising an error", async () => {
    const user = userEvent.setup();
    const { backend } = setup();
    vi.spyOn(backend, "exportDiagnostics").mockResolvedValue(null);

    await user.click(await screen.findByRole("button", { name: /export diagnostics/i }));
    expect(await screen.findByText(/export cancelled/i)).toBeInTheDocument();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
