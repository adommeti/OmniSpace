import type {
  AiChatRequest,
  AiConnectionTest,
  AiModel,
  AiSettingsPatch,
  AiStatus,
  AnalystAnswer,
} from "../dto/ai";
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

/**
 * Ask the analyst a question. Answer text and tool chips arrive over
 * `ai://delta` / `ai://state` while this promise is still pending; the
 * resolved value is the same answer assembled.
 */
export function sendAiChat(request: AiChatRequest): Promise<AnalystAnswer> {
  return invokeCommand<AnalystAnswer, { request: AiChatRequest }>(COMMANDS.sendAiChat, {
    request,
  });
}

/** Stop the in-flight provider call (a slow connection test or a long answer). */
export function cancelAiRequest(): Promise<void> {
  return invokeCommand<void, undefined>(COMMANDS.cancelAiRequest);
}
