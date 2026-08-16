import type { ScanDiagnostics } from "../dto/diagnostics";
import type { ScanSummary, StartScansRequest, StartScansResponse } from "../dto/scans";
import { COMMANDS, invokeCommand } from "../invoke";

export function listScans(): Promise<ScanSummary[]> {
  return invokeCommand<ScanSummary[], undefined>(COMMANDS.listScans);
}

export function getScan(scanId: string): Promise<ScanSummary> {
  return invokeCommand<ScanSummary, { scanId: string }>(COMMANDS.getScan, { scanId });
}

export function startScans(request: StartScansRequest): Promise<StartScansResponse> {
  return invokeCommand<StartScansResponse, { request: StartScansRequest }>(COMMANDS.startScans, {
    request,
  });
}

export function cancelScan(scanId: string): Promise<void> {
  return invokeCommand<void, { scanId: string }>(COMMANDS.cancelScan, { scanId });
}

/** Park an enumerating scan; rejects with `SCAN_NOT_PAUSABLE` when too late. */
export function pauseScan(scanId: string): Promise<ScanSummary> {
  return invokeCommand<ScanSummary, { scanId: string }>(COMMANDS.pauseScan, { scanId });
}

export function resumeScan(scanId: string): Promise<ScanSummary> {
  return invokeCommand<ScanSummary, { scanId: string }>(COMMANDS.resumeScan, { scanId });
}

/** Worker budgets, queue pressure and throughput (PRD FR-1400). */
export function getScanDiagnostics(): Promise<ScanDiagnostics> {
  return invokeCommand<ScanDiagnostics, undefined>(COMMANDS.getScanDiagnostics);
}
