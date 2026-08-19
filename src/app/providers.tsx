import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";

import { OperationStartedAnnouncement, useOperationEvents } from "@/features/operations";
import { useScanEventSync } from "@/features/scans/hooks";
import { BackendProvider, type OmniSpaceBackend } from "@/lib/backend";

import { ThemeProvider } from "./theme";

function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        // Backend data is local IPC but is still treated as remote data.
        retry: 1,
        staleTime: 5_000,
        refetchOnWindowFocus: false,
      },
    },
  });
}

/** Mounts once under the providers; pushes backend scan events into the cache. */
function ScanEventBridge() {
  useScanEventSync();
  return null;
}

/**
 * Mounts once under the providers, so an operation started from anywhere (the
 * scan workspace, not just the Operations page) still updates the cached
 * record as it runs. `OperationsPage` used to be the only place this hook was
 * mounted, which meant progress silently went nowhere for a user who never
 * navigated there. See `useOperationEvents` for why this is safe to run
 * whether or not anything is in flight.
 */
function OperationEventBridge() {
  useOperationEvents();
  return null;
}

export function AppProviders({
  backend,
  children,
}: {
  backend?: OmniSpaceBackend;
  children: ReactNode;
}) {
  const [queryClient] = useState(createQueryClient);
  return (
    <BackendProvider backend={backend}>
      <QueryClientProvider client={queryClient}>
        <ScanEventBridge />
        <OperationEventBridge />
        <ThemeProvider>
          {children}
          <OperationStartedAnnouncement />
        </ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>
  );
}
