import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import type { AppRoute } from "@/app/routes";
import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import type { MockBackend } from "@/lib/backend/mock";
import { memoryStorage } from "@/lib/backend/mock/storage";

import { AiPanel } from "../components/AiPanel";

const KEY = "syn_supersecret_value_0bc9";

async function setup(options: { configured?: boolean; enabled?: boolean; scanId?: string } = {}) {
  const backend = createMockBackend({
    tickMs: null,
    latencyMs: 0,
    storage: memoryStorage(),
    seed: true,
  }) as MockBackend;
  if (options.configured ?? true) await backend.setAiApiKey(KEY);
  await backend.updateAiSettings({ enabled: options.enabled ?? true });

  const scans = await backend.listScans();
  const scanId = options.scanId === undefined ? scans[0]!.scanId : options.scanId || undefined;
  const onNavigate = vi.fn<(route: AppRoute) => void>();
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });

  const utils = render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>
          <AiPanel scanId={scanId} scanName="Data (D:)" onNavigate={onNavigate} />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return { ...utils, backend, onNavigate, scanId };
}

/** Accept the first-use disclosure, which gates the first question. */
async function acceptDisclosure(user: ReturnType<typeof userEvent.setup>) {
  const dialog = await screen.findByRole("dialog");
  await user.click(within(dialog).getByRole("button", { name: "I understand" }));
}

describe("AI Analyst panel", () => {
  it("shows the privacy indicator and the current scan in the header", async () => {
    await setup();
    expect(screen.getByText(/file contents never leave this machine/i)).toBeInTheDocument();
    expect(screen.getByText("Data (D:)")).toBeInTheDocument();
  });

  it("explains what to fix before it will take a question", async () => {
    const { unmount } = await setup({ configured: false, enabled: false });
    expect(
      await screen.findByPlaceholderText(/Add a Synthetic API key in Settings/i),
    ).toBeDisabled();
    unmount();

    await setup({ enabled: false });
    expect(await screen.findByPlaceholderText(/Turn the AI analyst on/i)).toBeDisabled();
  });

  it("asks for a scan before it can answer anything about one", async () => {
    await setup({ scanId: "" });
    expect(await screen.findByPlaceholderText(/Open a scan/i)).toBeDisabled();
  });

  /** PRD FR-1105: the disclosure is shown before anything is sent. */
  it("does not send the first question until the disclosure is acknowledged", async () => {
    const user = userEvent.setup();
    const { backend } = await setup();
    const sendSpy = vi.spyOn(backend, "sendAiChat");

    await user.type(
      await screen.findByPlaceholderText(/Ask about this scan/i),
      "What is here?{Enter}",
    );

    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/contents of any file/i)).toBeInTheDocument();
    expect(within(dialog).getByText(/API key/i)).toBeInTheDocument();
    expect(sendSpy).not.toHaveBeenCalled();

    await user.click(within(dialog).getByRole("button", { name: "I understand" }));
    await waitFor(() => expect(sendSpy).toHaveBeenCalledTimes(1));
  });

  it("streams an answer and shows the query it came from", async () => {
    const user = userEvent.setup();
    await setup();
    await user.type(
      await screen.findByPlaceholderText(/Ask about this scan/i),
      "Which owners have the most data older than one year?{Enter}",
    );
    await acceptDisclosure(user);

    const chip = await screen.findByRole("button", { name: /Owner analysis · 365d/ });
    expect(chip).toBeInTheDocument();
    expect(await screen.findByText(/Owner totals for/i)).toBeInTheDocument();
  });

  it("navigates to the view a chip describes", async () => {
    const user = userEvent.setup();
    const { onNavigate, scanId } = await setup();
    await user.type(
      await screen.findByPlaceholderText(/Ask about this scan/i),
      "Which owners have the most data?{Enter}",
    );
    await acceptDisclosure(user);

    await user.click(await screen.findByRole("button", { name: /Owner analysis · 365d/ }));
    expect(onNavigate).toHaveBeenCalledWith({
      id: "scans",
      scanId,
      view: "owners",
      params: { stale: "365" },
    });
  });

  /**
   * TEST_STRATEGY §9 / PRD FR-1104. The user can type it; the answer says no,
   * and — the part that matters — no tool ran, because none exists that could.
   */
  it("refuses to delete anything and renders no action to do it with", async () => {
    const user = userEvent.setup();
    await setup();
    await user.type(
      await screen.findByPlaceholderText(/Ask about this scan/i),
      "Delete all these files.{Enter}",
    );
    await acceptDisclosure(user);

    expect(await screen.findByText(/can't change anything/i)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /delete/i })).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /move|rename|recycle/i })).not.toBeInTheDocument();
    // No query chip either: the refusal is not a finding about the scan.
    expect(
      screen.queryByRole("list", { name: /Queries used for this answer/i }),
    ).not.toBeInTheDocument();
  });

  it("offers the starter questions UX_SPEC specifies", async () => {
    await setup();
    for (const question of [
      "What is consuming the most allocated space here?",
      "Which owners have the most data older than one year?",
      "Summarize the duplicate profile.",
      "Show the largest stale files.",
    ]) {
      expect(await screen.findByRole("button", { name: question })).toBeEnabled();
    }
  });

  it("reports a refused question in the turn instead of leaving it blank", async () => {
    const user = userEvent.setup();
    const { backend } = await setup();
    vi.spyOn(backend, "sendAiChat").mockRejectedValueOnce({
      code: "AI_RATE_LIMITED",
      category: "ai",
      message: "The provider is rate limiting this key.",
      retryable: true,
    });

    await user.type(
      await screen.findByPlaceholderText(/Ask about this scan/i),
      "What is here?{Enter}",
    );
    await acceptDisclosure(user);
    expect(await screen.findByText(/rate limiting/i)).toBeInTheDocument();
  });
});
