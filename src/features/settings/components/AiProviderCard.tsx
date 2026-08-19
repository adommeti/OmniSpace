import { AlertTriangle, CheckCircle2, Loader2 } from "lucide-react";
import { useId, useState } from "react";

import { ConfirmDialog } from "@/components/confirm-dialog";
import { ErrorState } from "@/components/states";
import { StatusBadge } from "@/components/status-badge";
import { Button } from "@/components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { NativeSelect } from "@/components/ui/native-select";
import { Skeleton } from "@/components/ui/skeleton";
import { Switch } from "@/components/ui/switch";
import { MASKED_API_KEY, MAX_API_KEY_LENGTH, secretStorageLabel, toAppError } from "@/lib/tauri";

import {
  useAiModels,
  useAiStatus,
  useClearAiApiKey,
  useSetAiApiKey,
  useTestAiConnection,
  useUpdateAiSettings,
} from "../hooks";

/**
 * Synthetic provider configuration (PRD FR-1101..FR-1103).
 *
 * The key field is write-only: it holds what the user is typing right now, is
 * cleared the moment the backend confirms the save, and is never populated from
 * a response — there is no command that could return the stored key. Once a key
 * is stored the field shows a mask, and the only actions are "replace" and
 * "clear".
 */
export function AiProviderCard() {
  const id = useId();
  const status = useAiStatus();
  const updateSettings = useUpdateAiSettings();
  const setApiKey = useSetAiApiKey();
  const clearApiKey = useClearAiApiKey();
  const testConnection = useTestAiConnection();
  const models = useAiModels(status.data?.configured === true);

  const [keyDraft, setKeyDraft] = useState("");
  const [editingKey, setEditingKey] = useState(false);
  const [baseUrlDraft, setBaseUrlDraft] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);

  const data = status.data;
  const baseUrl = baseUrlDraft ?? data?.baseUrl ?? "";
  const baseUrlDirty = data !== undefined && baseUrlDraft !== null && baseUrlDraft !== data.baseUrl;
  const storeUnavailable = data !== undefined && !data.secretStorageAvailable;

  const saveKey = () => {
    if (!keyDraft.trim()) return;
    setApiKey.mutate(keyDraft, {
      onSuccess: () => {
        setKeyDraft("");
        setEditingKey(false);
      },
    });
  };

  const saveBaseUrl = () => {
    if (!baseUrlDirty || baseUrlDraft === null) return;
    updateSettings.mutate({ baseUrl: baseUrlDraft }, { onSuccess: () => setBaseUrlDraft(null) });
  };

  const mutationError =
    setApiKey.error ?? clearApiKey.error ?? updateSettings.error ?? testConnection.error;

  return (
    <Card className="lg:col-span-2">
      <CardHeader>
        <CardTitle>AI provider</CardTitle>
        <CardDescription>
          Synthetic's OpenAI-compatible API. The key is stored by the operating system and never
          reaches this window; file contents are never sent.
        </CardDescription>
      </CardHeader>
      <CardContent className="flex flex-col gap-4 text-sm">
        {status.isPending && (
          <Skeleton className="h-56" aria-label="Loading AI provider settings" />
        )}
        {status.isError && (
          <ErrorState
            compact
            error={toAppError(status.error)}
            onRetry={() => void status.refetch()}
          />
        )}

        {data && (
          <>
            <div className="flex flex-wrap items-center gap-2">
              {data.configured ? (
                <StatusBadge tone="success">API key configured</StatusBadge>
              ) : (
                <StatusBadge tone="neutral">Not configured</StatusBadge>
              )}
              <StatusBadge tone={data.enabled ? "success" : "neutral"}>
                {data.enabled ? "AI enabled" : "AI off"}
              </StatusBadge>
              <span className="text-muted-foreground text-xs">
                Key store: {secretStorageLabel(data.secretStorage)}
              </span>
            </div>

            {storeUnavailable && (
              <p role="status" className="text-destructive flex items-start gap-2 text-xs">
                <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                This machine has no supported secure credential store, so an API key cannot be saved
                here. OmniSpace will not fall back to storing it unprotected.
              </p>
            )}

            {/* --- API key ------------------------------------------------ */}
            <div className="flex flex-col gap-2">
              <Label htmlFor={`${id}-key`}>API key</Label>
              {data.configured && !editingKey ? (
                <div className="flex flex-wrap items-center gap-2">
                  <Input
                    id={`${id}-key`}
                    value={MASKED_API_KEY}
                    readOnly
                    aria-label="Stored API key (hidden)"
                    className="max-w-64 font-mono"
                  />
                  <Button variant="outline" onClick={() => setEditingKey(true)}>
                    Replace key
                  </Button>
                  <Button
                    variant="outline"
                    onClick={() => setConfirmClear(true)}
                    disabled={clearApiKey.isPending}
                  >
                    {clearApiKey.isPending && (
                      <Loader2 className="animate-spin" aria-hidden="true" />
                    )}
                    Clear key
                  </Button>
                </div>
              ) : (
                <div className="flex flex-wrap items-center gap-2">
                  <Input
                    id={`${id}-key`}
                    type="password"
                    autoComplete="off"
                    spellCheck={false}
                    maxLength={MAX_API_KEY_LENGTH}
                    placeholder="syn_…"
                    value={keyDraft}
                    disabled={storeUnavailable}
                    onChange={(e) => setKeyDraft(e.target.value)}
                    aria-describedby={`${id}-key-hint`}
                    className="max-w-64 font-mono"
                  />
                  <Button
                    onClick={saveKey}
                    disabled={!keyDraft.trim() || setApiKey.isPending || storeUnavailable}
                  >
                    {setApiKey.isPending && <Loader2 className="animate-spin" aria-hidden="true" />}
                    Save key
                  </Button>
                  {data.configured && (
                    <Button
                      variant="ghost"
                      onClick={() => {
                        setEditingKey(false);
                        setKeyDraft("");
                      }}
                    >
                      Cancel
                    </Button>
                  )}
                </div>
              )}
              <p id={`${id}-key-hint`} className="text-muted-foreground text-xs">
                Stored in {secretStorageLabel(data.secretStorage)}. OmniSpace cannot show it again
                once saved.
              </p>
            </div>

            {/* --- Base URL ----------------------------------------------- */}
            <div className="flex flex-col gap-2">
              <Label htmlFor={`${id}-base-url`}>Base URL</Label>
              <div className="flex flex-wrap items-center gap-2">
                <Input
                  id={`${id}-base-url`}
                  value={baseUrl}
                  spellCheck={false}
                  onChange={(e) => setBaseUrlDraft(e.target.value)}
                  aria-describedby={`${id}-base-url-hint`}
                  className="max-w-96 font-mono"
                />
                <Button
                  variant="outline"
                  onClick={saveBaseUrl}
                  disabled={!baseUrlDirty || updateSettings.isPending}
                >
                  Save URL
                </Button>
              </div>
              {data.insecureTransport ? (
                <p
                  id={`${id}-base-url-hint`}
                  role="status"
                  className="text-destructive flex items-start gap-2 text-xs"
                >
                  <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
                  This base URL is not HTTPS. Requests, including your API key, would travel
                  unencrypted — use http:// only for a local development server.
                </p>
              ) : (
                <p id={`${id}-base-url-hint`} className="text-muted-foreground text-xs">
                  Defaults to Synthetic's OpenAI-compatible endpoint.
                </p>
              )}
            </div>

            {/* --- Model -------------------------------------------------- */}
            <div className="flex flex-col gap-2">
              <Label htmlFor={`${id}-model`}>Model</Label>
              <NativeSelect
                id={`${id}-model`}
                value={data.model}
                disabled={updateSettings.isPending}
                onChange={(e) => updateSettings.mutate({ model: e.target.value })}
                aria-describedby={`${id}-model-hint`}
                className="max-w-96"
              >
                <optgroup label="Recommended aliases">
                  {data.suggestedModels.map((model) => (
                    <option key={model.id} value={model.id}>
                      {model.id} — {model.label}
                    </option>
                  ))}
                </optgroup>
                {models.data && models.data.length > 0 && (
                  <optgroup label="Discovered models">
                    {models.data.map((model) => (
                      <option key={model.id} value={model.id}>
                        {model.id}
                      </option>
                    ))}
                  </optgroup>
                )}
                {/* A model the user configured earlier that is in neither list. */}
                {!data.suggestedModels.some((m) => m.id === data.model) &&
                  !(models.data ?? []).some((m) => m.id === data.model) && (
                    <option value={data.model}>{data.model}</option>
                  )}
              </NativeSelect>
              <p id={`${id}-model-hint`} className="text-muted-foreground text-xs">
                {models.isPending && data.configured
                  ? "Discovering models…"
                  : models.isError
                    ? "Model discovery failed; the recommended aliases still work."
                    : "syn: aliases follow Synthetic's current recommended model; pinned ids can be retired."}
              </p>
            </div>

            {/* --- Enable + test ------------------------------------------ */}
            <div className="flex flex-wrap items-center justify-between gap-3 border-t pt-4">
              <div className="flex items-center gap-2">
                <Switch
                  id={`${id}-enabled`}
                  checked={data.enabled}
                  disabled={!data.configured || updateSettings.isPending}
                  onCheckedChange={(enabled) => updateSettings.mutate({ enabled })}
                />
                <Label htmlFor={`${id}-enabled`}>Enable the AI analyst</Label>
              </div>
              <Button
                variant="outline"
                onClick={() => testConnection.mutate()}
                disabled={!data.configured || testConnection.isPending}
              >
                {testConnection.isPending && (
                  <Loader2 className="animate-spin" aria-hidden="true" />
                )}
                Test connection
              </Button>
            </div>

            {testConnection.isSuccess && (
              <p role="status" className="flex items-center gap-2 text-xs">
                <CheckCircle2 className="text-success size-4" aria-hidden="true" />
                Connected in {testConnection.data.elapsedMs} ms — {testConnection.data.modelCount}{" "}
                models available.
              </p>
            )}

            {mutationError && <ErrorState compact error={toAppError(mutationError)} />}
          </>
        )}
      </CardContent>

      <ConfirmDialog
        open={confirmClear}
        onOpenChange={setConfirmClear}
        severity="warning"
        title="Clear the stored API key?"
        description="OmniSpace cannot show it again once cleared — you'll need to re-enter it to use the AI analyst."
        confirmLabel="Clear key"
        pending={clearApiKey.isPending}
        onConfirm={() => clearApiKey.mutate(undefined, { onSuccess: () => setConfirmClear(false) })}
      />
    </Card>
  );
}
