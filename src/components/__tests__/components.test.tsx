import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";

import { ConfirmDialog } from "../confirm-dialog";
import { MetricCard } from "../metric-card";
import { ProgressRow } from "../progress-row";
import { ResponsiveDrawer } from "../responsive-drawer";
import { EmptyState, ErrorState, PermissionState } from "../states";
import { ScanSourceBadge, ScanStateBadge } from "../status-badge";

describe("StatusBadge", () => {
  it("maps scan states to labels", () => {
    render(<ScanStateBadge state="completedWithErrors" />);
    expect(screen.getByText("Completed with errors")).toBeInTheDocument();
  });
});

describe("ScanSourceBadge", () => {
  it("exposes the per-item revalidation explanation to assistive tech, not only via title", () => {
    render(<ScanSourceBadge source="imported" />);
    expect(screen.getByText("Imported snapshot")).toBeInTheDocument();
    // The explanation must be reachable without hovering a title tooltip
    // (keyboard and touch users can't trigger it, and screen readers announce
    // it inconsistently) -- see the sr-only text alongside the visible label.
    expect(
      screen.getByText(/re-checked against this machine immediately before an operation/i),
    ).toBeInTheDocument();
  });

  it("renders nothing for a local scan", () => {
    const { container } = render(<ScanSourceBadge source="local" />);
    expect(container).toBeEmptyDOMElement();
  });
});

describe("MetricCard / ProgressRow", () => {
  it("renders label, value and provisional marker", () => {
    render(<MetricCard label="Files" value="1,204" provisional hint="of 2,400" />);
    expect(screen.getByText("Files")).toBeInTheDocument();
    expect(screen.getByText("1,204")).toBeInTheDocument();
    expect(screen.getAllByText("provisional").length).toBeGreaterThan(0);
    expect(screen.getByText("of 2,400")).toBeInTheDocument();
  });

  it("clamps progress and exposes ARIA values", () => {
    render(<ProgressRow label="Copy" value={140} caption="Copying" detail="12 of 12" />);
    const bar = screen.getByRole("progressbar", { name: "Copy" });
    expect(bar).toHaveAttribute("aria-valuenow", "100");
    expect(bar).toHaveAttribute("aria-valuetext", "100%");
  });
});

describe("states", () => {
  it("empty state is a status region", () => {
    render(<EmptyState title="Nothing here" description="Add something." />);
    expect(screen.getByRole("status")).toHaveTextContent("Nothing here");
  });

  it("error state surfaces code, os code and path", () => {
    render(
      <ErrorState
        error={{
          code: "SHARE_UNREACHABLE",
          category: "network",
          message: "Share unreachable.",
          retryable: true,
          osCode: 53,
          path: "\\\\nas\\x",
        }}
        onRetry={() => undefined}
      />,
    );
    const alert = screen.getByRole("alert");
    expect(alert).toHaveTextContent("Network unavailable");
    expect(alert).toHaveTextContent("SHARE_UNREACHABLE");
    expect(alert).toHaveTextContent("OS 53");
    expect(alert).toHaveTextContent("\\\\nas\\x");
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
  });

  it("permission state renders the resource as text", () => {
    render(<PermissionState resource={"C:\\Users\\other"} />);
    expect(screen.getByRole("alert")).toHaveTextContent("Permission required");
    expect(screen.getByText("C:\\Users\\other")).toBeInTheDocument();
  });
});

describe("ConfirmDialog", () => {
  it("marks severity and wires confirm/cancel", async () => {
    const user = userEvent.setup();
    const onConfirm = vi.fn();
    const onOpenChange = vi.fn();
    render(
      <ConfirmDialog
        open
        onOpenChange={onOpenChange}
        title="Delete permanently?"
        severity="destructive"
        confirmLabel="Delete"
        onConfirm={onConfirm}
      />,
    );
    const dialog = screen.getByRole("dialog", { name: "Delete permanently?" });
    expect(dialog).toHaveAttribute("data-severity", "destructive");
    await user.click(screen.getByRole("button", { name: "Delete" }));
    expect(onConfirm).toHaveBeenCalledOnce();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("respects confirmDisabled", () => {
    render(
      <ConfirmDialog
        open
        onOpenChange={() => undefined}
        title="T"
        onConfirm={() => undefined}
        confirmDisabled
      />,
    );
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
  });
});

describe("ResponsiveDrawer", () => {
  it("renders inline as a complementary landmark, or as a dialog", () => {
    const { rerender } = render(
      <ResponsiveDrawer open inline onOpenChange={() => undefined} title="Panel">
        <p>content</p>
      </ResponsiveDrawer>,
    );
    expect(screen.getByRole("complementary", { name: "Panel" })).toHaveTextContent("content");
    rerender(
      <ResponsiveDrawer open inline={false} onOpenChange={() => undefined} title="Panel">
        <p>content</p>
      </ResponsiveDrawer>,
    );
    expect(screen.getByRole("dialog", { name: "Panel" })).toHaveTextContent("content");
  });
});
