import { createContext, createEffect, createStore, onSettled } from "solid-js";
import {
  HEADER_HEIGHT_LOGICAL,
  ipc,
  isTauri,
  onExternalReaderNavigated,
  onBookCacheProgress,
  type BookCacheMutationResponse,
  type BookCacheProgress,
  type BookCacheStatus,
  type CacheWebDavBookInput,
  type CacheWebDavBookResponse,
  type ConflictChoice,
  type DavAccountPublic,
  type DavBinding,
  type LocalBookOpenResult,
  type ManualChecksSyncOutcome,
  type SyncNowInput,
  type SyncNowResponse,
  type SyncStateSummary,
  type BootstrapState,
  type CheckStatus,
  type LocalInspectionResponse,
  type ProbeResult,
  type ReaderSettings,
  type ReadingDirection,
  type ShelfTagScope,
  type SourcePosition,
  type SourceRecord,
  type SourceRelation,
  type SpreadMode,
  type Stage1Capability,
  type UpdateCheckResult,
  type UpgradeMigrationOutcome,
  type WorkDetailsInput,
  type WorkStatus,
  type WorkSummary,
} from "../ipc";
import type {
  DebugFeedbackRecord,
  DebugFeedbackSyncOutcome,
  DevSidecarSyncSummary,
  RecoveryPreview,
  UpsertSourceInput,
} from "../types";
import {
  createAutoSyncCoordinator,
  createExternalCheckpoint,
  createLifecycleSaveCoordinator,
  dispatchBackNavigation,
  positionSignature,
  withTimeout,
  type SyncTrigger,
} from "../stage5-lifecycle";
import { formatPositionSummary, normalizeStage1Platform } from "../presets";
import { createNavigationGuard, kindleAsinFromUrl, observationMessage, persistablePosition, retainedPosition } from "../stage4-helpers";
import {
  applyBookCacheProgress,
  canAutoRedownloadMissingSource,
  formatOversizedCacheWarning,
  OFFLINE_BOOK_NOTICE,
  parseIpcErrorCode,
} from "../stage3-helpers";
import { DEV_CHECKS_ENABLED } from "../devChecks";
import {
  createReminderQueue,
  STICKY_REMINDER_WATCHDOG_MS,
  type ReaderReminder,
  type ReaderReminderInput,
} from "../reader/readingHud";

type LocalLifecycle = {
  dismissTools: () => boolean;
  flush: () => Promise<void>;
  resize: () => void;
  getInteractionEpoch: () => number;
  applySyncedSource: (source: SourceRecord) => Promise<boolean>;
  applySyncedSettings?: (settings: ReaderSettings) => Promise<void>;
  onAppPaused?: () => void;
  onAppResumed?: () => void;
};

export type Screen =
  | "library"
  | "sources"
  | "webdav"
  | "sync"
  | "stage1-checks"
  | "external-reader"
  | "local-reader";

export interface ActiveSession {
  providerId: string;
  sourceId?: string | null;
  workId?: string | null;
  targetUrl: string;
  currentUrl: string;
  title: string;
  author: string;
  statusMessage?: string;
  lastProbe?: ProbeResult | null;
  manualLocationTarget?: string | null;
  directionPref?: ReadingDirection;
}

export type ActiveDialog =
  | { kind: "none" }
  | { kind: "external-tools" }
  | { kind: "relation"; probe: ProbeResult | null }
  | { kind: "local-import"; response: LocalInspectionResponse; davBinding?: DavBinding }
  | { kind: "missing-content"; sourceId: string; initialPreview?: RecoveryPreview & { input: Omit<CacheWebDavBookInput, "requestId"> } }
  | { kind: "work-details"; workId: string }
  | { kind: "shelf-tags"; workId: string; scope: ShelfTagScope; title: string; tags: string[] }
  | { kind: "update" };

export interface AppStoreState {
  boot: BootstrapState;
  screen: Screen;
  activeSession: ActiveSession | null;
  activeLocalSource: SourceRecord | null;
  localOpenResult: LocalBookOpenResult | null;
  localContentChanged: boolean;
  bindSourceId: string | null;
  bookAccounts: DavAccountPublic[];
  syncAccounts: DavAccountPublic[];
  cacheProgress: BookCacheProgress | null;
  bookCacheStatus: BookCacheStatus | null;
  syncBackend: SyncNowInput["backend"];
  syncAccountId: string;
  syncDirectory: string;
  syncState: SyncStateSummary | null;
  manualChecksLastSync: DevSidecarSyncSummary | null;
  feedbackLastSync: DevSidecarSyncSummary | null;
  notice: string;
  activeReaderReminder: ReaderReminder | null;
  dialog: ActiveDialog;
  updateInfo: UpdateCheckResult | null;
  updateChecking: boolean;
  updateError: string;
}

export interface AppStoreActions {
  reloadState: () => Promise<void>;
  setNotice: (msg: string) => void;
  pushReaderReminder: (input: ReaderReminderInput) => void;
  clearReaderReminders: () => void;
  requestBack: (requestId?: number) => Promise<void>;
  checkpoint: (observe?: boolean) => Promise<void>;
  autoSync: (reason: Exclude<SyncTrigger, "manual">) => Promise<void>;
  handleAppPause: () => Promise<void>;
  handleAppResume: () => Promise<void>;
  handleAppClose: (requestId: number) => Promise<void>;
  resizeReader: () => void;
  registerLocalReader: (reader: LocalLifecycle) => () => void;
  switchScreen: (target: Screen) => Promise<void>;
  openLocalReaderForSource: (source: SourceRecord, result?: LocalBookOpenResult, contentChanged?: boolean) => Promise<void>;
  browseForSource: (sourceId: string | null) => void;
  reloadDavAccounts: () => Promise<void>;
  cacheBook: (input: Omit<CacheWebDavBookInput, "requestId">) => Promise<CacheWebDavBookResponse>;
  refreshBookCacheStatus: () => Promise<BookCacheStatus>;
  setBookCacheLimit: (maxBytes: number | null) => Promise<BookCacheMutationResponse>;
  clearBookCacheEntry: (accountId: string, href: string) => Promise<BookCacheMutationResponse>;
  clearAllBookCache: () => Promise<BookCacheMutationResponse>;
  clearSourceCache: (sourceId: string) => Promise<BookCacheMutationResponse>;
  deleteSource: (sourceId: string) => Promise<BookCacheMutationResponse>;
  deleteWork: (workId: string) => Promise<BookCacheMutationResponse>;
  inspectCachedBook: (response: CacheWebDavBookResponse) => void;
  openBoundBook: (sourceId: string, response: CacheWebDavBookResponse) => Promise<void>;
  syncTargetId: () => string;
  setSyncSettings: (backend: SyncNowInput["backend"], accountId: string, directory: string) => void;
  refreshSyncState: () => Promise<void>;
  toggleSyncOffline: (offline: boolean) => Promise<void>;
  setSyncSchemaVersion: (version: 1 | 2) => Promise<void>;
  upgradeSyncSchemaV2: () => Promise<UpgradeMigrationOutcome>;
  syncNow: () => Promise<void>;
  syncManualChecks: () => Promise<ManualChecksSyncOutcome>;
  addDebugFeedback: (text: string, id?: string | null) => Promise<DebugFeedbackRecord[]>;
  removeDebugFeedback: (id: string) => Promise<DebugFeedbackRecord[]>;
  clearDebugFeedback: (ids?: string[] | null) => Promise<DebugFeedbackRecord[]>;
  syncDebugFeedback: () => Promise<DebugFeedbackSyncOutcome>;
  resolveConflict: (conflictId: string, revision: string, choice: ConflictChoice) => Promise<boolean>;
  openReaderForSource: (source: SourceRecord, work: WorkSummary) => Promise<void>;
  openReaderRaw: (providerId: string, url: string, titleHint?: string) => Promise<void>;
  handleProbe: () => Promise<void>;
  handleSaveCurrentPosition: () => Promise<void>;
  handleRestoreSavedPosition: () => Promise<void>;
  updateActiveSessionDirection: (dir: ReadingDirection) => void;
  setSpreadAcceptance: (mode: SpreadMode, accepted: boolean) => Promise<void>;
  saveManualKindleLocation: (loc: string) => Promise<void>;
  upsertExternalRelation: (params: {
    title: string;
    author: string;
    identityKey: string;
    relation: SourceRelation;
    targetWorkId?: string;
    directionPref: ReadingDirection;
    position?: SourcePosition | null;
  }) => Promise<void>;
  setWorkStatus: (workId: string, status: WorkStatus) => Promise<void>;
  updateWorkDetails: (input: WorkDetailsInput) => Promise<void>;
  renameSeries: (seriesId: string, name: string) => Promise<void>;
  detachSource: (sourceId: string) => Promise<void>;
  saveSiteProfile: (rawJson: string) => Promise<void>;
  saveStage1Check: (
    platform: string,
    providerId: string,
    capability: Stage1Capability,
    status: CheckStatus,
    notes: string,
    silentNotice?: boolean,
  ) => Promise<void>;
  triggerLocalImport: (presetPath?: string) => Promise<void>;
  handleIncomingLocalFile: (path: string, fileName?: string | null) => Promise<void>;
  completeLocalImport: (works: WorkSummary[], source: SourceRecord | null, fallbackTitle: string) => Promise<void>;
  updateWorks: (works: WorkSummary[]) => void;
  updateSettings: (settings: ReaderSettings) => void;
  openExternalTools: () => void;
  openRelationDialog: (probe?: ProbeResult | null) => void;
  openWorkDetails: (workId: string) => void;
  openShelfTags: (work: WorkSummary, scope: ShelfTagScope) => void;
  openUpdateDialog: () => void;
  checkForUpdate: (force?: boolean) => Promise<void>;
  openExternalUrl: (url: string) => Promise<void>;
  closeDialog: () => void;
}

export type AppStoreValue = readonly [AppStoreState, AppStoreActions];

export const AppStoreContext = createContext<AppStoreValue>();

let hiddenFileInput: HTMLInputElement | null = null;

function ensureHiddenFileInput(): HTMLInputElement {
  if (hiddenFileInput) return hiddenFileInput;
  const input = document.createElement("input");
  input.type = "file";
  input.accept = ".epub,.pdf,.txt,application/epub+zip,application/pdf,text/plain";
  input.style.display = "none";
  document.body.appendChild(input);
  hiddenFileInput = input;
  return input;
}

export function createAppStore(): AppStoreValue {
  const [state, setState] = createStore<AppStoreState>({
    boot: {
      appVersion: "",
      platform: "unknown",
      arch: "unknown",
      portable: false,
      dataDir: "",
      works: [],
      profiles: [],
      stage1Checks: [],
      spreadAcceptances: [],
      debugFeedback: [],
      settings: { fontSize: 19, fontFamily: "serif" },
    },
    screen: "library",
    activeSession: null,
    activeLocalSource: null,
    localOpenResult: null,
    localContentChanged: false,
    bindSourceId: null,
    bookAccounts: [],
    syncAccounts: [],
    cacheProgress: null,
    bookCacheStatus: null,
    syncBackend: globalThis.localStorage?.getItem("shuyu-sync-backend") === "directory" ? "directory" : "webdav",
    syncAccountId: globalThis.localStorage?.getItem("shuyu-sync-account") ?? "",
    syncDirectory: globalThis.localStorage?.getItem("shuyu-sync-directory") ?? "",
    syncState: null,
    manualChecksLastSync: null,
    feedbackLastSync: null,
    notice: "",
    activeReaderReminder: null,
    dialog: { kind: "none" },
    updateInfo: null,
    updateChecking: false,
    updateError: "",
  });

  // Sync body[data-mode] and native Android system bars with active screen
  createEffect(
    () => state.screen === "external-reader" || state.screen === "local-reader",
    (isReader) => {
      document.body.dataset.mode = isReader ? "reader" : "standard";
      void ipc.setReadingMode(isReader).catch((err) => {
        console.error("setReadingMode error:", err);
      });
    },
  );

  // Sync native child WebView occlusion when overlay dialogs open/close on external-reader
  createEffect(
    () => state.screen === "external-reader" && state.dialog.kind === "none",
    (visible) => {
      if (!state.activeSession) return;
      void ipc.setExternalReaderVisible(visible, HEADER_HEIGHT_LOGICAL).catch((err) => {
        console.error("setExternalReaderVisible error:", err);
      });
    },
  );

  let localReader: LocalLifecycle | undefined;
  let backPending = false;
  const externalSaves = createLifecycleSaveCoordinator(
    async (input: UpsertSourceInput) => actions.updateWorks(await ipc.upsertSourceAndPosition(input)),
    (input) => JSON.stringify({ ...input, position: { ...input.position, updatedAt: undefined } }),
  );

  const checkpointExternal = createExternalCheckpoint(
    () => observePage(true),
    () => !pendingRestore && activeObservation && current(activeObservation.token)
      ? activeObservation.promise : undefined,
    externalSaves.flush,
  );

  let syncRequest = 0;
  let accountsRequest = 0;
  let updateRequest = 0;
  let localOpenRequest = 0;
  let openBookPending = false;
  let downloadActive = false;
  const reminderQueue = createReminderQueue();
  let reminderTimer: ReturnType<typeof setTimeout> | undefined;

  function syncActiveReminderToStore() {
    clearTimeout(reminderTimer);
    reminderTimer = undefined;
    const currentReminder = reminderQueue.active();
    setState((draft) => {
      draft.activeReaderReminder = currentReminder;
    });
    if (!currentReminder) return;
    const timeoutMs = currentReminder.sticky
      ? STICKY_REMINDER_WATCHDOG_MS
      : currentReminder.durationMs + 250;
    const activeId = currentReminder.id;
    reminderTimer = setTimeout(() => {
      reminderQueue.dismiss(activeId);
      syncActiveReminderToStore();
    }, timeoutMs);
  }

  function pushReaderReminderInternal(input: ReaderReminderInput) {
    if (state.boot.settings.remindersEnabled === false) return;
    reminderQueue.push(input);
    syncActiveReminderToStore();
  }

  function clearReaderRemindersInternal() {
    clearTimeout(reminderTimer);
    reminderTimer = undefined;
    reminderQueue.clearAll();
    setState((draft) => {
      draft.activeReaderReminder = null;
    });
  }

  const OPEN_BOOK_SYNC_WAIT_MS = 2500;
  const CLOSE_CHECKPOINT_WAIT_MS = 2000;
  const CLOSE_SYNC_WAIT_MS = 3500;

  function canAutoSync(): boolean {
    if (state.syncState?.offline) return false;
    if (state.syncBackend === "directory") return true;
    const account = state.syncAccounts.find((item) => item.accountId === state.syncAccountId);
    return Boolean(account && account.baseUrl.trim());
  }

  const dirtyDevSidecars = { checks: false, feedback: false };
  let devSidecarTimer: ReturnType<typeof setTimeout> | undefined;
  let devSidecarRunning: Promise<void> | undefined;

  async function flushDevSidecars(): Promise<void> {
    if (!DEV_CHECKS_ENABLED || !canAutoSync()) return;
    if (devSidecarTimer) {
      clearTimeout(devSidecarTimer);
      devSidecarTimer = undefined;
    }
    if (devSidecarRunning) {
      await devSidecarRunning;
      if (!dirtyDevSidecars.checks && !dirtyDevSidecars.feedback) return;
    }
    devSidecarRunning = (async () => {
      while (canAutoSync() && (dirtyDevSidecars.checks || dirtyDevSidecars.feedback)) {
        if (dirtyDevSidecars.checks) {
          dirtyDevSidecars.checks = false;
          try {
            await actions.syncManualChecks();
          } catch {
            dirtyDevSidecars.checks = true;
            break;
          }
        }
        if (dirtyDevSidecars.feedback) {
          dirtyDevSidecars.feedback = false;
          try {
            await actions.syncDebugFeedback();
          } catch {
            dirtyDevSidecars.feedback = true;
            break;
          }
        }
      }
    })().finally(() => {
      devSidecarRunning = undefined;
    });
    await devSidecarRunning;
  }

  function scheduleDevSidecarAutoSync(kind: "checks" | "feedback") {
    if (!DEV_CHECKS_ENABLED) return;
    dirtyDevSidecars[kind] = true;
    if (!canAutoSync()) return;
    if (devSidecarTimer) clearTimeout(devSidecarTimer);
    devSidecarTimer = setTimeout(() => {
      devSidecarTimer = undefined;
      void flushDevSidecars();
    }, 400);
  }

  function applySyncState(
    targetId: string,
    summary: SyncStateSummary,
    works?: WorkSummary[],
    settings?: ReaderSettings,
  ) {
    setState((draft) => {
      if (targetId === actions.syncTargetId()) draft.syncState = summary;
      if (works) draft.boot.works = works;
      if (settings) {
        draft.boot.settings = settings;
        if (settings.remindersEnabled === false) {
          reminderQueue.clearAll();
          draft.activeReaderReminder = null;
        }
      }
    });
  }

  const syncCoordinator = createAutoSyncCoordinator<SyncNowResponse>({
    cooldownMs: 2000,
    run: async (trigger) => {
      const manual = trigger === "manual";
      if (!manual && !canAutoSync()) return undefined;

      const targetId = actions.syncTargetId();
      if (!manual) {
        let summary: SyncStateSummary;
        try {
          summary = await ipc.getSyncState(targetId);
          syncRequest += 1;
          applySyncState(targetId, summary);
        } catch {
          return undefined;
        }
        if (summary.offline) return undefined;
        const pushOnly = trigger === "pause" || trigger === "close" || trigger === "close-reader";
        if (pushOnly && summary.pendingChangesCount === 0) {
          if (DEV_CHECKS_ENABLED && (dirtyDevSidecars.checks || dirtyDevSidecars.feedback)) {
            await flushDevSidecars();
          }
          return undefined;
        }
      }

      const localSourceIdBefore = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const localEpochBefore = localSourceIdBefore ? localReader?.getInteractionEpoch() ?? 0 : 0;
      const extSourceIdBefore = state.screen === "external-reader" ? state.activeSession?.sourceId ?? null : null;
      const extTokenBefore = extSourceIdBefore ? navigation.capture(extSourceIdBefore) : undefined;
      const shouldShowSyncReminder =
        (state.screen === "local-reader" && trigger !== "pause" && trigger !== "close")
        || trigger === "open-book";

      if (shouldShowSyncReminder) {
        pushReaderReminderInternal({
          group: "sync",
          text: "同步進度中…",
          tone: "info",
          sticky: true,
        });
      }

      try {
        const response = await ipc.syncNow({
          targetId,
          backend: state.syncBackend,
          accountId: state.syncAccountId || null,
          directoryPath: state.syncDirectory.trim() || null,
        });

        const activeLocalId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
        const activeLocalBefore = activeLocalId ? savedSource(activeLocalId) : undefined;
        const activeLocalSigBefore = activeLocalBefore ? positionSignature(activeLocalBefore.position) : "";
        const activeLocalDirBefore = activeLocalBefore?.directionPref ?? null;
        const activeLocalTurnBefore = activeLocalBefore?.pageTurnDirection ?? "auto";
        const activeExtId = state.screen === "external-reader" ? state.activeSession?.sourceId ?? null : null;
        const activeExtSigBefore = activeExtId ? positionSignature(savedSource(activeExtId)?.position) : "";
        const settingsBeforeJson = JSON.stringify(state.boot.settings);

        syncRequest += 1;
        applySyncState(targetId, response.state, response.works, response.settings);
        if (DEV_CHECKS_ENABLED) {
          setState((draft) => {
            if (response.stage1Checks) draft.boot.stage1Checks = response.stage1Checks;
            if (response.spreadAcceptances) draft.boot.spreadAcceptances = response.spreadAcceptances;
            if (response.debugFeedback) draft.boot.debugFeedback = response.debugFeedback;
            if (response.manualChecksSync) {
              draft.manualChecksLastSync = response.manualChecksSync;
              dirtyDevSidecars.checks = false;
            }
            if (response.feedbackSync) {
              draft.feedbackLastSync = response.feedbackSync;
              dirtyDevSidecars.feedback = false;
            }
          });
        }

        if (
          response.settings
          && JSON.stringify(response.settings) !== settingsBeforeJson
          && state.screen === "local-reader"
          && localReader?.applySyncedSettings
        ) {
          await localReader.applySyncedSettings(response.settings);
        }

        if (!manual && response.state.conflicts.length > 0) {
          actions.setNotice(`同步發現 ${response.state.conflicts.length} 筆衝突，請前往「同步」分頁處理。`);
        }

        const findUpdatedSource = (sourceId: string) =>
          response.works.flatMap((w) => w.editions.flatMap((e) => e.sources))
            .find((s) => s.sourceId === sourceId);

        let localJumped = false;
        if (activeLocalId && state.screen === "local-reader" && state.activeLocalSource?.sourceId === activeLocalId) {
          const updated = findUpdatedSource(activeLocalId);
          if (updated) {
            setState((draft) => {
              if (draft.activeLocalSource?.sourceId === activeLocalId) {
                draft.activeLocalSource = updated;
              }
            });
            const expectedEpoch = activeLocalId === localSourceIdBefore ? localEpochBefore : 0;
            const posChanged = positionSignature(updated.position) !== activeLocalSigBefore;
            const prefsChanged =
              updated.directionPref !== activeLocalDirBefore
              || (updated.pageTurnDirection ?? "auto") !== activeLocalTurnBefore;
            if (
              localReader
              && localReader.getInteractionEpoch() === expectedEpoch
              && (posChanged || prefsChanged)
            ) {
              const jumped = await localReader.applySyncedSource(updated);
              if (jumped) {
                localJumped = true;
                actions.setNotice("已同步最新閱讀進度");
              }
            }
          }
        }

        if (activeExtId && state.screen === "external-reader" && state.activeSession?.sourceId === activeExtId && !pendingRestore) {
          const navUnchanged = activeExtId === extSourceIdBefore
            ? Boolean(extTokenBefore && current(extTokenBefore))
            : true;
          const updated = findUpdatedSource(activeExtId);
          if (navUnchanged && updated?.position && positionSignature(updated.position) !== activeExtSigBefore) {
            await restoreSession(updated.sourceId, updated.position.url || updated.url);
            actions.setNotice("已同步最新閱讀進度");
          }
        }

        const canShowFinishReminder =
          trigger !== "pause"
          && trigger !== "close"
          && (state.screen === "local-reader" || (trigger === "open-book" && openBookPending));

        if (canShowFinishReminder) {
          if (response.state.conflicts.length > 0) {
            pushReaderReminderInternal({
              group: "sync",
              text: `發現 ${response.state.conflicts.length} 筆同步衝突，請到「同步」處理`,
              tone: "warn",
            });
          } else if (localJumped) {
            pushReaderReminderInternal({
              group: "sync",
              text: "已同步最新閱讀進度",
              tone: "success",
            });
          } else if (response.state.offline) {
            pushReaderReminderInternal({
              group: "sync",
              text: "離線模式，進度已暫存本機",
              tone: "warn",
            });
          } else {
            pushReaderReminderInternal({
              group: "sync",
              text: "進度同步完成",
              tone: "success",
            });
          }
        } else if (shouldShowSyncReminder) {
          reminderQueue.clearGroup("sync");
          syncActiveReminderToStore();
        }

        return response;
      } catch (error) {
        await actions.refreshSyncState().catch(() => undefined);
        const canShowErrorReminder =
          trigger !== "pause"
          && trigger !== "close"
          && (state.screen === "local-reader" || (trigger === "open-book" && openBookPending));
        if (canShowErrorReminder) {
          pushReaderReminderInternal({
            group: "sync",
            text: "進度同步失敗，已保留本機進度",
            tone: "warn",
          });
        } else if (shouldShowSyncReminder) {
          reminderQueue.clearGroup("sync");
          syncActiveReminderToStore();
        }
        if (manual) throw error;
        console.warn(`[autoSync:${trigger}] failed:`, error);
        return undefined;
      }
    },
  });

  const navigation = createNavigationGuard();
  let probeRequest = 0;
  let activeObservation: { token: ReturnType<typeof navigation.capture>; promise: Promise<ProbeResult | undefined> } | undefined;
  let probeTimer: ReturnType<typeof setTimeout> | undefined;
  let restoreRequest = 0;
  let expectedRestoreUrl: string | undefined;
  let pendingRestore = false;

  function canonicalUrl(url: string) {
    try {
      return new URL(url).href;
    } catch {
      return url;
    }
  }

  function invalidateNavigation() {
    navigation.advance();
    clearTimeout(probeTimer);
    expectedRestoreUrl = undefined;
    pendingRestore = false;
  }

  function current(token: ReturnType<typeof navigation.capture>) {
    return state.screen === "external-reader" && !!state.activeSession
      && navigation.isCurrent(token, state.activeSession.sourceId);
  }

  function savedSource(sourceId?: string | null) {
    return state.boot.works.flatMap((work) => work.editions.flatMap((edition) => edition.sources))
      .find((source) => source.sourceId === sourceId);
  }

  const SPA_PROBE_RETRY_DELAYS_MS = [1500, 3000, 5000] as const;
  const READING_PAGE_IDS = new Set(["chapter", "reader", "cloud-reader", "reading"]);

  function scheduleProbe(preserveStatus = false, delayMs = 500, retryAttempt = 0) {
    clearTimeout(probeTimer);
    if (pendingRestore || state.screen !== "external-reader" || !state.activeSession) return;
    const token = navigation.capture(state.activeSession.sourceId);
    probeTimer = setTimeout(() => {
      if (current(token) && !pendingRestore) void observePage(preserveStatus, retryAttempt);
    }, delayMs);
  }

  function observePage(preserveStatus = false, retryAttempt = 0) {
    const session = state.activeSession;
    if (!session || pendingRestore || state.screen !== "external-reader") return;
    const token = navigation.capture(session.sourceId);
    const request = ++probeRequest;
    clearTimeout(probeTimer);
    const promise = probePage(session, token, request, preserveStatus, retryAttempt).finally(() => {
      if (activeObservation?.promise === promise) activeObservation = undefined;
    });
    activeObservation = { token, promise };
    return promise;
  }

  async function probePage(
    session: NonNullable<AppStoreState["activeSession"]>,
    token: ReturnType<typeof navigation.capture>,
    request: number,
    preserveStatus: boolean,
    retryAttempt = 0,
  ) {
    try {
      const probe = await ipc.probeExternalPage(session.providerId);
      if (!current(token) || request !== probeRequest || pendingRestore) return;
      const saved = savedSource(session.sourceId);
      const wrongBook = !!saved && !!probe.identityKey && saved.identityKey !== probe.identityKey;
      const observation: ProbeResult = wrongBook ? {
        ...probe, status: "positionUnavailable", canPersistPosition: false,
        diagnosticMessage: "目前頁面屬於另一部書",
      } : probe;
      setState((draft) => {
        if (!draft.activeSession) return;
        draft.activeSession.lastProbe = observation;
        if (!saved && probe.title) draft.activeSession.title = probe.title;
        if (!saved && probe.author) draft.activeSession.author = probe.author;
        draft.activeSession.currentUrl = probe.url;
        if (!preserveStatus && !draft.activeSession.manualLocationTarget) {
          draft.activeSession.statusMessage = wrongBook
            ? "目前頁面屬於另一部書 · " + retainedPosition : observationMessage(observation);
        }
      });
      const position = persistablePosition(probe);
      if (saved && position && probe.identityKey === saved.identityKey && observation.canPersistPosition) {
        externalSaves.update({
          sourceId: saved.sourceId, providerId: saved.providerId, identityKey: saved.identityKey,
          title: saved.title, author: saved.author, url: saved.url, directionPref: session.directionPref,
          position: session.directionPref && session.directionPref !== "auto"
            ? { ...position, direction: session.directionPref } : position,
        });
      }
      if (
        !wrongBook
        && retryAttempt < SPA_PROBE_RETRY_DELAYS_MS.length
        && (observation.status === "positionUnavailable" || observation.status === "missingFields")
        && READING_PAGE_IDS.has(observation.matchedPageId ?? "")
      ) {
        scheduleProbe(preserveStatus, SPA_PROBE_RETRY_DELAYS_MS[retryAttempt], retryAttempt + 1);
      }
      return wrongBook ? undefined : probe;
    } catch (error) {
      if (!current(token) || request !== probeRequest) return;
      setState((draft) => {
        if (!draft.activeSession) return;
        draft.activeSession.lastProbe = null;
        if (!preserveStatus) draft.activeSession.statusMessage = String(error) + " · " + retainedPosition;
      });
    }
  }

  const actions: AppStoreActions = {
    async reloadDavAccounts() {
      const request = ++accountsRequest;
      const [bookAccounts, syncAccounts] = await Promise.all([
        ipc.listWebdavConfigs("books"),
        ipc.listWebdavConfigs("sync"),
      ]);
      if (request !== accountsRequest) return;
      const currentSyncId = state.syncAccountId;
      let nextSyncAccountId = currentSyncId;
      if (!currentSyncId) {
        nextSyncAccountId = syncAccounts[0]?.accountId ?? "";
      } else if (!syncAccounts.some((account) => account.accountId === currentSyncId)) {
        const prefix = `${currentSyncId}::sync-`;
        const migrated = syncAccounts.filter((account) =>
          account.accountId === `${currentSyncId}::sync`
          || (account.accountId.startsWith(prefix) && /^\d+$/u.test(account.accountId.slice(prefix.length))),
        );
        nextSyncAccountId = migrated.length === 1 ? migrated[0].accountId : "";
      }
      if (nextSyncAccountId !== currentSyncId) {
        globalThis.localStorage?.setItem("shuyu-sync-account", nextSyncAccountId);
      }
      setState((draft) => {
        draft.bookAccounts = bookAccounts;
        draft.syncAccounts = syncAccounts;
        draft.syncAccountId = nextSyncAccountId;
      });
    },

    browseForSource(sourceId) {
      setState((draft) => {
        draft.bindSourceId = sourceId;
        draft.dialog = { kind: "none" };
        draft.screen = sourceId ? "webdav" : "library";
      });
    },

    async cacheBook(input) {
      if (downloadActive) throw new Error("請等待目前的快取作業完成。");
      downloadActive = true;
      const requestId = crypto.randomUUID();
      setState((draft) => {
        draft.cacheProgress = {
          requestId, accountId: input.accountId, href: input.href,
          receivedBytes: 0, totalBytes: input.expectedSize ?? null, state: "queued",
        };
      });
      try {
        const result = await ipc.cacheWebdavBook({ ...input, requestId });
        const entry = result.cached.entry;
        setState((draft) => {
          if (result.cachePrune?.status) draft.bookCacheStatus = result.cachePrune.status;
          if (draft.cacheProgress?.requestId !== requestId) return;
          draft.cacheProgress.receivedBytes = entry.size;
          draft.cacheProgress.totalBytes = entry.size;
          draft.cacheProgress.state = entry.stale ? "stale" : "ready";
        });
        return result;
      } catch (error) {
        setState((draft) => {
          if (draft.cacheProgress?.requestId === requestId) draft.cacheProgress.state = "error";
        });
        throw error;
      } finally {
        downloadActive = false;
      }
    },

    async refreshBookCacheStatus() {
      const status = await ipc.getBookCacheStatus();
      setState((draft) => {
        draft.bookCacheStatus = status;
      });
      return status;
    },

    async setBookCacheLimit(maxBytes) {
      const activeSourceId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const result = await ipc.setBookCacheLimit(maxBytes, activeSourceId);
      setState((draft) => {
        draft.bookCacheStatus = result.report.status;
        draft.boot.works = result.works;
      });
      return result;
    },

    async clearBookCacheEntry(accountId, href) {
      const activeSourceId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const result = await ipc.clearBookCacheEntry(accountId, href, activeSourceId);
      setState((draft) => {
        draft.bookCacheStatus = result.report.status;
        draft.boot.works = result.works;
      });
      return result;
    },

    async clearAllBookCache() {
      const activeSourceId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const result = await ipc.clearAllBookCache(activeSourceId);
      setState((draft) => {
        draft.bookCacheStatus = result.report.status;
        draft.boot.works = result.works;
      });
      return result;
    },

    async clearSourceCache(sourceId) {
      const activeSourceId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const result = await ipc.clearSourceCache(sourceId, activeSourceId);
      setState((draft) => {
        draft.bookCacheStatus = result.report.status;
        draft.boot.works = result.works;
      });
      return result;
    },

    async deleteSource(sourceId) {
      const activeSourceId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const result = await ipc.deleteSource(sourceId, activeSourceId);
      setState((draft) => {
        draft.bookCacheStatus = result.report.status;
        draft.boot.works = result.works;
        const dlg = draft.dialog;
        if (dlg.kind === "missing-content" && dlg.sourceId === sourceId) {
          draft.dialog = { kind: "none" };
        } else if (
          (dlg.kind === "work-details" || dlg.kind === "shelf-tags")
          && !result.works.some((w) => w.workId === dlg.workId)
        ) {
          draft.dialog = { kind: "none" };
        }
      });
      void actions.refreshSyncState().catch(() => undefined);
      return result;
    },

    async deleteWork(workId) {
      const activeSourceId = state.screen === "local-reader" ? state.activeLocalSource?.sourceId ?? null : null;
      const result = await ipc.deleteWork(workId, activeSourceId);
      setState((draft) => {
        draft.bookCacheStatus = result.report.status;
        draft.boot.works = result.works;
        if (
          (draft.dialog.kind === "work-details" || draft.dialog.kind === "shelf-tags")
          && draft.dialog.workId === workId
        ) {
          draft.dialog = { kind: "none" };
        }
      });
      void actions.refreshSyncState().catch(() => undefined);
      return result;
    },

    inspectCachedBook(response) {
      const { accountId, href } = response.cached.entry;
      setState((draft) => {
        draft.dialog = { kind: "local-import", response, davBinding: { accountId, href } };
      });
    },

    async openBoundBook(sourceId, response) {
      if (!response.works) throw new Error("找不到更新後的書架。");
      const effectiveSourceId = response.resolvedSourceId ?? sourceId;
      const source = response.works.flatMap((work) => work.editions.flatMap((edition) => edition.sources))
        .find((entry) => entry.sourceId === effectiveSourceId);
      if (!source) throw new Error("找不到已連結的來源。");
      actions.updateWorks(response.works);
      await actions.openLocalReaderForSource(source, undefined, response.contentChanged);
    },

    syncTargetId() {
      if (state.syncBackend === "directory") return `directory:${state.syncDirectory.trim()}`;
      const account = state.syncAccounts.find((item) => item.accountId === state.syncAccountId);
      if (!account || !account.baseUrl.trim()) return "webdav";
      const url = new URL(account.baseUrl);
      return JSON.stringify(["webdav", account.accountId, account.preset, url.href, account.username, account.syncHref]);
    },

    setSyncSettings(backend, accountId, directory) {
      syncCoordinator.resetCooldown();
      setState((draft) => {
        draft.syncBackend = backend;
        draft.syncAccountId = accountId;
        draft.syncDirectory = directory;
      });
      globalThis.localStorage?.setItem("shuyu-sync-backend", backend);
      globalThis.localStorage?.setItem("shuyu-sync-account", accountId);
      globalThis.localStorage?.setItem("shuyu-sync-directory", directory);
    },

    async refreshSyncState() {
      const target = actions.syncTargetId();
      const request = ++syncRequest;
      const summary = await ipc.getSyncState(target);
      if (request === syncRequest) applySyncState(target, summary);
    },

    async toggleSyncOffline(offline) {
      const target = actions.syncTargetId();
      const summary = await ipc.setSyncOffline(offline, target);
      syncRequest += 1;
      if (target === actions.syncTargetId()) applySyncState(target, summary);
      else await actions.refreshSyncState();
    },

    async setSyncSchemaVersion(version) {
      const target = actions.syncTargetId();
      const summary = await ipc.setSyncSchemaVersion(version, target);
      syncRequest += 1;
      if (target === actions.syncTargetId()) applySyncState(target, summary);
      else await actions.refreshSyncState();
    },

    async upgradeSyncSchemaV2() {
      const target = actions.syncTargetId();
      const response = await ipc.upgradeSyncSchemaV2({
        targetId: target,
        backend: state.syncBackend,
        accountId: state.syncAccountId || null,
        directoryPath: state.syncDirectory.trim() || null,
      });
      syncRequest += 1;
      applySyncState(target, response.state, response.works, response.settings);
      return response.migration;
    },

    async syncNow() {
      await syncCoordinator.request("manual");
    },

    async autoSync(reason) {
      await syncCoordinator.request(reason);
    },

    async syncManualChecks() {
      const outcome = await ipc.syncManualChecks({
        backend: state.syncBackend,
        accountId: state.syncAccountId || null,
        directoryPath: state.syncDirectory.trim() || null,
      });
      setState((draft) => {
        draft.boot.stage1Checks = outcome.stage1Checks;
        draft.boot.spreadAcceptances = outcome.spreadAcceptances;
        draft.manualChecksLastSync = {
          remotePath: outcome.remotePath,
          syncedAt: outcome.syncedAt,
          revision: outcome.revision,
          uploaded: outcome.uploaded,
        };
      });
      dirtyDevSidecars.checks = false;
      return outcome;
    },

    async addDebugFeedback(text, id) {
      const items = await ipc.addDebugFeedback(text, id ?? null);
      setState((draft) => {
        draft.boot.debugFeedback = items;
      });
      scheduleDevSidecarAutoSync("feedback");
      return items;
    },

    async removeDebugFeedback(id) {
      const items = await ipc.removeDebugFeedback(id);
      setState((draft) => {
        draft.boot.debugFeedback = items;
      });
      scheduleDevSidecarAutoSync("feedback");
      return items;
    },

    async clearDebugFeedback(ids) {
      const items = await ipc.clearDebugFeedback(ids ?? null);
      setState((draft) => {
        draft.boot.debugFeedback = items;
      });
      scheduleDevSidecarAutoSync("feedback");
      return items;
    },

    async syncDebugFeedback() {
      const outcome = await ipc.syncDebugFeedback({
        backend: state.syncBackend,
        accountId: state.syncAccountId || null,
        directoryPath: state.syncDirectory.trim() || null,
      });
      setState((draft) => {
        draft.boot.debugFeedback = outcome.items;
        draft.feedbackLastSync = {
          remotePath: outcome.remotePath,
          syncedAt: outcome.syncedAt,
          revision: outcome.revision,
          uploaded: outcome.uploaded,
        };
      });
      dirtyDevSidecars.feedback = false;
      return outcome;
    },

    async resolveConflict(conflictId, revision, choice) {
      const target = actions.syncTargetId();
      try {
        const response = await ipc.resolveSyncConflict(target, conflictId, revision, choice);
        syncRequest += 1;
        applySyncState(target, response.state, response.works, response.settings);
        return response.refreshed;
      } catch (error) {
        if (parseIpcErrorCode(error) !== "CONFLICT_REVISION_MISMATCH") throw error;
        await actions.refreshSyncState();
        return true;
      }
    },

    async reloadState() {
      try {
        const boot = await ipc.getBootstrapState();
        setState((draft) => {
          draft.boot = boot;
        });
      } catch (err) {
        console.error("getBootstrapState failed:", err);
        setState((draft) => {
          draft.notice = `初始化失敗：${err instanceof Error ? err.message : String(err)}`;
        });
      }
    },

    setNotice(msg: string) {
      setState((draft) => {
        draft.notice = msg;
      });
    },

    pushReaderReminder(input: ReaderReminderInput) {
      pushReaderReminderInternal(input);
    },

    clearReaderReminders() {
      clearReaderRemindersInternal();
    },

    registerLocalReader(reader) {
      localReader = reader;
      return () => { if (localReader === reader) localReader = undefined; };
    },

    resizeReader() {
      localReader?.resize();
    },

    async checkpoint(observe = false) {
      if (state.screen === "local-reader") await localReader?.flush();
      if (state.screen === "external-reader") await checkpointExternal(observe && Boolean(state.activeSession?.sourceId));
    },

    async handleAppPause() {
      localReader?.onAppPaused?.();
      try {
        await actions.checkpoint(true);
      } catch (error) {
        actions.setNotice(String(error));
      }
      await actions.autoSync("pause");
    },

    async handleAppResume() {
      localReader?.onAppResumed?.();
      actions.resizeReader();
      await actions.autoSync("resume");
    },

    async handleAppClose(requestId: number) {
      try {
        await withTimeout(
          actions.checkpoint(true).catch((error) => {
            console.warn("[appClose] checkpoint failed:", error);
          }),
          CLOSE_CHECKPOINT_WAIT_MS,
        );
        await withTimeout(actions.autoSync("close"), CLOSE_SYNC_WAIT_MS);
      } finally {
        await ipc.finishAppClose(requestId).catch((error) => {
          console.warn("[appClose] finishAppClose failed:", error);
        });
      }
    },

    async requestBack(requestId) {
      if (backPending) {
        if (requestId !== undefined) await ipc.allowSystemBack(requestId, true);
        return;
      }
      backPending = true;
      let handled = true;
      try {
        const result = await dispatchBackNavigation({
          screen: state.screen,
          dismissOverlay: () => {
            if (state.dialog.kind === "none") return localReader?.dismissTools() ?? false;
            actions.closeDialog();
            return true;
          },
          externalVisible: !!state.activeSession,
          externalReaderBack: ipc.externalReaderBack,
          closeReader: () => actions.switchScreen("library"),
          returnLibrary: () => actions.switchScreen("library"),
        });
        handled = result.handled;
      } catch (error) {
        actions.setNotice(String(error));
      } finally {
        try {
          if (requestId !== undefined) await ipc.allowSystemBack(requestId, handled);
        } finally {
          backPending = false;
        }
      }
    },

    async switchScreen(target: Screen) {
      if (!DEV_CHECKS_ENABLED && target === "stage1-checks") return;
      const leavingReader =
        (state.screen === "local-reader" || state.screen === "external-reader") && state.screen !== target;
      if (state.screen !== target) {
        try {
          await actions.checkpoint(true);
        } catch (error) {
          actions.setNotice(String(error));
          return;
        }
      }
      localOpenRequest++;
      openBookPending = false;
      if (state.screen === "local-reader" && target !== "local-reader") {
        clearReaderRemindersInternal();
      }
      if (state.screen === "external-reader" && target !== "external-reader") invalidateNavigation();
      if (state.activeSession && target !== "external-reader" && target !== "sources") {
        try {
          await ipc.closeExternalReader();
        } catch (error) {
          actions.setNotice(String(error));
          scheduleProbe(true);
          return;
        }
      }
      setState((draft) => {
        if (target !== "sources" && target !== "external-reader") draft.activeSession = null;
        if (target !== "local-reader") {
          draft.activeLocalSource = null;
          draft.localOpenResult = null;
          draft.localContentChanged = false;
        }
        draft.dialog = { kind: "none" };
        if (target !== "webdav") draft.bindSourceId = null;
        draft.screen = target;
      });
      if (target === "external-reader") scheduleProbe();
      if (leavingReader) void actions.autoSync("close-reader");
    },

    async openLocalReaderForSource(source, result, contentChanged = false) {
      const openReq = ++localOpenRequest;
      if (
        (state.screen === "local-reader" && state.activeLocalSource?.sourceId !== source.sourceId)
        || state.screen === "external-reader"
      ) {
        await actions.checkpoint(true).catch((error) => {
          console.warn("[openLocalReaderForSource] checkpoint failed:", error);
        });
        if (openReq !== localOpenRequest) return;
      }
      let targetSource = source;
      if (!result && canAutoSync()) {
        openBookPending = true;
        try {
          await withTimeout(actions.autoSync("open-book"), OPEN_BOOK_SYNC_WAIT_MS);
        } finally {
          if (openReq === localOpenRequest) openBookPending = false;
        }
        if (openReq !== localOpenRequest) return;
        targetSource = savedSource(source.sourceId) ?? source;
      }
      if (targetSource.contentMissing) {
        const canRedownload = canAutoRedownloadMissingSource(
          targetSource,
          state.bookAccounts,
          Boolean(state.syncState?.offline),
        );
        let initialPreview: (RecoveryPreview & { input: Omit<CacheWebDavBookInput, "requestId"> }) | undefined;
        if (canRedownload && targetSource.davAccountId && targetSource.davHref && !downloadActive) {
          const requestInput: Omit<CacheWebDavBookInput, "requestId"> = {
            accountId: targetSource.davAccountId,
            href: targetSource.davHref,
            sourceId: targetSource.sourceId,
            forceRefresh: Boolean(targetSource.metadataPlaceholder),
          };
          try {
            const response = await actions.cacheBook(requestInput);
            if (response.works) actions.updateWorks(response.works);
            if (openReq !== localOpenRequest) return;
            if (!response.confirmationRequired) {
              const oversizeWarn = response.cachePrune?.exceedsLimit && response.cachePrune.status.maxBytes != null
                ? formatOversizedCacheWarning(
                    response.cached.entry.size,
                    response.cachePrune.status.maxBytes,
                    response.cachePrune.removedBlobs,
                  )
                : null;
              if (oversizeWarn) actions.setNotice(oversizeWarn);
              else if (response.cached.entry.stale) actions.setNotice(OFFLINE_BOOK_NOTICE);
              await actions.openBoundBook(targetSource.sourceId, response);
              if (oversizeWarn) {
                pushReaderReminderInternal({
                  group: "cache",
                  text: "此書檔超過快取上限，已暫時保留",
                  tone: "warn",
                });
              }
              return;
            }
            initialPreview = {
              confirmationRequired: response.confirmationRequired,
              mismatchReason: response.mismatchReason,
              candidateHash: response.candidateHash,
              sourceRevision: response.sourceRevision,
              input: requestInput,
            };
          } catch (error) {
            if (openReq !== localOpenRequest) return;
            actions.setNotice(String(error));
          }
        }
        if (openReq !== localOpenRequest) return;
        clearReaderRemindersInternal();
        setState((draft) => {
          draft.dialog = { kind: "missing-content", sourceId: targetSource.sourceId, initialPreview };
        });
        return;
      }
      if (state.activeSession) {
        invalidateNavigation();
        try {
          await ipc.closeExternalReader();
        } catch (e) {
          console.warn("closeExternalReader err:", e);
        }
      }
      setState((draft) => {
        draft.activeSession = null;
        draft.activeLocalSource = targetSource;
        draft.localOpenResult = result ?? null;
        draft.localContentChanged = contentChanged;
        draft.bindSourceId = null;
        draft.dialog = { kind: "none" };
        draft.screen = "local-reader";
      });
      if (state.syncState?.offline) {
        pushReaderReminderInternal({
          group: "sync",
          text: "離線模式，進度已暫存本機",
          tone: "warn",
        });
      }
    },

    async openReaderForSource(source: SourceRecord, work: WorkSummary) {
      if (source.providerId.startsWith("local-")) {
        await actions.openLocalReaderForSource(source);
        return;
      }
      const openReq = ++localOpenRequest;
      let targetSource = source;
      if (canAutoSync()) {
        await withTimeout(actions.autoSync("open-book"), OPEN_BOOK_SYNC_WAIT_MS);
        if (openReq !== localOpenRequest) return;
        targetSource = savedSource(source.sourceId) ?? source;
      }
      const targetUrl = targetSource.position?.url || targetSource.url;
      await openSession({
        providerId: targetSource.providerId, sourceId: targetSource.sourceId, workId: work.workId,
        targetUrl, currentUrl: targetUrl, title: targetSource.title, author: targetSource.author, directionPref: targetSource.directionPref,
      }, Boolean(targetSource.position));
    },

    async openReaderRaw(providerId, url, titleHint) {
      await openSession({
        providerId, targetUrl: url, currentUrl: url, title: titleHint ?? providerId, author: "",
      }, false);
    },

    async handleProbe() {
      await observePage();
    },

    async handleSaveCurrentPosition() {
      const session = state.activeSession;
      if (!session || pendingRestore) return;
      const token = navigation.capture(session.sourceId);
      const probe = await observePage();
      if (!current(token) || !probe) return;
      const observed = persistablePosition(probe);
      const position = observed && session.directionPref && session.directionPref !== "auto"
        ? { ...observed, direction: session.directionPref } : observed;
      const source = savedSource(session.sourceId);
      if (!probe.identityKey) {
        if (!source && session.providerId === "custom-web") actions.openRelationDialog(probe);
        return;
      }
      if (!probe.title || !["ready", "positionUnavailable"].includes(probe.status)) return;
      if (!source) {
        actions.openRelationDialog(probe);
        return;
      }
      try {
        externalSaves.update({
          sourceId: source.sourceId,
          providerId: source.providerId,
          identityKey: source.identityKey,
          title: position ? source.title : probe.title,
          author: probe.author || source.author,
          url: source.url,
          directionPref: session.directionPref,
          position,
        });
        await externalSaves.flush();
        setState((draft) => {
          if (current(token) && draft.activeSession) {
            draft.activeSession.statusMessage = position
              ? "已記錄目前位置 · " + formatPositionSummary(position) : observationMessage(probe);
          }
        });
      } catch (error) {
        if (current(token)) actions.setNotice(String(error));
      }
    },

    async handleRestoreSavedPosition() {
      const session = state.activeSession;
      const source = savedSource(session?.sourceId);
      if (!session || !source) {
        actions.setNotice("請先將來源加入書櫃，再恢復已儲存的位置。");
        return;
      }
      await restoreSession(source.sourceId, source.position?.url || source.url);
    },

    updateActiveSessionDirection(dir: ReadingDirection) {
      setState((draft) => {
        if (draft.activeSession) draft.activeSession.directionPref = dir;
      });
    },

    async setSpreadAcceptance(mode, accepted) {
      const session = state.activeSession;
      if (!session) return;
      try {
        const entries = await ipc.setProviderSpreadAcceptance(
          session.providerId, normalizeStage1Platform(state.boot.platform), mode, accepted,
        );
        setState((draft) => { draft.boot.spreadAcceptances = entries; });
        scheduleDevSidecarAutoSync("checks");
      } catch (error) {
        actions.setNotice(String(error));
      }
    },

    async saveManualKindleLocation(loc) {
      const session = state.activeSession;
      const source = savedSource(session?.sourceId);
      if (!session || pendingRestore || session.providerId !== "kindle-jp" || !/^\d+$/.test(loc) || !/[1-9]/.test(loc)) {
        actions.setNotice("請輸入有效的 Kindle Location。");
        return;
      }
      const url = new URL(session.currentUrl);
      if (url.hostname !== "read.amazon.co.jp") {
        actions.setNotice("請在 Kindle 雲端閱讀器確認 Location。");
        return;
      }
      const token = navigation.capture(session.sourceId);
      const probe = session.lastProbe;
      const asin = kindleAsinFromUrl(url);
      const identity = asin ? "kindle-jp:" + asin : undefined;
      if (source && identity !== source.identityKey) {
        actions.setNotice("請先開啟這部 Kindle 書籍。");
        return;
      }
      const position: SourcePosition = {
        url: url.href, kindleLocation: loc, precision: "manual-location",
        direction: session.directionPref && session.directionPref !== "auto" ? session.directionPref
          : probe?.position.direction ?? source?.position?.direction ?? "auto",
        spreadMode: probe?.position.spreadMode ?? "unknown",
        updatedAt: new Date().toISOString(),
      };
      if (!source) {
        if (!identity) {
          actions.setNotice("Kindle \u95b1\u8b80\u5668\u7db2\u5740\u7f3a\u5c11\u6709\u6548\u7684 10 \u5b57\u5143 ASIN\uff0c\u7121\u6cd5\u5132\u5b58\u9032\u5ea6\u3002");
          return;
        }
        await actions.upsertExternalRelation({
          title: session.title, author: session.author, identityKey: identity,
          relation: "separate", directionPref: position.direction, position,
        });
        return;
      }
      try {
        externalSaves.update({
          sourceId: source.sourceId, providerId: source.providerId, identityKey: source.identityKey,
          title: source.title, author: source.author, url: source.url, directionPref: session.directionPref, position,
        });
        await externalSaves.flush();
        setState((draft) => {
          if (current(token) && draft.activeSession) {
            draft.activeSession.manualLocationTarget = null;
            draft.activeSession.statusMessage =  "已確認 Kindle Location " + loc;
          }
        });
      } catch (error) {
        if (current(token)) actions.setNotice(String(error));
      }
    },

    async upsertExternalRelation(params) {
      const sess = state.activeSession;
      if (!sess) return;
      const token = navigation.capture(sess.sourceId);
      const source = savedSource(sess.sourceId);
      if (source && source.identityKey !== params.identityKey) {
        actions.setNotice("目前頁面屬於另一部書 · " + retainedPosition);
        return;
      }
      const works = await ipc.upsertSourceAndPosition({
        sourceId: sess.sourceId ?? undefined,
        targetWorkId: params.relation === "separate" ? undefined : params.targetWorkId,
        relation: params.relation,
        providerId: sess.providerId,
        identityKey: params.identityKey,
        title: params.title,
        author: params.author,
        url: sess.currentUrl,
        directionPref: params.directionPref,
        position: params.position,
      });
      const allSrcs = works.flatMap((w) => w.editions.flatMap((e) => e.sources));
      const match = allSrcs.find((s) => s.providerId === sess.providerId && s.identityKey === params.identityKey);
      setState((draft) => {
        draft.boot.works = works;
        if (!current(token)) return;
        if (match && draft.activeSession) {
          draft.activeSession.sourceId = match.sourceId;
          draft.activeSession.workId = match.workId;
          draft.activeSession.title = match.title;
          draft.activeSession.author = match.author;
        }
        draft.dialog = { kind: "none" };
        draft.notice = `✓ 已成功將《${params.title}》存入書架`;
      });
    },

    async setWorkStatus(workId: string, status: WorkStatus) {
      const works = await ipc.setWorkStatus(workId, status);
      setState((draft) => {
        draft.boot.works = works;
      });
    },

    async updateWorkDetails(input: WorkDetailsInput) {
      const works = await ipc.updateWorkDetails(input);
      setState((draft) => {
        draft.boot.works = works;
        draft.notice = `✓ 已更新《${input.title.trim()}》作品詳情`;
      });
    },

    async renameSeries(seriesId: string, name: string) {
      const clean = name.trim();
      const works = await ipc.renameSeries(seriesId, clean);
      setState((draft) => {
        draft.boot.works = works;
        draft.notice = `✓ 已將系列改名為「${clean}」`;
      });
    },

    async detachSource(sourceId: string) {
      const works = await ipc.detachSource(sourceId);
      setState((draft) => {
        draft.boot.works = works;
        draft.notice = "✓ 來源已獨立成書，保留其專屬進度與定位";
      });
    },

    async saveSiteProfile(rawJson: string) {
      const summary = await ipc.saveSiteProfile(rawJson);
      setState((draft) => {
        const idx = draft.boot.profiles.findIndex((p) => p.id === summary.id);
        if (idx >= 0) draft.boot.profiles[idx] = summary;
        else draft.boot.profiles.push(summary);
        draft.notice = `✓ 已儲存規則「${summary.name}」(${summary.id})`;
      });
    },

    async saveStage1Check(platform, providerId, capability, status, notes, silentNotice) {
      const checks = await ipc.saveStage1Check(platform, providerId, capability, status, notes);
      setState((draft) => {
        draft.boot.stage1Checks = checks;
        if (!silentNotice) {
          draft.notice = `✓ 已儲存 ${providerId} · ${capability} 驗收記錄`;
        }
      });
      scheduleDevSidecarAutoSync("checks");
    },

    async triggerLocalImport(presetPath?: string) {
      try {
        if (presetPath && presetPath.trim()) {
          actions.setNotice("正在解析本機書檔與 metadata...");
          const resp = await ipc.inspectLocalFile(presetPath.trim());
          setState((draft) => {
            draft.notice = "";
            draft.dialog = { kind: "local-import", response: resp };
          });
          return;
        }

        const isAndroid = state.boot.platform.toLowerCase().includes("android");
        if (isTauri && !isAndroid) {
          const picked = await ipc.pickLocalBookFile();
          if (!picked) return;
          actions.setNotice("正在解析本機書檔與 metadata...");
          const resp = await ipc.inspectLocalFile(picked);
          setState((draft) => {
            draft.notice = "";
            draft.dialog = { kind: "local-import", response: resp };
          });
          return;
        }

        const fileInput = ensureHiddenFileInput();
        fileInput.value = "";
        fileInput.onchange = async () => {
          const file = fileInput.files?.[0];
          if (!file) return;
          try {
            actions.setNotice(`正在讀取「${file.name}」...`);
            const buf = await file.arrayBuffer();
            const resp = await ipc.importLocalFileBytes(file.name, buf);
            setState((draft) => {
              draft.notice = "";
              draft.dialog = { kind: "local-import", response: resp };
            });
          } catch (err) {
            actions.setNotice(`匯入失敗：${err instanceof Error ? err.message : String(err)}`);
          }
        };
        fileInput.click();
      } catch (err) {
        actions.setNotice(`讀取檔案失敗：${err instanceof Error ? err.message : String(err)}`);
      }
    },

    async handleIncomingLocalFile(path: string, fileName?: string | null) {
      const cleanPath = path.trim();
      if (!cleanPath) return;
      try {
        if (state.boot.works.length === 0) {
          await actions.reloadState();
        }
        const label = fileName?.trim() || cleanPath.split(/[\\/]/).pop() || "書檔";
        actions.setNotice(`正在開啟「${label}」...`);
        const resp = await ipc.inspectLocalFile(cleanPath, fileName ?? null);
        const exact = resp.candidates.find((c) => c.kind === "exact-source-hash" && c.sourceId);
        if (exact?.sourceId) {
          let existingSource: SourceRecord | null = null;
          for (const work of state.boot.works) {
            for (const edition of work.editions) {
              const found = edition.sources.find((s) => s.sourceId === exact.sourceId);
              if (found) {
                existingSource = found;
                break;
              }
            }
            if (existingSource) break;
          }
          if (existingSource) {
            setState((draft) => {
              draft.notice = "";
              draft.dialog = { kind: "none" };
            });
            await actions.openLocalReaderForSource(existingSource);
            return;
          }
        }
        if (state.screen !== "library") {
          await actions.switchScreen("library");
        }
        setState((draft) => {
          draft.notice = "";
          draft.dialog = { kind: "local-import", response: resp };
        });
      } catch (err) {
        actions.setNotice(`無法開啟外部檔案：${err instanceof Error ? err.message : String(err)}`);
      }
    },

    async completeLocalImport(works, source, fallbackTitle) {
      setState((draft) => {
        draft.boot.works = works;
        draft.dialog = { kind: "none" };
      });
      if (source) {
        await actions.openLocalReaderForSource(source);
      } else {
        actions.setNotice(`✓ 已加入《${fallbackTitle}》`);
      }
    },

    updateWorks(works: WorkSummary[]) {
      setState((draft) => {
        draft.boot.works = works;
      });
    },

    updateSettings(settings: ReaderSettings) {
      setState((draft) => {
        draft.boot.settings = settings;
      });
      if (settings.remindersEnabled === false) {
        clearReaderRemindersInternal();
      }
    },

    openExternalTools() {
      setState((draft) => {
        draft.dialog = { kind: "external-tools" };
      });
    },

    openRelationDialog(probe?: ProbeResult | null) {
      setState((draft) => {
        draft.dialog = {
          kind: "relation",
          probe: probe ?? draft.activeSession?.lastProbe ?? null,
        };
      });
    },

    openWorkDetails(workId: string) {
      setState((draft) => {
        draft.dialog = { kind: "work-details", workId };
      });
    },

    openShelfTags(work, scope) {
      setState((draft) => {
        draft.dialog = {
          kind: "shelf-tags",
          workId: work.workId,
          scope,
          title: scope === "volume" ? work.title : (work.seriesName?.trim() || ""),
          tags: (scope === "volume" ? work.volumeTags : work.seriesTags) ?? [],
        };
      });
    },

    openUpdateDialog() {
      setState((draft) => {
        draft.dialog = { kind: "update" };
      });
      if (!state.updateInfo && !state.updateChecking) {
        void actions.checkForUpdate(true);
      }
    },

    async checkForUpdate(force = false) {
      const request = ++updateRequest;
      setState((draft) => {
        draft.updateChecking = true;
        if (force) draft.updateError = "";
      });
      try {
        const result = await ipc.checkForUpdate(force);
        if (request !== updateRequest) return;
        setState((draft) => {
          draft.updateInfo = result;
          draft.updateError = "";
        });
      } catch (err) {
        if (request !== updateRequest) return;
        if (force) {
          setState((draft) => {
            draft.updateError = err instanceof Error ? err.message : String(err);
          });
        }
      } finally {
        if (request === updateRequest) {
          setState((draft) => {
            draft.updateChecking = false;
          });
        }
      }
    },

    async openExternalUrl(url: string) {
      try {
        await ipc.openExternalUrl(url);
      } catch (err) {
        actions.setNotice(`開啟外部連結失敗：${err instanceof Error ? err.message : String(err)}`);
      }
    },

    closeDialog() {
      setState((draft) => {
        draft.dialog = { kind: "none" };
      });
    },
  };

  createEffect(
    () => [actions.syncTargetId(), state.boot.works],
    () => {
      void actions.refreshSyncState().catch((error) => actions.setNotice(String(error)));
    },
  );

  async function openSession(session: ActiveSession, restore: boolean) {
    invalidateNavigation();
    const opening = navigation.capture(session.sourceId);
    expectedRestoreUrl = canonicalUrl(session.targetUrl);
    pendingRestore = true;
    setState((draft) => {
      draft.activeLocalSource = null;
      draft.dialog = { kind: "none" };
      draft.activeSession = { ...session, statusMessage: "正在開啟閱讀器…" };
      draft.screen = "external-reader";
    });
    if (restore && session.sourceId) {
      await restoreSession(session.sourceId, session.targetUrl);
      return;
    }
    try {
      await ipc.openExternalReader(session.providerId, session.targetUrl, HEADER_HEIGHT_LOGICAL);
      if (!current(opening)) return;
      pendingRestore = false;
      expectedRestoreUrl = undefined;
      scheduleProbe();
    } catch (error) {
      if (current(opening)) {
        pendingRestore = false;
        expectedRestoreUrl = undefined;
        actions.setNotice(String(error));
      }
    }
  }

  async function restoreSession(sourceId: string, url: string) {
    invalidateNavigation();
    const token = navigation.capture(sourceId);
    const request = ++restoreRequest;
    expectedRestoreUrl = canonicalUrl(url);
    pendingRestore = true;
    setState((draft) => {
      if (!draft.activeSession) return;
      draft.activeSession.lastProbe = null;
      draft.activeSession.manualLocationTarget = null;
      draft.activeSession.statusMessage = "正在恢復已儲存的位置…";
    });
    try {
      const outcome = await ipc.restoreExternalPosition(sourceId);
      if (!current(token) || request !== restoreRequest) return;
      setState((draft) => {
        if (!draft.activeSession) return;
        const manual = outcome.method === "manual-prompt";
        draft.activeSession.statusMessage = outcome.detail
          + (!outcome.restored || outcome.method === "chapter-only" ? " · " + retainedPosition : "");
        if (manual && outcome.kindleLocation) {
          draft.activeSession.manualLocationTarget = outcome.kindleLocation;
          draft.dialog = { kind: "external-tools" };
        }
      });
    } catch (error) {
      if (current(token) && request === restoreRequest) actions.setNotice(String(error) + " · " + retainedPosition);
    } finally {
      if (current(token) && request === restoreRequest) {
        pendingRestore = false;
        expectedRestoreUrl = undefined;
        scheduleProbe(true);
      }
    }
  }

  // Bootstrap initial state and subscribe to host events
  onSettled(() => {
    let disposed = false;
    void Promise.all([
      actions.reloadState(),
      actions.reloadDavAccounts().catch((error) => actions.setNotice(String(error))),
    ]).then(async () => {
      if (disposed) return;
      await actions.refreshSyncState().catch((error) => actions.setNotice(String(error)));
      if (disposed) return;
      await actions.autoSync("open");
    });
    void actions.checkForUpdate(false);
    let unlistenProgress: (() => void) | null = null;
    void onBookCacheProgress((progress) => {
      if (disposed) return;
      setState((draft) => {
        const next = applyBookCacheProgress(draft.cacheProgress, progress);
        if (next !== draft.cacheProgress) draft.cacheProgress = next;
      });
    }).then((unlisten) => {
      if (disposed) unlisten();
      else unlistenProgress = unlisten;
    }).catch((error) => actions.setNotice(String(error)));
    let unlisten: (() => void) | null = null;
    void onExternalReaderNavigated((payload) => {
      const session = state.activeSession;
      if (disposed || !session || !payload.url) return;
      const changed = session.currentUrl !== payload.url;
      if (payload.phase === "title" && !changed) return;
      const expected = pendingRestore && canonicalUrl(payload.url) === expectedRestoreUrl;
      if (expected && payload.phase === "started") {
        // A restore may initiate one navigation. A later reload is a different observation.
        expectedRestoreUrl = undefined;
      }
      if (!expected && (changed || payload.phase === "started")) {
        invalidateNavigation();
        setState((draft) => {
          if (!draft.activeSession) return;
          draft.activeSession.currentUrl = payload.url;
          draft.activeSession.lastProbe = null;
          draft.activeSession.manualLocationTarget = null;
          draft.activeSession.statusMessage = "外部頁面正在載入…";
          if (draft.dialog.kind === "relation") draft.dialog = { kind: "none" };
        });
      } else if (changed) {
        setState((draft) => { if (draft.activeSession) draft.activeSession.currentUrl = payload.url; });
      }
      if (payload.phase !== "started") scheduleProbe();
    }).then((fn) => {
      if (disposed) fn();
      else unlisten = fn;
    });

    return () => {
      disposed = true;
      invalidateNavigation();
      unlisten?.();
      unlistenProgress?.();
    };
  });

  return [state, actions] as const;
}
