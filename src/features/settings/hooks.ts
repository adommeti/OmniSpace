import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { useBackend } from "@/lib/backend";
import type { AiSettingsPatch, AiStatus, AppSettings } from "@/lib/tauri";

export const settingsKeys = {
  all: ["settings"] as const,
  app: () => [...settingsKeys.all, "app"] as const,
  ai: () => [...settingsKeys.all, "ai"] as const,
  aiModels: () => [...settingsKeys.all, "ai", "models"] as const,
};

/** Non-secret app settings (PRD FR-1300). Secrets never travel through this hook. */
export function useAppSettings() {
  const backend = useBackend();
  return useQuery({ queryKey: settingsKeys.app(), queryFn: () => backend.getAppSettings() });
}

/**
 * Saves one or more sections. The full document the backend expects is
 * assembled when the save actually runs, from whatever the cache holds then,
 * and saves share one mutation scope so overlapping card saves run in order:
 * the second sees the first's result instead of the snapshot both were
 * clicked against (the backend is a full replace, and `version` is not a
 * revision counter).
 */
export function useUpdateAppSettings() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    scope: { id: "app-settings" },
    mutationFn: async (patch: Partial<AppSettings>) => {
      const current =
        client.getQueryData<AppSettings>(settingsKeys.app()) ?? (await backend.getAppSettings());
      return backend.updateAppSettings({ ...current, ...patch });
    },
    onSuccess: (saved) => client.setQueryData(settingsKeys.app(), saved),
  });
}

// ---------------------------------------------------------------------------
// AI provider (PRD FR-1101..FR-1103)
//
// Every mutation below answers with `AiStatus`, which carries presence of a key
// and never a key. Nothing in this file holds key material in React state.
// ---------------------------------------------------------------------------

export function useAiStatus() {
  const backend = useBackend();
  return useQuery({ queryKey: settingsKeys.ai(), queryFn: () => backend.getAiStatus() });
}

export function useUpdateAiSettings() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (patch: AiSettingsPatch) => backend.updateAiSettings(patch),
    onSuccess: (status) => applyStatus(client, status),
  });
}

/** Hands a pasted key to the backend. The key is not kept anywhere in the UI. */
export function useSetAiApiKey() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (key: string) => backend.setAiApiKey(key),
    onSuccess: (status) => applyStatus(client, status),
  });
}

export function useClearAiApiKey() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: () => backend.clearAiApiKey(),
    onSuccess: (status) => applyStatus(client, status),
  });
}

/** Discovered models. Only asked for once a key is stored. */
export function useAiModels(enabled: boolean) {
  const backend = useBackend();
  return useQuery({
    queryKey: settingsKeys.aiModels(),
    queryFn: () => backend.listAiModels(),
    enabled,
  });
}

export function useTestAiConnection() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: () => backend.testAiConnection(),
    onSuccess: () => client.invalidateQueries({ queryKey: settingsKeys.aiModels() }),
  });
}

/**
 * A changed key or base URL invalidates the cached model list, matching the
 * backend, which drops its own cache on the same events.
 */
function applyStatus(client: ReturnType<typeof useQueryClient>, status: AiStatus) {
  client.setQueryData(settingsKeys.ai(), status);
  void client.invalidateQueries({ queryKey: settingsKeys.aiModels() });
}
