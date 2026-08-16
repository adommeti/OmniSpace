import type {
  DuplicateFailure,
  DuplicateFile,
  DuplicateGroup,
  DuplicateRun,
  StartDuplicateRunRequest,
} from "../dto/duplicates";
import type { Page, PageRequest } from "../dto/query";
import { COMMANDS, invokeCommand } from "../invoke";

export function startDuplicateRun(request: StartDuplicateRunRequest): Promise<DuplicateRun> {
  return invokeCommand<DuplicateRun, { request: StartDuplicateRunRequest }>(
    COMMANDS.startDuplicateRun,
    { request },
  );
}

export function cancelDuplicateRun(runId: string): Promise<void> {
  return invokeCommand<void, { runId: string }>(COMMANDS.cancelDuplicateRun, { runId });
}

export function listDuplicateRuns(): Promise<DuplicateRun[]> {
  return invokeCommand<DuplicateRun[], undefined>(COMMANDS.listDuplicateRuns);
}

export function getDuplicateRun(runId: string): Promise<DuplicateRun> {
  return invokeCommand<DuplicateRun, { runId: string }>(COMMANDS.getDuplicateRun, { runId });
}

export function deleteDuplicateRun(runId: string): Promise<void> {
  return invokeCommand<void, { runId: string }>(COMMANDS.deleteDuplicateRun, { runId });
}

export function getDuplicateGroups(args: {
  runId: string;
  page: PageRequest;
}): Promise<Page<DuplicateGroup>> {
  return invokeCommand<Page<DuplicateGroup>, { runId: string; page: PageRequest }>(
    COMMANDS.getDuplicateGroups,
    args,
  );
}

export function getDuplicateGroupFiles(args: {
  runId: string;
  groupId: number;
  page: PageRequest;
}): Promise<Page<DuplicateFile>> {
  return invokeCommand<Page<DuplicateFile>, { runId: string; groupId: number; page: PageRequest }>(
    COMMANDS.getDuplicateGroupFiles,
    args,
  );
}

export function getDuplicateFailures(args: {
  runId: string;
  page: PageRequest;
}): Promise<Page<DuplicateFailure>> {
  return invokeCommand<Page<DuplicateFailure>, { runId: string; page: PageRequest }>(
    COMMANDS.getDuplicateFailures,
    args,
  );
}
