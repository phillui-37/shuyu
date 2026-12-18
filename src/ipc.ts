// Typed IPC client for the reader host commands and events.
// (docs/stage1-contract.md §3). Inside the Tauri runtime every call goes to the real host;
// the in-memory mock is used ONLY when `__TAURI_INTERNALS__` is absent (vite dev / preview).

import { invoke, addPluginListener } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  BatteryStatus,
  BookCacheMutationResponse,
  BookCacheProgress,
  BookCacheStatus,
  CacheWebDavBookInput,
  RecoveryConfirmation,
  CacheWebDavBookResponse,
  ConflictChoice,
  DavAccountPublic,
  DavAccountPurpose,
  DavBinding,
  DavConnectionStatus,
  DavDirectoryListing,
  DavBatchImportEntry,
  DavBatchImportResponse,
  ResolveConflictResponse,
  SaveDavAccountInput,
  SyncManualChecksInput,
  ManualChecksSyncOutcome,
  DebugFeedbackRecord,
  DebugFeedbackSyncOutcome,
  SyncNowInput,
  SyncNowResponse,
  SyncStateSummary,
  BootstrapState,
  ExportedSiteProfile,
  ProfileValidationResult,
  ProviderSpreadAcceptance,
  SpreadMode,
  CandidateMatch,
  CheckStatus,
  EpubChapterPayload,
  ExternalReaderNavigatedPayload,
  LocalBookOpenResult,
  LocalInspectionResponse,
  OpenExternalReaderResult,
  PageTurnDirection,
  ProbeResult,
  ReadingDirection,
  RestoreOutcome,
  SiteProfileSummary,
  ShelfTagScope,
  SourcePosition,
  Stage1Capability,
  Stage1CheckRecord,
  UpdateCheckResult,
  UpgradeSyncSchemaResponse,
  UpsertSourceInput,
  WorkDetailsInput,
  WorkStatus,
  WorkSummary,
  ReaderSettings,
} from "./types";

export * from "./types.ts";

export const EXTERNAL_READER_NAVIGATED = "external-reader-navigated";
export const HEADER_HEIGHT_LOGICAL = 48;

export const isTauri: boolean = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

interface CommandMap {
  get_bootstrap_state: { args: undefined; result: BootstrapState };
  save_site_profile: { args: { profileJson: string }; result: SiteProfileSummary };
  validate_site_profile: { args: { profileJson: string }; result: ProfileValidationResult };
  export_site_profile: { args: { profileId: string }; result: ExportedSiteProfile };
  test_live_site_profile: { args: { profileJson: string }; result: ProbeResult };
  set_provider_spread_acceptance: {
    args: { providerId: string; platform: string; mode: SpreadMode; accepted: boolean };
    result: ProviderSpreadAcceptance[];
  };
  test_site_profile: { args: { profileJson: string; url: string; html: string }; result: ProbeResult };
  open_external_reader: {
    args: { providerId: string; url: string; headerHeightLogical: number };
    result: OpenExternalReaderResult;
  };
  set_external_reader_visible: { args: { visible: boolean; headerHeightLogical?: number }; result: void };
  external_reader_back: { args: undefined; result: { handled: boolean } };
  finish_system_back: { args: { requestId: number; handled: boolean; accepted?: boolean }; result: void };
  finish_app_close: { args: { requestId: number }; result: void };
  set_reading_mode: { args: { reading: boolean }; result: void };
  take_pending_open_file: { args: undefined; result: { path: string; fileName: string } | null };
  get_battery_status: { args: undefined; result: BatteryStatus };
  check_for_update: { args: { force?: boolean }; result: UpdateCheckResult };
  open_external_url: { args: { url: string }; result: void };
  close_external_reader: { args: undefined; result: void };
  probe_external_page: { args: { providerId: string }; result: ProbeResult };
  upsert_source_and_position: { args: { input: UpsertSourceInput; davBinding?: DavBinding }; result: WorkSummary[] };
  restore_external_position: { args: { sourceId: string }; result: RestoreOutcome };
  set_work_status: { args: { workId: string; status: WorkStatus }; result: WorkSummary[] };
  set_shelf_tags: { args: { workId: string; scope: ShelfTagScope; tags: string[] }; result: WorkSummary[] };
  rename_series: { args: { seriesId: string; name: string }; result: WorkSummary[] };
  update_work_details: { args: WorkDetailsInput; result: WorkSummary[] };
  detach_source: { args: { sourceId: string }; result: WorkSummary[] };
  save_stage1_check: {
    args: { platform: string; providerId: string; capability: Stage1Capability; status: CheckStatus; notes: string };
    result: Stage1CheckRecord[];
  };
  pick_local_book_file: { args: undefined; result: string | null };
  import_local_file_bytes: {
    args: { fileName: string; bytes: number[] };
    result: LocalInspectionResponse;
  };
  inspect_local_file: { args: { path: string; displayName?: string | null }; result: LocalInspectionResponse };
  match_local_candidates: {
    args: {
      providerId: string;
      fileHash?: string | null;
      identityKey?: string | null;
      title?: string | null;
      author?: string | null;
      editionLabel?: string | null;
    };
    result: CandidateMatch[];
  };
  open_local_book: { args: { sourceId: string }; result: LocalBookOpenResult };
  relink_local_source_file: { args: { sourceId: string; newPath: string } & RecoveryConfirmation; result: LocalBookOpenResult };
  load_epub_chapter: { args: { sourceId: string; spineIndex: number }; result: EpubChapterPayload };
  read_local_book_bytes: { args: { sourceId: string }; result: ArrayBuffer };
  save_local_position: {
    args: {
      sourceId: string;
      position: SourcePosition;
      directionPref?: ReadingDirection | null;
      pageTurnDirection?: PageTurnDirection | null;
    };
    result: WorkSummary[];
  };
  save_reader_settings: { args: { settings: ReaderSettings }; result: BootstrapState };
  list_webdav_configs: { args: { purpose?: DavAccountPurpose } | undefined; result: DavAccountPublic[] };
  get_webdav_config: { args: { accountId: string }; result: DavAccountPublic | null };
  save_webdav_config: { args: { input: SaveDavAccountInput }; result: DavAccountPublic };
  test_webdav_connection: { args: { accountId: string }; result: DavConnectionStatus };
  list_webdav_directory: { args: DavBinding; result: DavDirectoryListing };
  get_cached_webdav_directory: { args: DavBinding; result: DavDirectoryListing | null };
  batch_import_webdav_records: {
    args: { accountId: string; dirHref?: string | null; entries?: DavBatchImportEntry[] | null; expectedGeneration?: number | null };
    result: DavBatchImportResponse;
  };
  cache_webdav_book: { args: CacheWebDavBookInput; result: CacheWebDavBookResponse };
  get_book_cache_status: { args: undefined; result: BookCacheStatus };
  set_book_cache_limit: { args: { maxBytes: number | null; activeSourceId?: string | null }; result: BookCacheMutationResponse };
  clear_book_cache_entry: { args: { accountId: string; href: string; activeSourceId?: string | null }; result: BookCacheMutationResponse };
  clear_all_book_cache: { args: { activeSourceId?: string | null }; result: BookCacheMutationResponse };
  clear_source_cache: { args: { sourceId: string; activeSourceId?: string | null }; result: BookCacheMutationResponse };
  delete_source: { args: { sourceId: string; activeSourceId?: string | null }; result: BookCacheMutationResponse };
  delete_work: { args: { workId: string; activeSourceId?: string | null }; result: BookCacheMutationResponse };
  get_sync_state: { args: { targetId: string }; result: SyncStateSummary };
  set_sync_offline: { args: { offline: boolean; targetId?: string | null }; result: SyncStateSummary };
  set_sync_schema_version: { args: { schemaVersion: number; targetId?: string | null }; result: SyncStateSummary };
  sync_now: { args: SyncNowInput; result: SyncNowResponse };
  upgrade_sync_schema_v2: { args: SyncNowInput; result: UpgradeSyncSchemaResponse };
  sync_manual_checks: { args: SyncManualChecksInput; result: ManualChecksSyncOutcome };
  add_debug_feedback: { args: { text: string; id?: string | null }; result: DebugFeedbackRecord[] };
  remove_debug_feedback: { args: { id: string }; result: DebugFeedbackRecord[] };
  clear_debug_feedback: { args: { ids?: string[] | null }; result: DebugFeedbackRecord[] };
  sync_debug_feedback: { args: SyncManualChecksInput; result: DebugFeedbackSyncOutcome };
  resolve_sync_conflict: {
    args: { targetId: string; conflictId: string; revision: string; choice: ConflictChoice };
    result: ResolveConflictResponse;
  };
  save_work_cover: { args: { workId: string; coverDataUrl: string }; result: WorkSummary[] };
}

export type CommandName = keyof CommandMap;
type Handler = <K extends CommandName>(cmd: K, args: CommandMap[K]["args"]) => Promise<CommandMap[K]["result"]>;

let mockHandler: Handler | null = null;
let mockListen: ((cb: (p: ExternalReaderNavigatedPayload) => void) => () => void) | null = null;

async function loadMock(): Promise<void> {
  if (mockHandler) return;
  const mod = await import("./mock.ts");
  mockHandler = mod.mockInvoke as Handler;
  mockListen = mod.mockListen;
}

async function call<K extends CommandName>(cmd: K, args: CommandMap[K]["args"]): Promise<CommandMap[K]["result"]> {
  if (isTauri) {
    return invoke<CommandMap[K]["result"]>(cmd, args as Record<string, unknown> | undefined);
  }
  await loadMock();
  return mockHandler!(cmd, args);
}

export const ipc = {
  getBootstrapState: () => call("get_bootstrap_state", undefined),
  saveSiteProfile: (profileJson: string) => call("save_site_profile", { profileJson }),
  validateSiteProfile: (profileJson: string) => call("validate_site_profile", { profileJson }),
  exportSiteProfile: (profileId: string) => call("export_site_profile", { profileId }),
  testLiveSiteProfile: (profileJson: string) => call("test_live_site_profile", { profileJson }),
  setProviderSpreadAcceptance: (providerId: string, platform: string, mode: SpreadMode, accepted: boolean) =>
    call("set_provider_spread_acceptance", { providerId, platform, mode, accepted }),
  testSiteProfile: (profileJson: string, url: string, html: string) =>
    call("test_site_profile", { profileJson, url, html }),
  openExternalReader: (providerId: string, url: string, headerHeightLogical = HEADER_HEIGHT_LOGICAL) =>
    call("open_external_reader", { providerId, url, headerHeightLogical }),
  setExternalReaderVisible: (visible: boolean, headerHeightLogical?: number) =>
    call(
      "set_external_reader_visible",
      headerHeightLogical === undefined ? { visible } : { visible, headerHeightLogical },
    ),
  externalReaderBack: () => call("external_reader_back", undefined),
  ackBackRequest: (requestId: number) => call("finish_system_back", { requestId, handled: false, accepted: true }),
  allowSystemBack: (requestId: number, handled: boolean) => call("finish_system_back", { requestId, handled }),
  finishAppClose: (requestId: number) => call("finish_app_close", { requestId }),
  setReadingMode: (reading: boolean) => call("set_reading_mode", { reading }),
  takePendingOpenFile: () => call("take_pending_open_file", undefined),
  getBatteryStatus: () => call("get_battery_status", undefined),
  checkForUpdate: (force = false) => call("check_for_update", { force }),
  openExternalUrl: (url: string) => call("open_external_url", { url }),
  closeExternalReader: () => call("close_external_reader", undefined),
  probeExternalPage: (providerId: string) => call("probe_external_page", { providerId }),
  upsertSourceAndPosition: (input: UpsertSourceInput, davBinding?: DavBinding) =>
    call("upsert_source_and_position", { input, davBinding }),
  restoreExternalPosition: (sourceId: string) => call("restore_external_position", { sourceId }),
  setWorkStatus: (workId: string, status: WorkStatus) => call("set_work_status", { workId, status }),
  setShelfTags: (workId: string, scope: ShelfTagScope, tags: string[]) =>
    call("set_shelf_tags", { workId, scope, tags }),
  renameSeries: (seriesId: string, name: string) =>
    call("rename_series", { seriesId, name }),
  updateWorkDetails: (input: WorkDetailsInput) => call("update_work_details", input),
  detachSource: (sourceId: string) => call("detach_source", { sourceId }),
  saveStage1Check: (
    platform: string,
    providerId: string,
    capability: Stage1Capability,
    status: CheckStatus,
    notes: string,
  ) => call("save_stage1_check", { platform, providerId, capability, status, notes }),
  pickLocalBookFile: () => call("pick_local_book_file", undefined),
  importLocalFileBytes: (fileName: string, buffer: ArrayBuffer) =>
    call("import_local_file_bytes", { fileName, bytes: Array.from(new Uint8Array(buffer)) }),
  inspectLocalFile: (path: string, displayName?: string | null) =>
    call("inspect_local_file", { path, displayName: displayName ?? null }),
  matchLocalCandidates: (params: {
    providerId: string;
    fileHash?: string | null;
    identityKey?: string | null;
    title?: string | null;
    author?: string | null;
    editionLabel?: string | null;
  }) => call("match_local_candidates", params),
  openLocalBook: (sourceId: string) => call("open_local_book", { sourceId }),
  relinkLocalSourceFile: (sourceId: string, newPath: string, confirmChanged?: boolean, expectedCandidateHash?: string | null, expectedSourceRevision?: string | null) =>
    call("relink_local_source_file", { sourceId, newPath, confirmChanged, expectedCandidateHash, expectedSourceRevision }),
  listWebdavConfigs: (purpose?: DavAccountPurpose) =>
    call("list_webdav_configs", purpose ? { purpose } : undefined),
  getWebdavConfig: (accountId: string) => call("get_webdav_config", { accountId }),
  saveWebdavConfig: (input: SaveDavAccountInput) => call("save_webdav_config", { input }),
  testWebdavConnection: (accountId: string) => call("test_webdav_connection", { accountId }),
  listWebdavDirectory: (accountId: string, href: string) => call("list_webdav_directory", { accountId, href }),
  getCachedWebdavDirectory: (accountId: string, href: string) => call("get_cached_webdav_directory", { accountId, href }),
  batchImportWebdavRecords: (
    accountId: string,
    dirHref?: string | null,
    entries?: DavBatchImportEntry[] | null,
    expectedGeneration?: number | null,
  ) => call("batch_import_webdav_records", { accountId, dirHref, entries, expectedGeneration }),
  cacheWebdavBook: (input: CacheWebDavBookInput) => call("cache_webdav_book", input),
  getBookCacheStatus: () => call("get_book_cache_status", undefined),
  setBookCacheLimit: (maxBytes: number | null, activeSourceId?: string | null) =>
    call("set_book_cache_limit", { maxBytes, activeSourceId: activeSourceId ?? null }),
  clearBookCacheEntry: (accountId: string, href: string, activeSourceId?: string | null) =>
    call("clear_book_cache_entry", { accountId, href, activeSourceId: activeSourceId ?? null }),
  clearAllBookCache: (activeSourceId?: string | null) =>
    call("clear_all_book_cache", { activeSourceId: activeSourceId ?? null }),
  clearSourceCache: (sourceId: string, activeSourceId?: string | null) =>
    call("clear_source_cache", { sourceId, activeSourceId: activeSourceId ?? null }),
  deleteSource: (sourceId: string, activeSourceId?: string | null) =>
    call("delete_source", { sourceId, activeSourceId: activeSourceId ?? null }),
  deleteWork: (workId: string, activeSourceId?: string | null) =>
    call("delete_work", { workId, activeSourceId: activeSourceId ?? null }),
  getSyncState: (targetId: string) => call("get_sync_state", { targetId }),
  setSyncOffline: (offline: boolean, targetId?: string | null) =>
    call("set_sync_offline", { offline, targetId }),
  setSyncSchemaVersion: (schemaVersion: number, targetId?: string | null) =>
    call("set_sync_schema_version", { schemaVersion, targetId }),
  syncNow: (input: SyncNowInput) => call("sync_now", input),
  upgradeSyncSchemaV2: (input: SyncNowInput) => call("upgrade_sync_schema_v2", input),
  syncManualChecks: (input: SyncManualChecksInput) => call("sync_manual_checks", input),
  addDebugFeedback: (text: string, id?: string | null) =>
    call("add_debug_feedback", { text, id: id ?? null }),
  removeDebugFeedback: (id: string) => call("remove_debug_feedback", { id }),
  clearDebugFeedback: (ids?: string[] | null) =>
    call("clear_debug_feedback", { ids: ids ?? null }),
  syncDebugFeedback: (input: SyncManualChecksInput) => call("sync_debug_feedback", input),
  resolveSyncConflict: (targetId: string, conflictId: string, revision: string, choice: ConflictChoice) =>
    call("resolve_sync_conflict", { targetId, conflictId, revision, choice }),
  loadEpubChapter: (sourceId: string, spineIndex: number) =>
    call("load_epub_chapter", { sourceId, spineIndex }),
  readLocalBookBytes: (sourceId: string) => call("read_local_book_bytes", { sourceId }),
  saveLocalPosition: (
    sourceId: string,
    position: SourcePosition,
    directionPref?: ReadingDirection | null,
    pageTurnDirection?: PageTurnDirection | null,
  ) =>
    call("save_local_position", {
      sourceId,
      position,
      directionPref: directionPref ?? null,
      pageTurnDirection: pageTurnDirection ?? null,
    }),
  saveReaderSettings: (settings: ReaderSettings) => call("save_reader_settings", { settings }),
  saveWorkCover: (workId: string, coverDataUrl: string) => call("save_work_cover", { workId, coverDataUrl }),
};

export async function onBookCacheProgress(cb: (payload: BookCacheProgress) => void): Promise<() => void> {
  if (isTauri) return listen<BookCacheProgress>("book-cache-progress", (event) => cb(event.payload));
  const { mockListenBookCacheProgress } = await import("./mock.ts");
  return mockListenBookCacheProgress(cb);
}

/** Subscribe to host navigation events of the external child WebView. Returns an unlisten function. */
export async function onExternalReaderNavigated(
  cb: (payload: ExternalReaderNavigatedPayload) => void,
): Promise<() => void> {
  if (isTauri) {
    const unlistenDesktop = await listen<ExternalReaderNavigatedPayload>(EXTERNAL_READER_NAVIGATED, (event) =>
      cb(event.payload),
    );
    let pluginListener: { unregister: () => Promise<void> } | null = null;
    try {
      pluginListener = await addPluginListener<ExternalReaderNavigatedPayload>(
        "external-webview",
        EXTERNAL_READER_NAVIGATED,
        (payload) => cb(payload),
      );
    } catch {
      // Desktop uses host event emission directly; mobile plugin listener is Android-only.
    }
    return () => {
      unlistenDesktop();
      void pluginListener?.unregister();
    };
  }
  await loadMock();
  return mockListen!(cb);
}

export interface AppEvents {
  "app-back-requested": { requestId: number };
  "app-close-requested": { requestId: number };
  "app-lifecycle-state": { state: "paused" | "resumed" | "resized" };
  "app-safe-area-changed": { top: number; right: number; bottom: number; left: number };
  "app-open-local-file": { path: string; fileName: string };
}

export async function onAppEvent<K extends keyof AppEvents>(
  name: K,
  callback: (payload: AppEvents[K]) => void,
): Promise<() => void> {
  if (!isTauri) {
    const { mockListenAppEvent } = await import("./mock.ts");
    return mockListenAppEvent(name, callback);
  }
  const unlisten = await listen<AppEvents[K]>(name, ({ payload }) => callback(payload));
  try {
    const plugin = await addPluginListener<AppEvents[K]>("external-webview", name, callback);
    return () => {
      unlisten();
      void plugin.unregister();
    };
  } catch {
    return unlisten;
  }
}
