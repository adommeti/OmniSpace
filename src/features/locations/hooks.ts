import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { useBackend } from "@/lib/backend";
import type { SavedLocationPatch, SaveLocationRequest } from "@/lib/tauri";

export const locationKeys = {
  all: ["locations"] as const,
  saved: () => [...locationKeys.all, "saved"] as const,
  volumes: () => [...locationKeys.all, "volumes"] as const,
};

export function useSavedLocations() {
  const backend = useBackend();
  return useQuery({ queryKey: locationKeys.saved(), queryFn: () => backend.listSavedLocations() });
}

/** Drive letters are cheap to enumerate but can change (USB, VPN); keep them fresh. */
export function useVolumes(enabled = true) {
  const backend = useBackend();
  return useQuery({
    queryKey: locationKeys.volumes(),
    queryFn: () => backend.listVolumes(),
    staleTime: 10_000,
    enabled,
  });
}

export function useValidateLocation() {
  const backend = useBackend();
  return useMutation({ mutationFn: (path: string) => backend.validateLocation({ path }) });
}

export function useSaveLocation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (request: SaveLocationRequest) => backend.saveLocation(request),
    onSuccess: () => void client.invalidateQueries({ queryKey: locationKeys.saved() }),
  });
}

export function useUpdateSavedLocation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: ({ locationId, patch }: { locationId: string; patch: SavedLocationPatch }) =>
      backend.updateSavedLocation(locationId, patch),
    onSuccess: () => void client.invalidateQueries({ queryKey: locationKeys.saved() }),
  });
}

export function useRemoveSavedLocation() {
  const backend = useBackend();
  const client = useQueryClient();
  return useMutation({
    mutationFn: (locationId: string) => backend.removeSavedLocation(locationId),
    onSuccess: () => void client.invalidateQueries({ queryKey: locationKeys.saved() }),
  });
}
