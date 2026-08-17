import { useShell } from "@/app/shell-context";
import { useScans } from "@/features/scans/hooks";

import { AiPanel } from "./components/AiPanel";
import { useScopePath } from "./hooks";

/**
 * The analyst panel as the shell mounts it: reads the current route for scan
 * and scope, and hands chips back to the shell's full-route navigator.
 *
 * This wrapper exists so `AppShell` stays a layout component. It knows where
 * the panel goes; it does not need to know how the panel resolves a folder path.
 */
export function ShellAiPanel() {
  const { route, navigate } = useShell();
  const scanId = route.id === "scans" ? route.scanId : undefined;
  const { data: scans } = useScans();
  const scanName = scans?.find((scan) => scan.scanId === scanId)?.displayName;

  const rawScope = scanId ? route.params?.scope : undefined;
  const scopeId = rawScope !== undefined ? Number.parseInt(rawScope, 10) : undefined;
  const scopePath = useScopePath(
    scanId,
    scopeId !== undefined && Number.isSafeInteger(scopeId) ? scopeId : undefined,
  );

  return (
    <AiPanel scanId={scanId} scanName={scanName} scopePath={scopePath} onNavigate={navigate} />
  );
}
