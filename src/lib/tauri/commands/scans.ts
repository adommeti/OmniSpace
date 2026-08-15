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
