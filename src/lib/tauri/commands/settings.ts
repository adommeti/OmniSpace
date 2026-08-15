import type { AppSettings } from "../dto/settings";
import { COMMANDS, invokeCommand } from "../invoke";

export function getAppSettings(): Promise<AppSettings> {
  return invokeCommand<AppSettings, undefined>(COMMANDS.getAppSettings);
}

export function updateAppSettings(settings: AppSettings): Promise<AppSettings> {
  return invokeCommand<AppSettings, { settings: AppSettings }>(COMMANDS.updateAppSettings, {
    settings,
  });
}
