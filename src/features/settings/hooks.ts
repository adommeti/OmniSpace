import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { useBackend } from "@/lib/backend";
import type { AppSettings } from "@/lib/tauri";

export const settingsKeys = {
  all: ["settings"] as const,
  app: () => [...settingsKeys.all, "app"] as const,
};

/** Non-secret app settings (PRD FR-1300). Secrets never travel through this hook. */
export function useAppSettings() {
  const backend = useBackend();
  return useQuery({ queryKey: settingsKeys.app(), queryFn: () => backend.getAppSettings() });
}

export function useUpdateAppSettings() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (settings: AppSettings) => backend.updateAppSettings(settings),
    onSuccess: (saved) => client.setQueryData(settingsKeys.app(), saved),
  });
}
