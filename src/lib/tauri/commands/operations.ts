import type {
  DestinationPickKind,
  OperationCapabilities,
  OperationItemRecord,
  OperationItemRef,
  OperationPlan,
  OperationPreview,
  OperationRecord,
  QuarantineRootEntry,
} from "../dto/operations";
import type { Page, PageRequest } from "../dto/query";
import { COMMANDS, invokeCommand } from "../invoke";

export function getOperationCapabilities(forPath?: string): Promise<OperationCapabilities> {
  return invokeCommand<OperationCapabilities, { forPath?: string }>(
    COMMANDS.getOperationCapabilities,
    { forPath },
  );
}

export function previewOperation(plan: OperationPlan): Promise<OperationPreview> {
  return invokeCommand<OperationPreview, { plan: OperationPlan }>(COMMANDS.previewOperation, {
    plan,
  });
}

/** Releases a preview the user dismissed without confirming. */
export function discardOperationPreview(operationId: string): Promise<void> {
  return invokeCommand<void, { operationId: string }>(COMMANDS.discardOperationPreview, {
    operationId,
  });
}

export function executeOperation(operationId: string): Promise<OperationRecord> {
  return invokeCommand<OperationRecord, { operationId: string }>(COMMANDS.executeOperation, {
    operationId,
  });
}

export function cancelOperation(operationId: string): Promise<void> {
  return invokeCommand<void, { operationId: string }>(COMMANDS.cancelOperation, { operationId });
}

export function listOperations(limit?: number): Promise<OperationRecord[]> {
  return invokeCommand<OperationRecord[], { limit?: number }>(COMMANDS.listOperations, { limit });
}

export function getOperation(operationId: string): Promise<OperationRecord> {
  return invokeCommand<OperationRecord, { operationId: string }>(COMMANDS.getOperation, {
    operationId,
  });
}

export function getOperationItems(args: {
  operationId: string;
  page: PageRequest;
}): Promise<Page<OperationItemRecord>> {
  return invokeCommand<Page<OperationItemRecord>, { operationId: string; page: PageRequest }>(
    COMMANDS.getOperationItems,
    args,
  );
}

export function deleteOperation(operationId: string): Promise<void> {
  return invokeCommand<void, { operationId: string }>(COMMANDS.deleteOperation, { operationId });
}

/** Which quarantine root each share in the selection would use. Read-only. */
export function resolveQuarantineRoots(items: OperationItemRef[]): Promise<QuarantineRootEntry[]> {
  return invokeCommand<QuarantineRootEntry[], { items: OperationItemRef[] }>(
    COMMANDS.resolveQuarantineRoots,
    { items },
  );
}

/**
 * Native destination picker on the Rust side. `startIn` is the current field
 * value; the backend opens there when it is an existing directory, else at the
 * matching Settings default. `null` means the dialog was dismissed, not an error.
 */
export function pickDestination(
  kind: DestinationPickKind,
  startIn: string | null,
): Promise<string | null> {
  return invokeCommand<string | null, { kind: DestinationPickKind; startIn: string | null }>(
    COMMANDS.pickDestination,
    { kind, startIn },
  );
}
