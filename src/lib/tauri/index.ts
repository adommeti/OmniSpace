export * from "./errors";
export { isBackendAvailable, COMMANDS, type CommandName } from "./invoke";
export { subscribe, subscribeFileDrop, type EventName, type FileDropEvent } from "./events";
export type { AppInfo } from "./dto/app";
export type {
  PerformancePreset,
  RejectedScanTarget,
  ReparsePolicy,
  ScanEvent,
  ScanOptions,
  ScanPhase,
  ScanProfileId,
  ScanProgress,
  ScanSource,
  ScanState,
  ScanSummary,
  ScanTargetRequest,
  StartedScan,
  StartScansRequest,
  StartScansResponse,
  TargetKind,
} from "./dto/scans";
export {
  ACTIVE_SCAN_STATES,
  PERFORMANCE_PRESETS,
  REPARSE_POLICIES,
  SCAN_PROFILES,
  canPauseScan,
  isActiveScan,
} from "./dto/scans";
export type {
  BudgetSnapshot,
  DiagnosticsClientInfo,
  ExportDiagnosticsRequest,
  PipelineMetrics,
  ResourceSnapshot,
  ScanDiagnostics,
  ScanSessionSnapshot,
  ScanTargetInfo,
} from "./dto/diagnostics";
export type {
  LocationAccess,
  LocationValidation,
  SavedLocation,
  SavedLocationPatch,
  SaveLocationRequest,
  ValidateLocationRequest,
  VolumeInfo,
  VolumeKind,
} from "./dto/locations";
export type {
  AgeBreakdown,
  AgeBreakdownRequest,
  AgeBucket,
  Breakdown,
  DirectoryStats,
  ExtensionStat,
  HardLinkStats,
  FileRecord,
  NodeEntry,
  NodeFilter,
  NodeSortKey,
  ObjectType,
  OwnerBreakdownRequest,
  OwnerStat,
  Page,
  PageRequest,
  ScanErrorEntry,
  ScopeSummary,
  SearchRequest,
  SearchResult,
  SearchTotals,
  SortDirection,
  SortSpec,
} from "./dto/query";
export { DEFAULT_AGE_THRESHOLDS_DAYS, MAX_BREAKDOWN_LIMIT, MAX_PAGE_SIZE } from "./dto/query";
export type {
  DuplicateEvent,
  DuplicateEventKind,
  DuplicateFailure,
  DuplicateFailureKind,
  DuplicateFile,
  DuplicateGroup,
  DuplicatePerformancePreset,
  DuplicatePhase,
  DuplicateProgress,
  DuplicateRun,
  DuplicateRunConfig,
  DuplicateRunState,
  DuplicateScope,
  StartDuplicateRunRequest,
} from "./dto/duplicates";
export {
  ACTIVE_DUPLICATE_STATES,
  DEFAULT_DUPLICATE_CONFIG,
  isActiveDuplicateRun,
  MAX_DUPLICATE_SCOPES,
} from "./dto/duplicates";
export type {
  CollisionPolicy,
  DestinationPickKind,
  ItemIssue,
  ItemOutcome,
  OperationCapabilities,
  OperationEvent,
  OperationEventKind,
  OperationItemRecord,
  OperationItemRef,
  OperationKind,
  OperationKindId,
  OperationPlan,
  OperationPlanGroup,
  OperationPreview,
  OperationProgress,
  OperationRecord,
  OperationState,
  OperationTone,
  PreviewItem,
  QuarantineRootEntry,
  Recoverability,
  Revalidation,
} from "./dto/operations";
export {
  ACTIVE_OPERATION_STATES,
  DEFAULT_COLLISION_POLICY,
  OPERATION_LABELS,
  OPERATION_TONE,
  everyCopySelectedWarning,
  fullySelectedGroups,
  isActiveOperation,
  planGroupKey,
  removesOriginals,
} from "./dto/operations";
export type {
  AppSettings,
  OperationDefaults,
  PerformanceSettings,
  ScanDefaultSettings,
  ShareQuarantine,
  SmbQuarantineSettings,
} from "./dto/settings";
export { DEFAULT_APP_SETTINGS, PERFORMANCE_LIMITS } from "./dto/settings";
export type {
  ExportOutcome,
  ExportReportRequest,
  ExportScanRequest,
  ImportExportProgress,
  ImportOutcome,
  JobKind,
  JobPhase,
  ReportDataset,
  ReportScope,
  ReportSizeMode,
} from "./dto/importExport";
export { isActiveImportExportPhase } from "./dto/importExport";
export type {
  AiChatRequest,
  AiChatTurn,
  AiChatUsage,
  AiConnectionTest,
  AiEvent,
  AiEventKind,
  AiModel,
  AiSettingsPatch,
  AiStatus,
  AnalystAnswer,
  ChipView,
  SecretStorageKind,
  SuggestedModel,
  ToolChip,
  ToolInvocation,
} from "./dto/ai";
export {
  CHIP_VIEWS,
  isChipView,
  MASKED_API_KEY,
  MAX_API_KEY_LENGTH,
  MAX_HISTORY_TURN_LENGTH,
  MAX_HISTORY_TURNS,
  MAX_QUESTION_LENGTH,
  secretStorageLabel,
} from "./dto/ai";
export type {
  ElevationCapabilities,
  ElevationDeniedPath,
  ElevationTask,
  ElevationTaskState,
  ElevationTone,
} from "./dto/elevation";
export {
  ACTIVE_ELEVATION_STATES,
  ELEVATED_BADGE_LABEL,
  ELEVATION_STATE_LABELS,
  ELEVATION_STATE_TONE,
  MAX_DENIED_PATHS,
  UNSIGNED_PUBLISHER_WARNING,
  isActiveElevationTask,
} from "./dto/elevation";
export {
  checkForUpdate,
  installUpdate,
  type AvailableUpdate,
  type UpdateProgress,
} from "./updates";
export { getAppInfo } from "./commands/app";
export * as aiCommands from "./commands/ai";
export * as diagnosticsCommands from "./commands/diagnostics";
export * as elevationCommands from "./commands/elevation";
export * as duplicateCommands from "./commands/duplicates";
export * as importExportCommands from "./commands/importExport";
export * as locationCommands from "./commands/locations";
export * as operationCommands from "./commands/operations";
export * as queryCommands from "./commands/query";
export * as scanCommands from "./commands/scans";
export * as settingsCommands from "./commands/settings";
