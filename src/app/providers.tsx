import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { useState } from "react";
import type { ReactNode } from "react";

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
        <ThemeProvider>{children}</ThemeProvider>
      </QueryClientProvider>
    </BackendProvider>
  );
}
