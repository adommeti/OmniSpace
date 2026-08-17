import type { ElevationCapabilities, ElevationDeniedPath, ElevationTask } from "../dto/elevation";
import { COMMANDS, invokeCommand } from "../invoke";

export function getElevationCapabilities(): Promise<ElevationCapabilities> {
  return invokeCommand<ElevationCapabilities, undefined>(COMMANDS.getElevationCapabilities);
}

/** Paths this scan recorded as unreadable, so the UI can say what elevation would buy. */
export function getDeniedPaths(args: {
  scanId: string;
  limit: number;
}): Promise<ElevationDeniedPath[]> {
  return invokeCommand<ElevationDeniedPath[], { scanId: string; limit: number }>(
    COMMANDS.getDeniedPaths,
    args,
  );
}

/**
 * Asks for one folder to be re-read with administrator rights. The root travels
 * as an opaque path the backend validates by opening it; the frontend never
 * assembles anything the OS will interpret (PRD §11, ADR-015 decisions 6-7).
 */
export function startElevatedScan(args: { scanId: string; root: string }): Promise<ElevationTask> {
  return invokeCommand<ElevationTask, { scanId: string; root: string }>(
    COMMANDS.startElevatedScan,
    args,
  );
}

export function cancelElevatedTask(args: { taskId: string }): Promise<ElevationTask> {
  return invokeCommand<ElevationTask, { taskId: string }>(COMMANDS.cancelElevatedTask, args);
}
