import type {
  OperationCapabilities,
  OperationItemRecord,
  OperationPlan,
  OperationPreview,
  OperationRecord,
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
