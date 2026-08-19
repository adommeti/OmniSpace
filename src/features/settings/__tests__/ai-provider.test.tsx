import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it } from "vitest";

import { ThemeProvider } from "@/app/theme";
import { BackendProvider, createMockBackend } from "@/lib/backend";
import type { MockBackendOptions } from "@/lib/backend/mock";
import { memoryStorage } from "@/lib/backend/mock/storage";

import { AiProviderCard } from "../components/AiProviderCard";

const KEY = "syn_supersecret_value_0bc9";

function setup(options: Partial<MockBackendOptions> = {}) {
  const storage = memoryStorage();
  const backend = createMockBackend({ tickMs: null, latencyMs: 0, storage, ...options });
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const utils = render(
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>
        <ThemeProvider>
          <AiProviderCard />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>,
  );
  return { ...utils, backend, storage };
}

/** Every key/value the mock backend wrote, as one string. */
function storageDump(storage: ReturnType<typeof memoryStorage>): string {
  const keys = [
    "omnispace.mock.settings.v1",
    "omnispace.mock.saved-locations.v1",
    "omnispace.mock.ai.v1",
    "omnispace.ai.key",
  ];
  return keys.map((k) => `${k}=${storage.getItem(k) ?? ""}`).join("\n");
}

describe("Settings: AI provider", () => {
  it("starts unconfigured with the documented Synthetic defaults", async () => {
    setup();
    expect(await screen.findByText("Not configured")).toBeInTheDocument();
    expect(screen.getByText("AI off")).toBeInTheDocument();
    expect(screen.getByLabelText("Base URL")).toHaveValue("https://api.synthetic.new/openai/v1");
    expect(screen.getByLabelText("Model")).toHaveValue("syn:large:text");
    // The analyst cannot be switched on before a key exists.
    expect(screen.getByRole("switch", { name: "Enable the AI analyst" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Test connection" })).toBeDisabled();
  });

  it("stores a key, masks it, and never keeps it in the DOM or browser storage", async () => {
    const user = userEvent.setup();
    const { storage } = setup();
    const field = await screen.findByLabelText("API key");
    await user.type(field, KEY);
    await user.click(screen.getByRole("button", { name: "Save key" }));

    expect(await screen.findByText("API key configured")).toBeInTheDocument();
    const masked = screen.getByLabelText("Stored API key (hidden)");
    expect(masked).toHaveValue("••••••••••••••••");

    // Acceptance: the secret is not rendered anywhere and not persisted.
    expect(document.body.textContent ?? "").not.toContain(KEY);
    expect(document.body.innerHTML).not.toContain(KEY);
    expect(storageDump(storage)).not.toContain(KEY);
  });

  it("replaces and clears a stored key, once the clear is confirmed", async () => {
    const user = userEvent.setup();
    setup();
    await user.type(await screen.findByLabelText("API key"), KEY);
    await user.click(screen.getByRole("button", { name: "Save key" }));

    await user.click(await screen.findByRole("button", { name: "Replace key" }));
    const field = screen.getByLabelText("API key");
    expect(field).toHaveValue("");
    await user.type(field, "syn_replacement_key");
    await user.click(screen.getByRole("button", { name: "Save key" }));
    expect(await screen.findByLabelText("Stored API key (hidden)")).toBeInTheDocument();

    // The key cannot be shown again once saved, so clearing it is
    // irreversible — it must be confirmed like every other irreversible
    // action in this app, not fired on a single click.
    await user.click(screen.getByRole("button", { name: "Clear key" }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Clear key" }));

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(await screen.findByText("Not configured")).toBeInTheDocument();
    expect(screen.getByRole("switch", { name: "Enable the AI analyst" })).toBeDisabled();
  });

  it("does not clear the stored key until the confirmation dialog is confirmed", async () => {
    const user = userEvent.setup();
    setup();
    await user.type(await screen.findByLabelText("API key"), KEY);
    await user.click(screen.getByRole("button", { name: "Save key" }));
    expect(await screen.findByText("API key configured")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Clear key" }));
    const dialog = await screen.findByRole("dialog");
    expect(within(dialog).getByText(/cannot show it again/i)).toBeInTheDocument();

    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // Nothing was cleared: the key is still there, still masked.
    expect(screen.getByText("API key configured")).toBeInTheDocument();
    expect(screen.getByLabelText("Stored API key (hidden)")).toBeInTheDocument();
  });

  it("reports the backend's refusal of a malformed key without echoing it", async () => {
    const user = userEvent.setup();
    setup();
    await user.type(await screen.findByLabelText("API key"), "not a key");
    await user.click(screen.getByRole("button", { name: "Save key" }));
    expect(await screen.findByText(/contains spaces or line breaks/)).toBeInTheDocument();
    expect(screen.getByText("Not configured")).toBeInTheDocument();
  });

  it("warns about a non-HTTPS base URL and rejects an invalid one", async () => {
    const user = userEvent.setup();
    setup();
    const baseUrl = await screen.findByLabelText("Base URL");
    await user.clear(baseUrl);
    await user.type(baseUrl, "http://localhost:11434/v1");
    await user.click(screen.getByRole("button", { name: "Save URL" }));
    expect(await screen.findByText(/not HTTPS/)).toBeInTheDocument();

    await user.clear(baseUrl);
    await user.type(baseUrl, "ftp://example.invalid");
    await user.click(screen.getByRole("button", { name: "Save URL" }));
    expect(await screen.findByText(/must start with https/)).toBeInTheDocument();
  });

  it("tests the connection and lists discovered models alongside the syn: aliases", async () => {
    const user = userEvent.setup();
    setup();
    await user.type(await screen.findByLabelText("API key"), KEY);
    await user.click(screen.getByRole("button", { name: "Save key" }));

    await user.click(await screen.findByRole("button", { name: "Test connection" }));
    expect(await screen.findByText(/models available/)).toBeInTheDocument();

    const model = screen.getByLabelText("Model");
    const discovered = within(model).getByRole("group", { name: "Discovered models" });
    expect(
      within(discovered).getByRole("option", { name: "hf:zai-org/GLM-5.2" }),
    ).toBeInTheDocument();
    const aliases = within(model).getByRole("group", { name: "Recommended aliases" });
    expect(within(aliases).getAllByRole("option")).toHaveLength(4);

    await user.selectOptions(model, "hf:zai-org/GLM-5.2");
    expect(model).toHaveValue("hf:zai-org/GLM-5.2");
  });

  it("surfaces a provider refusal from the test button", async () => {
    const user = userEvent.setup();
    const { backend } = setup();
    await user.type(await screen.findByLabelText("API key"), KEY);
    await user.click(screen.getByRole("button", { name: "Save key" }));
    backend.ai.setFailure({
      code: "AI_UNAUTHORIZED",
      category: "ai",
      message: "The provider rejected the API key.",
      retryable: false,
    });
    await user.click(await screen.findByRole("button", { name: "Test connection" }));
    expect(await screen.findByText("The provider rejected the API key.")).toBeInTheDocument();
  });

  it("explains itself on a machine with no secure credential store", async () => {
    setup({ secretStorageAvailable: false });
    expect(await screen.findByText(/no supported secure credential store/)).toBeInTheDocument();
    expect(screen.getByLabelText("API key")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Save key" })).toBeDisabled();
  });
});
