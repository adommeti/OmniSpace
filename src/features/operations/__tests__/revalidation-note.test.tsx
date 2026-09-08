import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";

import { OperationPreviewDialog } from "@/features/operations/components/OperationPreviewDialog";
import type { OperationPreview, Revalidation } from "@/lib/tauri";

function preview(revalidation: Revalidation): OperationPreview {
  return {
    operationId: "op-1",
    kind: { kind: "permanentDelete" },
    collisionPolicy: "skip",
    itemCount: 2,
    directoryCount: 0,
    totalBytes: 1024,
    sourceSummary: "C:\\data",
    destination: null,
    collisions: 0,
    missing: 0,
    unsupported: 0,
    recoverability: "notRecoverable",
    revalidation,
    network: false,
    warnings: [],
    items: [],
    scanIds: ["scan-1"],
  };
}

describe("the confirmation states which revalidation applies (issue #10)", () => {
  it("names file identity where the platform has one", () => {
    render(
      <OperationPreviewDialog
        preview={preview("fileIdentity")}
        open
        onOpenChange={() => {}}
        onConfirm={() => {}}
      />,
    );
    expect(
      screen.getByText(
        "Each file is re-checked by file identity, size and time right before it changes.",
      ),
    ).toBeVisible();
  });

  it("admits the weaker check, and what it cannot see, where there is no identity", () => {
    render(
      <OperationPreviewDialog
        preview={preview("sizeAndTime")}
        open
        onOpenChange={() => {}}
        onConfirm={() => {}}
      />,
    );
    expect(
      screen.getByText(
        "Each file is re-checked by size and modification time only right before it changes; a byte-identical replacement would not be detected.",
      ),
    ).toBeVisible();
  });
});
