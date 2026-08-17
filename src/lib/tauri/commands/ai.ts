import type { AiConnectionTest, AiModel, AiSettingsPatch, AiStatus } from "../dto/ai";
import { COMMANDS, invokeCommand } from "../invoke";

export function getAiStatus(): Promise<AiStatus> {
  return invokeCommand<AiStatus, undefined>(COMMANDS.getAiStatus);
}

export function updateAiSettings(patch: AiSettingsPatch): Promise<AiStatus> {
  return invokeCommand<AiStatus, { patch: AiSettingsPatch }>(COMMANDS.updateAiSettings, { patch });
}

/**
 * The only call that carries the key. It goes to the OS credential store in
 * Rust; the response is plain status, so the value never round-trips back into
 * JavaScript memory or storage.
 */
export function setAiApiKey(key: string): Promise<AiStatus> {
  return invokeCommand<AiStatus, { key: string }>(COMMANDS.setAiApiKey, { key });
}

export function clearAiApiKey(): Promise<AiStatus> {
  return invokeCommand<AiStatus, undefined>(COMMANDS.clearAiApiKey);
}

export function listAiModels(refresh = false): Promise<AiModel[]> {
  return invokeCommand<AiModel[], { refresh: boolean }>(COMMANDS.listAiModels, { refresh });
}

export function testAiConnection(): Promise<AiConnectionTest> {
  return invokeCommand<AiConnectionTest, undefined>(COMMANDS.testAiConnection);
}

/** Stop the in-flight provider call (a slow connection test, say). */
export function cancelAiRequest(): Promise<void> {
  return invokeCommand<void, undefined>(COMMANDS.cancelAiRequest);
}
