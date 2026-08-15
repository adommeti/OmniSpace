import type {
  LocationValidation,
  SavedLocation,
  SavedLocationPatch,
  SaveLocationRequest,
  ValidateLocationRequest,
  VolumeInfo,
} from "../dto/locations";
import { COMMANDS, invokeCommand } from "../invoke";

export function listVolumes(): Promise<VolumeInfo[]> {
  return invokeCommand<VolumeInfo[], undefined>(COMMANDS.listVolumes);
}

export function validateLocation(request: ValidateLocationRequest): Promise<LocationValidation> {
  return invokeCommand<LocationValidation, { request: ValidateLocationRequest }>(
    COMMANDS.validateLocation,
    { request },
  );
}

export function listSavedLocations(): Promise<SavedLocation[]> {
  return invokeCommand<SavedLocation[], undefined>(COMMANDS.listSavedLocations);
}

export function saveLocation(request: SaveLocationRequest): Promise<SavedLocation> {
  return invokeCommand<SavedLocation, { request: SaveLocationRequest }>(COMMANDS.saveLocation, {
    request,
  });
}

export function updateSavedLocation(
  locationId: string,
  patch: SavedLocationPatch,
): Promise<SavedLocation> {
  return invokeCommand<SavedLocation, { locationId: string; patch: SavedLocationPatch }>(
    COMMANDS.updateSavedLocation,
    { locationId, patch },
  );
}

export function removeSavedLocation(locationId: string): Promise<void> {
  return invokeCommand<void, { locationId: string }>(COMMANDS.removeSavedLocation, {
    locationId,
  });
}
