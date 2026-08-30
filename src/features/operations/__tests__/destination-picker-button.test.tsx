import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, renderHook, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { DestinationPickerButton } from "@/features/operations/components/DestinationPickerButton";
import { usePickDestination } from "@/features/operations/hooks";
import {
  BackendProvider,
  createMockBackend,
  type MockBackend,
  type MockBackendOptions,
} from "@/lib/backend";
import { memoryStorage } from "@/lib/backend/mock/storage";
import { AppErrorException } from "@/lib/tauri";

let backend: MockBackend | undefined;

afterEach(() => {
  backend?.dispose();
});

function mock(options: Partial<MockBackendOptions> = {}) {
  backend = createMockBackend({ tickMs: null, latencyMs: 0, storage: memoryStorage(), ...options });
  return backend;
}

function wrapper(backend: ReturnType<typeof mock>) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return ({ children }: { children: ReactNode }) => (
    <BackendProvider backend={backend}>
      <QueryClientProvider client={client}>{children}</QueryClientProvider>
    </BackendProvider>
  );
}

describe("usePickDestination", () => {
  it("forwards the kind and start folder to the backend and resolves with the pick", async () => {
    const pickDestination = vi.fn(() => "D:\\picked");
    const backend = mock({ pickDestination });
    const { result } = renderHook(() => usePickDestination(), { wrapper: wrapper(backend) });

    result.current.mutate({ kind: "folder", startIn: "D:\\start" });

    await waitFor(() => expect(result.current.isSuccess).toBe(true));
    expect(result.current.data).toBe("D:\\picked");
    expect(pickDestination).toHaveBeenCalledWith("folder", "D:\\start");
  });
});

describe("DestinationPickerButton", () => {
  it("is a keyboard-reachable button named for the folder it chooses", async () => {
    const pickDestination = vi.fn(() => "D:\\picked");
    const backend = mock({ pickDestination });
    const onPicked = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={"D:\\start"}
          onPicked={onPicked}
          onError={vi.fn()}
        />
      </Wrapper>,
    );

    const button = screen.getByRole("button", { name: "Edit destination folder" });
    expect(button).toHaveTextContent("Edit…");
    expect(button).toHaveAttribute("type", "button");

    await user.tab();
    expect(button).toHaveFocus();
    await user.keyboard("{Enter}");

    await waitFor(() => expect(onPicked).toHaveBeenCalledWith("D:\\picked"));
    expect(pickDestination).toHaveBeenCalledWith("folder", "D:\\start");
  });

  it("names the archive dialog differently", () => {
    const backend = mock();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="archive"
          startIn={null}
          onPicked={vi.fn()}
          onError={vi.fn()}
        />
      </Wrapper>,
    );
    expect(screen.getByRole("button", { name: "Edit archive file" })).toBeVisible();
  });

  it("uses the passed label as the accessible name and still shows the visible text", () => {
    const backend = mock();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={vi.fn()}
          onError={vi.fn()}
          label="Edit share 1 destination"
        />
      </Wrapper>,
    );
    const button = screen.getByRole("button", { name: "Edit share 1 destination" });
    expect(button).toHaveTextContent("Edit…");
    expect(
      screen.queryByRole("button", { name: "Edit destination folder" }),
    ).not.toBeInTheDocument();
  });

  it("calls onPickStart before the backend is asked to open the dialog", async () => {
    const calls: string[] = [];
    const pickDestination = vi.fn(() => {
      calls.push("backend");
      return "D:\\picked";
    });
    const backend = mock({ pickDestination });
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={vi.fn()}
          onError={vi.fn()}
          onPickStart={() => calls.push("start")}
        />
      </Wrapper>,
    );

    await user.click(screen.getByRole("button", { name: "Edit destination folder" }));
    await waitFor(() => expect(pickDestination).toHaveBeenCalled());
    expect(calls).toEqual(["start", "backend"]);
  });

  /**
   * A real browser blurs a focused control the instant it's disabled --
   * which this button is while a pick is pending -- but jsdom does not, so
   * this simulates that loss of focus by moving it to a throwaway element
   * instead (`button.blur()` alone is a no-op in jsdom).
   */
  function stealFocus(): void {
    const decoy = document.createElement("input");
    document.body.appendChild(decoy);
    decoy.focus();
  }

  it("returns focus to the button after a cancelled pick", async () => {
    // A manually controlled promise, like "is disabled while the native
    // dialog is open" below: this needs the button to still be disabled
    // (pending) at the moment focus is lost, which a mock resolved
    // synchronously cannot reliably arrange.
    const backend = mock();
    let resolvePick: (value: string | null) => void = () => undefined;
    backend.pickDestination = vi.fn(
      () => new Promise<string | null>((resolve) => (resolvePick = resolve)),
    );
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={vi.fn()}
          onError={vi.fn()}
        />
      </Wrapper>,
    );

    const button = screen.getByRole("button", { name: "Edit destination folder" });
    await user.click(button);
    await waitFor(() => expect(button).toBeDisabled());
    stealFocus();
    resolvePick(null);

    await waitFor(() => expect(button).toBeEnabled());
    expect(button).toHaveFocus();
  });

  it("returns focus to the button after a failed pick", async () => {
    const backend = mock();
    let rejectPick: (error: unknown) => void = () => undefined;
    backend.pickDestination = vi.fn(
      () => new Promise<string | null>((_resolve, reject) => (rejectPick = reject)),
    );
    const onError = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={vi.fn()}
          onError={onError}
        />
      </Wrapper>,
    );

    const button = screen.getByRole("button", { name: "Edit destination folder" });
    await user.click(button);
    await waitFor(() => expect(button).toBeDisabled());
    stealFocus();
    rejectPick(
      new AppErrorException({
        code: "DIALOG_FAILED",
        category: "internal",
        message: "The system dialog could not be opened.",
        retryable: true,
      }),
    );

    await waitFor(() => expect(onError).toHaveBeenCalled());
    expect(button).toHaveFocus();
  });

  it("does nothing on cancel", async () => {
    const pickDestination = vi.fn(() => null);
    const backend = mock({ pickDestination });
    const onPicked = vi.fn();
    const onError = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={onPicked}
          onError={onError}
        />
      </Wrapper>,
    );

    await user.click(screen.getByRole("button", { name: "Edit destination folder" }));
    await waitFor(() => expect(pickDestination).toHaveBeenCalledTimes(1));
    expect(pickDestination).toHaveBeenCalledWith("folder", null);
    expect(onPicked).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it("hands a plugin failure to onError as an AppError", async () => {
    const pickDestination = vi.fn(() => {
      throw new AppErrorException({
        code: "DIALOG_FAILED",
        category: "internal",
        message: "The system dialog could not be opened.",
        retryable: true,
      });
    });
    const backend = mock({ pickDestination });
    const onError = vi.fn();
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={vi.fn()}
          onError={onError}
        />
      </Wrapper>,
    );

    await user.click(screen.getByRole("button", { name: "Edit destination folder" }));
    await waitFor(() =>
      expect(onError).toHaveBeenCalledWith(
        expect.objectContaining({
          code: "DIALOG_FAILED",
          message: "The system dialog could not be opened.",
        }),
      ),
    );
  });

  it("is disabled while the native dialog is open", async () => {
    // The `pickDestination` mock option is synchronous and can't express a pending
    // promise, so this test scripts the backend method directly instead.
    const backend = mock();
    let resolvePick: (value: string | null) => void = () => undefined;
    backend.pickDestination = vi.fn(
      () => new Promise<string | null>((resolve) => (resolvePick = resolve)),
    );
    const user = userEvent.setup();
    const Wrapper = wrapper(backend);
    render(
      <Wrapper>
        <DestinationPickerButton
          kind="folder"
          startIn={null}
          onPicked={vi.fn()}
          onError={vi.fn()}
        />
      </Wrapper>,
    );

    const button = screen.getByRole("button", { name: "Edit destination folder" });
    await user.click(button);
    await waitFor(() => expect(button).toBeDisabled());
    resolvePick(null);
    await waitFor(() => expect(button).toBeEnabled());
  });
});
