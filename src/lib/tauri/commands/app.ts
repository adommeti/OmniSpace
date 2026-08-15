import type { AppInfo } from "../dto/app";
import { COMMANDS, invokeCommand } from "../invoke";

export function getAppInfo(): Promise<AppInfo> {
  return invokeCommand<AppInfo, undefined>(COMMANDS.getAppInfo);
}
