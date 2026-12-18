import {
  buildNextcloudDavUrl,
  DEBUG_FEEDBACK_FILENAME,
  debugFeedbackWebdavHref,
  manualChecksWebdavHref,
  MANUAL_CHECKS_FILENAME,
  MANUAL_CHECKS_SUBDIR,
  validateCustomDavUrl,
} from "./stage3-helpers.ts";
import { normalizeShelfTags } from "./shelfTags.ts";
import type {
  BookCacheMutationResponse, BookCacheProgress, BookCachePruneReport, BookCacheStatus,
  CachedBookEntry, CacheWebDavBookInput, CacheWebDavBookResponse,
  ConflictChoice, DavAccountPublic, DavAccountPurpose, DavDirectoryEntry, DavDirectoryListing, LocalInspectionResponse,
  ManualChecksSyncOutcome, DebugFeedbackRecord, DebugFeedbackSyncOutcome, ProviderSpreadAcceptance, ReaderSettings,
  SaveDavAccountInput, SourcePosition, SourceRecord, RecoveryConfirmation, RecoveryPreview,
  Stage1CheckRecord, SyncConflictRecord, SyncManualChecksInput, SyncNowInput, SyncStateSummary, WorkSummary,
} from "./types.ts";

const TICK = "2026-12-02T12:00:00.000Z";
const copy = structuredClone;
const error = (code: string, message: string) => new Error(`[${code}] ${message}`);
const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);
const delay = () => new Promise<void>((resolve) => setTimeout(resolve, 30));

type RemoteBook = { href: string; displayName: string; contentLength: number | null; etag: string | null; isCollection: boolean };
const BOOKS: RemoteBook[] = [
  { href: "novels/", displayName: "小說", contentLength: null, etag: null, isCollection: true },
  { href: "coastal-night-train.epub", displayName: "coastal-night-train.epub", contentLength: 12345, etag: '"epub-1"', isCollection: false },
  { href: "sample.pdf", displayName: "sample.pdf", contentLength: 12345, etag: '"pdf-1"', isCollection: false },
  { href: "novels/sample.txt", displayName: "sample.txt", contentLength: null, etag: '"txt-1"', isCollection: false },
];

export function enrichMockPlaceholder(
  source: SourceRecord,
  info: LocalInspectionResponse["inspection"],
  parentWork?: WorkSummary,
) {
  const wasPlaceholder = Boolean(source.metadataPlaceholder);
  source.metadataPlaceholder = false;
  if (parentWork && !parentWork.coverDataUrl && !parentWork.coverUrl && info.coverDataUrl) {
    parentWork.coverDataUrl = info.coverDataUrl;
  }
  if (!wasPlaceholder) return;
  const oldTitle = source.title;
  const nextTitle = info.title?.trim() || source.title;
  const nextAuthor = info.author?.trim() || source.author;
  const nextIdentity = info.identityKey?.trim() || `${info.providerId}:sha256:${info.fileHash.slice(0, 24)}`;
  Object.assign(source, { identityKey: nextIdentity, title: nextTitle, author: nextAuthor, language: info.language ?? source.language });
  if (parentWork) {
    if (!parentWork.title.trim() || parentWork.title === oldTitle) parentWork.title = nextTitle;
    if (!parentWork.author.trim()) parentWork.author = nextAuthor;
    if (info.coverDataUrl) parentWork.coverDataUrl = info.coverDataUrl;
  }
}

function addSourceAlias(target: SourceRecord, accountId: string, href: string) {
  const normalized = href.replace(/^\/+/u, "");
  if (!normalized) return;
  if (target.davAccountId === accountId && target.davHref?.replace(/^\/+/u, "") === normalized) return;
  target.davAliases ??= [];
  if (!target.davAliases.some((alias) => alias.accountId === accountId && alias.href === normalized)) {
    target.davAliases.push({ accountId, href: normalized });
  }
}

export function removeMockSource(works: WorkSummary[], source: SourceRecord, destination?: WorkSummary) {
  const index = works.findIndex((work) => work.workId === source.workId);
  if (index < 0) return;
  const work = works[index];
  for (const edition of work.editions) {
    edition.sources = edition.sources.filter((item) => item.sourceId !== source.sourceId);
  }
  work.editions = work.editions.filter((edition) => edition.sources.length);
  if (work.editions.length) return;
  if (destination && work.volumeTags?.length) {
    destination.volumeTags = normalizeShelfTags([...(destination.volumeTags ?? []), ...work.volumeTags]);
  }
  works.splice(index, 1);
}

export function deduplicateMockPlaceholder(
  works: WorkSummary[],
  source: SourceRecord,
  info: LocalInspectionResponse["inspection"],
  filePath: string,
  binding?: { accountId: string; href: string },
): SourceRecord | null {
  if (!source.metadataPlaceholder || !info.fileHash) return null;
  const effectiveBinding = binding
    ?? (source.davAccountId && source.davHref ? { accountId: source.davAccountId, href: source.davHref } : undefined);
  const effectiveAccountId = effectiveBinding?.accountId ?? null;
  const allSources = works.flatMap((work) => work.editions.flatMap((edition) => edition.sources));
  const candidates = allSources.filter((item) => item.sourceId !== source.sourceId
    && item.fileHash === info.fileHash
    && (!effectiveAccountId || !item.davAccountId || item.davAccountId === effectiveAccountId));
  candidates.sort((a, b) => Number(Boolean(a.contentMissing)) - Number(Boolean(b.contentMissing)));
  const duplicate = candidates[0];
  if (!duplicate || source.position) return null;
  if (effectiveBinding) {
    if (!duplicate.davAccountId) {
      duplicate.davAccountId = effectiveBinding.accountId;
      duplicate.davHref = effectiveBinding.href;
    } else {
      addSourceAlias(duplicate, effectiveBinding.accountId, effectiveBinding.href);
    }
  }
  for (const alias of source.davAliases ?? []) {
    addSourceAlias(duplicate, alias.accountId, alias.href);
  }
  if (duplicate.contentMissing) {
    Object.assign(duplicate, {
      url: filePath,
      fileSize: info.fileSize,
      detectedDirection: info.detectedDirection ?? duplicate.detectedDirection,
      contentMissing: false,
      metadataPlaceholder: false,
      davEtag: null,
    });
  }
  removeMockSource(works, source, works.find((work) => work.workId === duplicate.workId));
  return duplicate;
}

export function mockRecoveryPreview(
  source: SourceRecord,
  info: LocalInspectionResponse["inspection"],
  input: RecoveryConfirmation,
  local: boolean,
  binding?: { accountId: string; href: string },
  verifiedFresh = true,
  cachedMeta?: { etag?: string | null; size?: number | null; expectedEtag?: string | null; expectedSize?: number | null },
): RecoveryPreview & { contentChanged: boolean } {
  const hashes = [source.fileHash, source.position?.contentHash].filter((hash) => hash?.trim());
  const etagMismatch = (expected?: string | null) =>
    Boolean(expected?.startsWith('"')) && (!cachedMeta?.etag?.startsWith('"') || cachedMeta.etag !== expected);
  const sizeMismatch = (expected?: number | null) =>
    expected != null && cachedMeta?.size != null && cachedMeta.size !== expected;
  const validatorMismatch = !local
    && Boolean(source.metadataPlaceholder)
    && Boolean(binding)
    && (
      etagMismatch(source.davEtag)
      || etagMismatch(cachedMeta?.expectedEtag)
      || sizeMismatch(source.fileSize)
      || sizeMismatch(cachedMeta?.expectedSize)
    );
  const firstLazyPlaceholder = !local
    && verifiedFresh
    && Boolean(source.metadataPlaceholder)
    && Boolean(source.contentMissing)
    && hashes.length === 0
    && !validatorMismatch
    && Boolean(binding)
    && (!source.davAccountId || source.davAccountId === binding?.accountId)
    && Boolean(source.davHref && source.davHref.replace(/^\/+/u, "") === binding?.href.replace(/^\/+/u, ""));
  const contentChanged = firstLazyPlaceholder
    ? false
    : validatorMismatch
      ? true
      : hashes.length
        ? hashes.some((hash) => hash?.toLowerCase() !== info.fileHash.toLowerCase())
        : Boolean(source.identityKey && source.identityKey !== info.identityKey
          && source.identityKey !== `${info.providerId}:sha256:${info.fileHash.slice(0, 24)}`);
  const revision = JSON.stringify(source);
  const unverifiedPlaceholder = !local && Boolean(source.metadataPlaceholder) && !firstLazyPlaceholder;
  const confirmationRequired = input.confirmChanged
    ? input.expectedCandidateHash !== info.fileHash || input.expectedSourceRevision !== revision
    : contentChanged || unverifiedPlaceholder || (local && Boolean(source.contentMissing));
  return {
    contentChanged, confirmationRequired,
    candidateHash: confirmationRequired ? info.fileHash : null,
    sourceRevision: confirmationRequired ? revision : null,
    mismatchReason: !confirmationRequired ? null : contentChanged ? "hash-or-identity"
      : input.confirmChanged ? "preview-changed" : "missing-content",
  };
}

function safeHref(value: string): string {
  const href = value.replace(/^\/+|\/+$/gu, "");
  try {
    if (href && !href.split("/").every((part) => {
      const segment = decodeURIComponent(part);
      return segment.length > 0 && !/[/:\\?#]/u.test(segment) && !segment.includes(String.fromCharCode(0)) && segment !== "." && segment !== "..";
    })) throw error("invalidDavPath", "WebDAV 路徑無效。");
  } catch {
    throw error("invalidDavPath", "WebDAV 路徑無效。");
  }
  return href;
}

interface Target {
  baseline: Map<string, unknown>;
  remote: Map<string, unknown>;
  thumbnails: Map<string, string>;
  conflicts: SyncConflictRecord[];
  revision: string | null;
  syncedAt: string | null;
}

export function createMockStage3(
  getWorks: () => WorkSummary[],
  inspect: (path: string) => Promise<LocalInspectionResponse>,
  getSettings?: () => ReaderSettings,
  setSettings?: (next: ReaderSettings) => void,
) {
  const accounts = new Map<string, DavAccountPublic>();
  const accountGenerations = new Map<string, number>();
  const cache = new Map<string, { entry: CachedBookEntry; inspected: LocalInspectionResponse }>();
  const targets = new Map<string, Target>();
  const directorySnapshots = new Map<string, { entries: DavDirectoryListing["entries"]; cachedAt: string }>();
  const remoteManualChecks = new Map<string, {
    revision: string;
    stage1Checks: Stage1CheckRecord[];
    spreadAcceptances: ProviderSpreadAcceptance[];
  }>();
  const remoteDebugFeedback = new Map<string, {
    revision: string;
    items: DebugFeedbackRecord[];
  }>();
  const listeners = new Set<(progress: BookCacheProgress) => void>();
  const works = getWorks;
  const sources = () => works().flatMap((work) => work.editions.flatMap((edition) => edition.sources));
  let offline = false;
  let schemaVersion = 2;
  let lastBackupPath: string | null = null;
  let revision = 0;
  let batchSeq = 0;
  let maxCacheBytes: number | null = null;
  let accessSeq = 0;
  const nextAccessIso = () => new Date(Date.parse(TICK) + (++accessSeq) * 1000).toISOString();
  const blobKeyFor = (entry: Pick<CachedBookEntry, "sha256" | "path">) => {
    const ext = entry.path.split(".").pop()?.toLowerCase() ?? "bin";
    return `${entry.sha256}.${ext}`;
  };
  const protectedBlobKeys = (activeSourceId?: string | null, extraPaths: string[] = []): Set<string> => {
    const paths = new Set(extraPaths);
    if (activeSourceId) {
      const active = sources().find((item) => item.sourceId === activeSourceId);
      if (active?.url) paths.add(active.url);
    }
    const keys = new Set<string>();
    for (const { entry } of cache.values()) {
      if (paths.has(entry.path)) keys.add(blobKeyFor(entry));
    }
    return keys;
  };
  const markSourcesMissingForPaths = (removedPaths: Set<string>): string[] => {
    const affected: string[] = [];
    for (const source of sources()) {
      if (!source.contentMissing && source.url && removedPaths.has(source.url)) {
        source.contentMissing = true;
        affected.push(source.sourceId);
      }
    }
    return affected;
  };
  const getCacheStatus = (): BookCacheStatus => {
    const blobs = new Map<string, number>();
    for (const { entry } of cache.values()) {
      const bKey = blobKeyFor(entry);
      if (!blobs.has(bKey)) blobs.set(bKey, entry.size);
    }
    let totalBytes = 0;
    for (const size of blobs.values()) totalBytes += size;
    return {
      totalBytes,
      blobCount: blobs.size,
      entryCount: cache.size,
      maxBytes: maxCacheBytes,
    };
  };
  const enforceCacheCapacity = (pinnedPaths: string[] = [], activeSourceId?: string | null): BookCachePruneReport => {
    if (maxCacheBytes === null) {
      return {
        removedEntries: 0,
        removedBlobs: 0,
        freedBytes: 0,
        affectedSourceIds: [],
        exceedsLimit: false,
        status: getCacheStatus(),
      };
    }
    const pinned = protectedBlobKeys(activeSourceId, pinnedPaths);
    const groups = new Map<string, { keys: string[]; paths: Set<string>; size: number; lastAccessed: string; firstCached: string }>();
    for (const [mapKey, { entry }] of cache.entries()) {
      const bKey = blobKeyFor(entry);
      const accessed = entry.lastAccessedAt ?? entry.cachedAt;
      const existing = groups.get(bKey);
      if (existing) {
        existing.keys.push(mapKey);
        existing.paths.add(entry.path);
        if (accessed > existing.lastAccessed) existing.lastAccessed = accessed;
        if (entry.cachedAt < existing.firstCached) existing.firstCached = entry.cachedAt;
      } else {
        groups.set(bKey, {
          keys: [mapKey],
          paths: new Set([entry.path]),
          size: entry.size,
          lastAccessed: accessed,
          firstCached: entry.cachedAt,
        });
      }
    }
    let totalBytes = 0;
    for (const group of groups.values()) totalBytes += group.size;
    const ordered = [...groups.entries()].sort((a, b) =>
      a[1].lastAccessed.localeCompare(b[1].lastAccessed)
      || a[1].firstCached.localeCompare(b[1].firstCached)
      || a[0].localeCompare(b[0]),
    );
    let removedEntries = 0;
    let removedBlobs = 0;
    let freedBytes = 0;
    const removedPaths = new Set<string>();
    for (const [bKey, group] of ordered) {
      if (totalBytes <= maxCacheBytes) break;
      if (pinned.has(bKey)) continue;
      for (const mapKey of group.keys) {
        if (cache.delete(mapKey)) removedEntries += 1;
      }
      for (const p of group.paths) removedPaths.add(p);
      removedBlobs += 1;
      freedBytes += group.size;
      totalBytes = Math.max(0, totalBytes - group.size);
    }
    const affectedSourceIds = markSourcesMissingForPaths(removedPaths);
    const status = getCacheStatus();
    return {
      removedEntries,
      removedBlobs,
      freedBytes,
      affectedSourceIds,
      exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes,
      status,
    };
  };
  const currentSettings = (): ReaderSettings =>
    copy(getSettings?.() ?? {
      fontSize: 19,
      fontFamily: "serif",
      hudEnabled: true,
      hudMetrics: ["clock", "continuousTime"],
      remindersEnabled: true,
      restReminderMinutes: 45,
    });

  function account(id: string, expectedPurpose?: DavAccountPurpose): DavAccountPublic {
    const config = accounts.get(id);
    if (!config) throw error("notFound", "找不到 WebDAV 帳戶。");
    if (expectedPurpose && config.purpose !== expectedPurpose) {
      throw error("preconditionFailed", "WebDAV 帳戶用途不符。");
    }
    return config;
  }

  function requireOnline() {
    if (offline) throw error("offline", "目前為離線模式。");
  }

  function capture() {
    const entries = new Map<string, unknown>();
    for (const work of works()) {
      const { title, author, status, seriesName, volumeNumber } = work;
      entries.set(`work:${work.workId}`, { title, author, status, seriesName, volumeNumber });
      for (const edition of work.editions) {
        entries.set(`edition:${edition.editionId}`, { label: edition.label, workId: edition.workId });
        for (const source of edition.sources) {
          entries.set(`source:${source.sourceId}`, {
            identityKey: source.identityKey, providerId: source.providerId, title: source.title,
            fileHash: source.fileHash, davHref: source.davHref, directionPref: source.directionPref,
            ...(schemaVersion >= 2 && source.pageTurnDirection && source.pageTurnDirection !== "auto"
              ? { pageTurnDirection: source.pageTurnDirection } : {}),
          });
          if (source.position) {
            const position = copy(source.position);
            if (source.providerId.startsWith("local-")) delete position.url;
            entries.set(`position:${source.sourceId}`, position);
          }
        }
      }
    }
    return entries;
  }

  function target(id: string): Target {
    const existing = targets.get(id);
    if (existing) return existing;
    const next = { baseline: new Map(), remote: new Map(), thumbnails: new Map(), conflicts: [], revision: null, syncedAt: null };
    targets.set(id, next);
    return next;
  }

  function summary(id: string): SyncStateSummary {
    const t = target(id);
    const local = capture();
    const keys = new Set([...local.keys(), ...t.baseline.keys()]);
    return copy({
      offline,
      pendingChangesCount: [...keys].filter((key) => !same(local.get(key), t.baseline.get(key))).length,
      lastSyncedAt: t.syncedAt,
      lastRevision: t.revision,
      conflicts: t.conflicts,
      schemaVersion,
      baselineSchemaVersion: t.syncedAt ? schemaVersion : null,
      needsV2Migration: schemaVersion < 2,
      lastBackupPath,
    });
  }

  function apply(key: string, value: unknown) {
    const colon = key.indexOf(":");
    const kind = key.slice(0, colon);
    const id = key.slice(colon + 1);
    if (kind === "position") {
      const source = sources().find((entry) => entry.sourceId === id);
      if (source) source.position = copy(value as SourcePosition | null | undefined) ?? null;
    } else if (kind === "work" && value) {
      const work = works().find((entry) => entry.workId === id);
      if (work) Object.assign(work, copy(value));
    }
  }

  function withValue(map: Map<string, unknown>, key: string, value: unknown) {
    if (value === undefined) map.delete(key);
    else map.set(key, copy(value));
  }

  function sync(input: SyncNowInput) {
    requireOnline();
    if (input.backend === "webdav") account(input.accountId ?? "", "sync");
    const t = target(input.targetId);
    const local = capture();
    const merged = new Map(t.remote);
    const keys = new Set([...local.keys(), ...t.baseline.keys(), ...t.remote.keys()]);
    const conflicts: SyncConflictRecord[] = [];

    for (const key of keys) {
      const existing = t.conflicts.find((conflict) => conflict.conflictId === key);
      const base = t.baseline.get(key);
      const left = local.get(key);
      const right = t.remote.get(key);
      if (!same(left, right) && (existing || (!same(left, base) && !same(right, base)))) {
        const [kind, id] = key.split(":", 2);
        const previous = existing && same(existing.local, left) && same(existing.remote, right);
        conflicts.push({
          conflictId: key, targetId: input.targetId, entityKey: id,
          entityKind: kind === "position" ? "source" : kind,
          field: kind === "position" ? "position" : "entity",
          label: sources().find((item) => item.sourceId === id)?.title
            ?? works().find((item) => item.workId === id)?.title ?? id,
          base: base ?? null, local: left ?? null, remote: right ?? null,
          revision: previous ? existing.revision : `conflict-${++revision}`, createdAt: TICK,
        });
      } else {
        const value = same(left, base) ? right : left;
        if (!same(left, value)) apply(key, value);
        withValue(merged, key, value);
      }
    }
    t.conflicts = conflicts;
    if (!conflicts.length) {
      if (!same([...merged], [...t.remote]) || !t.revision) t.revision = `remote-${++revision}`;
      t.remote = merged;
      t.baseline = new Map(merged);
      t.syncedAt = TICK;
    }
    // Sidecar thumbnail cache: exchange thumbnails without affecting progress snapshot conflicts.
    for (const work of works()) {
      const localCover = work.coverDataUrl || null;
      const remoteCover = t.thumbnails.get(work.workId) ?? null;
      if (localCover && localCover !== remoteCover) {
        t.thumbnails.set(work.workId, localCover);
      } else if (!localCover && remoteCover) {
        work.coverDataUrl = remoteCover;
      }
    }
    return {
      outcome: { status: conflicts.length ? "conflict" : "synced", conflicts: copy(conflicts), revision: t.revision },
      state: summary(input.targetId), works: copy(works()), settings: currentSettings(),
    };
  }

  return {
    listAccounts: (purpose?: DavAccountPurpose) => copy(
      [...accounts.values()]
        .filter((entry) => !purpose || entry.purpose === purpose)
        .sort((a, b) => a.name.localeCompare(b.name) || a.accountId.localeCompare(b.accountId)),
    ),
    getAccount: (id: string) => copy(accounts.get(id) ?? null),
    saveAccount(input: SaveDavAccountInput): DavAccountPublic {
      const { secret, clearSecret, accountId, name, preset, baseUrl, bookRootHref, syncHref, username } = input;
      const purpose: DavAccountPurpose = input.purpose ?? "books";
      const old = accounts.get(accountId);
      if (old && old.purpose !== purpose) {
        throw error("preconditionFailed", "無法變更既有 WebDAV 設定的用途。");
      }
      const url = validateCustomDavUrl(baseUrl, preset === "nextcloud" || Boolean(username || secret));
      const endpoint = preset === "nextcloud" ? buildNextcloudDavUrl(baseUrl, username) : url.href;
      safeHref(bookRootHref);
      safeHref(syncHref);
      if (purpose === "sync" && (!syncHref.replace(/^\/+|\/+$/gu, "") || syncHref.endsWith("/"))) {
        throw error("invalidDavPath", "進度同步路徑必須指向檔案。");
      }
      const oldEndpoint = old && (old.preset === "nextcloud" ? buildNextcloudDavUrl(old.baseUrl, old.username) : new URL(old.baseUrl).href);
      const hasCredential = !clearSecret && (Boolean(secret) || Boolean(
        old?.hasCredential && old.username === username && oldEndpoint && new URL(oldEndpoint).origin === url.origin,
      ));
      validateCustomDavUrl(url.href, Boolean(username || hasCredential));
      if (purpose === "books" && old && (oldEndpoint !== endpoint || old.bookRootHref !== bookRootHref || old.username !== username || old.preset !== preset)) {
        accountGenerations.set(accountId, (accountGenerations.get(accountId) ?? 1) + 1);
        for (const [key, { entry }] of cache) if (entry.accountId === accountId) cache.delete(key);
        for (const key of directorySnapshots.keys()) if (key.startsWith(`["${accountId}",`)) directorySnapshots.delete(key);
        for (const source of sources()) {
          if (source.davAccountId === accountId) {
            source.davAccountId = null;
            source.davEtag = null;
            source.metadataPlaceholder = false;
          }
          if (source.davAliases?.length) {
            source.davAliases = source.davAliases.filter((alias) => alias.accountId !== accountId);
          }
        }
      } else if (!accountGenerations.has(accountId)) {
        accountGenerations.set(accountId, 1);
      }
      const next: DavAccountPublic = {
        accountId, name, purpose, preset, baseUrl, bookRootHref, syncHref, username, hasCredential, updatedAt: TICK,
      };
      accounts.set(accountId, next);
      return copy(next);
    },
    testConnection(id: string) {
      requireOnline();
      account(id);
      return { status: 207 };
    },
    listDirectory(accountId: string, href: string): DavDirectoryListing {
      requireOnline();
      account(accountId, "books");
      const dir = safeHref(href);
      if (dir && !BOOKS.some((book) => book.isCollection && book.href === dir + "/")) {
        throw error("notFound", "找不到 WebDAV 資料夾。");
      }
      const prefix = dir ? dir + "/" : "";
      const entries: DavDirectoryEntry[] = BOOKS
        .filter((book) => book.href.startsWith(prefix) && book.href !== prefix
          && !book.href.slice(prefix.length).replace(/\/$/u, "").includes("/"))
        .map((book) => {
          const local = cache.get(JSON.stringify([accountId, book.href]))?.entry;
          return {
            ...book, contentType: null, lastModified: TICK, cached: Boolean(local),
            stale: local?.stale ?? false, cachedAt: local?.cachedAt ?? null, localSha256: local?.sha256 ?? null,
          };
        });
      const generation = accountGenerations.get(accountId) ?? 1;
      directorySnapshots.set(JSON.stringify([accountId, dir]), { entries: copy(entries), cachedAt: TICK });
      return { accountId, href, entries, collectionGeneration: generation };
    },
    getCachedDirectory(accountId: string, href: string): DavDirectoryListing | null {
      const generation = accountGenerations.get(accountId) ?? 1;
      const snapshot = directorySnapshots.get(JSON.stringify([accountId, safeHref(href)]));
      if (!snapshot) return null;
      const entries = copy(snapshot.entries).map((entry) => {
        if (entry.isCollection) return entry;
        const local = cache.get(JSON.stringify([accountId, entry.href]))?.entry;
        return {
          ...entry,
          cached: Boolean(local),
          stale: Boolean(local && (
            local.stale
            || (entry.etag != null && local.etag !== entry.etag)
            || (entry.contentLength != null && local.size !== entry.contentLength)
          )),
          cachedAt: local?.cachedAt ?? null,
          localSha256: local?.sha256 ?? null,
        };
      });
      return { accountId, href, entries, cachedAt: snapshot.cachedAt, fromCache: true, collectionGeneration: generation };
    },
    async batchImport(
      accountId: string,
      dirHref?: string | null,
      explicitEntries?: Array<{ href: string; displayName: string; contentLength: number | null; etag?: string | null }> | null,
      expectedGeneration?: number | null,
    ) {
      account(accountId, "books");
      const currentGen = accountGenerations.get(accountId) ?? 1;
      if (expectedGeneration != null && expectedGeneration !== currentGen) {
        throw error("preconditionFailed", "書庫根目錄設定已變更。");
      }
      const candidates = explicitEntries ?? this.listDirectory(accountId, dirHref ?? "").entries
        .filter((entry) => !entry.isCollection)
        .map((entry) => ({ href: entry.href, displayName: entry.displayName, contentLength: entry.contentLength, etag: entry.etag }));
      let importedCount = 0;
      let skippedCount = 0;
      for (const item of candidates) {
        const href = item.href.replace(/^\/+/u, "");
        let decodedLeaf: string;
        try {
          decodedLeaf = decodeURIComponent(href.split("/").pop() ?? "");
        } catch {
          skippedCount += 1;
          continue;
        }
        const extension = decodedLeaf.match(/\.(epub|pdf|txt)$/iu)?.[1]?.toLowerCase();
        if (!extension) {
          skippedCount += 1;
          continue;
        }
        if (sources().some((source) =>
          (source.davAccountId === accountId && source.davHref?.replace(/^\/+/u, "") === href)
          || source.davAliases?.some((alias) => alias.accountId === accountId && alias.href === href)
        )) {
          skippedCount += 1;
          continue;
        }
        const providerId = `local-${extension}`;
        const title = (item.displayName.trim() ? item.displayName : decodedLeaf).replace(/\.(epub|pdf|txt)$/iu, "");
        const cachedRecord = cache.get(JSON.stringify([accountId, safeHref(href)]));
        const cachedEntry = cachedRecord?.entry && !cachedRecord.entry.stale
          && (item.contentLength == null || item.contentLength === cachedRecord.entry.size)
          && (!item.etag || item.etag === cachedRecord.entry.etag)
          ? cachedRecord.entry : undefined;
        if (cachedEntry) {
          const hashMatches = sources().filter((source) => source.fileHash === cachedEntry.sha256 && source.providerId === providerId);
          const preferred = hashMatches.find((s) => !s.contentMissing && s.davAccountId === accountId)
            ?? hashMatches.find((s) => !s.contentMissing && !s.davAccountId)
            ?? hashMatches.find((s) => s.davAccountId === accountId)
            ?? hashMatches.find((s) => !s.davAccountId);
          if (preferred) {
            if (!preferred.davAccountId) {
              preferred.davAccountId = accountId;
              preferred.davHref = href;
            } else {
              addSourceAlias(preferred, accountId, href);
            }
            if (preferred.contentMissing) {
              preferred.url = cachedEntry.path;
              preferred.fileSize = cachedEntry.size;
              preferred.contentMissing = false;
              preferred.metadataPlaceholder = false;
              preferred.davEtag = null;
            }
            skippedCount += 1;
            continue;
          }
        }
        const seq = ++batchSeq;
        const info = cachedEntry ? cachedRecord?.inspected.inspection : undefined;
        const resolvedTitle = info?.title?.trim() || title;
        const resolvedAuthor = info?.author?.trim() || "";
        const resolvedIdentity = info
          ? (info.identityKey?.trim() || `${providerId}:sha256:${info.fileHash.slice(0, 24)}`)
          : `webdav:${accountId}:${href}`;
        const source = {
          sourceId: `mock-dav-${seq}`, davAccountId: accountId, davHref: href, contentMissing: !cachedEntry,
          metadataPlaceholder: !cachedEntry,
          editionId: `mock-ed-${seq}`, workId: `mock-work-${seq}`, providerId, identityKey: resolvedIdentity,
          title: resolvedTitle, author: resolvedAuthor, url: cachedEntry?.path ?? "", fileHash: cachedEntry?.sha256 ?? null,
          davEtag: cachedEntry ? null : (item.etag?.startsWith('"') ? item.etag : null),
          fileSize: cachedEntry?.size ?? item.contentLength, directionPref: "auto" as const,
        };
        works().push({
          workId: source.workId, title: resolvedTitle, author: resolvedAuthor, status: "unread",
          editions: [{ editionId: source.editionId, workId: source.workId, label: "原版", sources: [source] }],
          lastReadSourceId: source.sourceId,
        });
        importedCount += 1;
      }
      return { scannedCount: candidates.length, importedCount, skippedCount, failed: [], works: copy(works()) };
    },
    listen(cb: (progress: BookCacheProgress) => void) {
      listeners.add(cb);
      return () => { listeners.delete(cb); };
    },
    async cacheBook(input: CacheWebDavBookInput): Promise<CacheWebDavBookResponse> {
      const { accountId, requestId, href } = input;
      const total = input.expectedSize ?? null;
      let received = 0;
      const emit = (state: BookCacheProgress["state"], totalBytes = total) => {
        for (const listener of listeners) listener({ accountId, requestId, href, state, receivedBytes: received, totalBytes });
      };
      emit("queued");
      try {
        const configured = account(accountId, "books");
        const book = BOOKS.find((item) => !item.isCollection && item.href === safeHref(href));
        if (!book) throw error("notFound", "找不到 WebDAV 書籍。");
        const key = JSON.stringify([accountId, book.href]);
        const previous = cache.get(key);
        const path = "mock://dav/" + book.href;
        const confirming = Boolean(input.sourceId && input.confirmChanged);
        const placeholderSource = input.sourceId ? sources().find((item) => item.sourceId === input.sourceId) : undefined;
        const sourceIsPlaceholder = Boolean(placeholderSource?.metadataPlaceholder);
        const bypassTransferValidators = confirming || sourceIsPlaceholder;
        const expectedEtag = !bypassTransferValidators && input.expectedEtag?.startsWith('"') ? input.expectedEtag : null;
        const expectedSize = bypassTransferValidators ? null : total;
        const matches = (entry: Pick<CachedBookEntry, "etag" | "size" | "sha256">) =>
          (!expectedEtag || expectedEtag === entry.etag)
          && (expectedSize === null || expectedSize === entry.size)
          && (!input.expectedSha256 || input.expectedSha256 === entry.sha256);
        let cached = previous;
        let refreshError: string | null = null;
        if (!cached || cached.entry.stale || confirming || sourceIsPlaceholder || input.forceRefresh || !matches(cached.entry)) {
          if (offline) {
            refreshError = "offline";
          } else {
            const inspected = await inspect(path);
            const info = inspected.inspection;
            const stamp = nextAccessIso();
            const entry: CachedBookEntry = {
              accountId, href: book.href, etag: book.etag, sha256: info.fileHash, size: info.fileSize,
              path, cachedAt: stamp, lastVerifiedAt: stamp, lastAccessedAt: stamp, stale: false,
            };
            if (!matches(entry)) {
              refreshError = input.expectedSha256 && input.expectedSha256 !== entry.sha256
                ? "integrityMismatch" : "preconditionFailed";
            } else {
              received = Math.floor(entry.size / 2);
              emit("downloading", total ?? book.contentLength);
              await delay();
              received = entry.size;
              emit("downloading", total ?? book.contentLength);
              cached = { entry, inspected };
            }
          }
        }
        if (!cached) throw error(refreshError ?? "notFound", "無法取得 WebDAV 書籍。");
        if (account(accountId, "books") !== configured) throw error("preconditionFailed", "WebDAV 帳戶已變更。");
        const { inspected } = cached;
        const info = inspected.inspection;
        const entry: CachedBookEntry = {
          ...cached.entry,
          lastAccessedAt: nextAccessIso(),
          stale: Boolean(refreshError),
        };
        received = entry.size;
        emit("verifying", entry.size);
        cache.set(key, { entry, inspected });
        let recovery: RecoveryPreview & { contentChanged: boolean } = { confirmationRequired: false, contentChanged: false };
        let resolvedSourceId: string | undefined;
        let worksChanged = false;
        if (input.sourceId) {
          const source = sources().find((item) => item.sourceId === input.sourceId);
          if (!source) throw error("notFound", "找不到來源。");
          if (source.providerId !== info.providerId) throw error("unsupportedFormat", "檔案格式與來源不符。");
          recovery = mockRecoveryPreview(
            source, info, input, false, { accountId, href: book.href }, !entry.stale,
            { etag: entry.etag, size: entry.size, expectedEtag: input.expectedEtag, expectedSize: total },
          );
          if (!recovery.confirmationRequired) {
            const duplicate = deduplicateMockPlaceholder(works(), source, info, path, { accountId, href: book.href });
            if (duplicate) {
              resolvedSourceId = duplicate.sourceId;
              worksChanged = true;
            } else {
              const readingKnownAlias = Boolean(
                source.davAccountId && source.davHref
                && source.davAliases?.some((alias) => alias.accountId === accountId && alias.href === book.href),
              );
              Object.assign(source, {
                url: path, fileHash: info.fileHash, fileSize: info.fileSize,
                ...(readingKnownAlias ? {} : { davAccountId: accountId, davHref: book.href }),
                contentMissing: false, davEtag: null,
              });
              enrichMockPlaceholder(source, info, works().find((work) => work.workId === source.workId));
              resolvedSourceId = input.sourceId;
              worksChanged = true;
            }
          }
        }
        const cachePrune = enforceCacheCapacity([entry.path]);
        if (cachePrune.affectedSourceIds.length > 0) worksChanged = true;
        emit(entry.stale ? "stale" : "ready", entry.size);
        return {
          ...inspected,
          cached: { entry, refreshError },
          ...recovery,
          resolvedSourceId,
          works: worksChanged ? copy(works()) : undefined,
          cachePrune,
        };
      } catch (err) {
        emit("error");
        throw err;
      }
    },
    getBookCacheStatus: getCacheStatus,
    touchCacheByPath(filePath: string) {
      for (const item of cache.values()) {
        if (item.entry.path === filePath) item.entry.lastAccessedAt = nextAccessIso();
      }
    },
    setBookCacheLimit(maxBytes: number | null, activeSourceId?: string | null): BookCacheMutationResponse {
      maxCacheBytes = maxBytes != null && Number.isFinite(maxBytes) && maxBytes > 0 ? Math.floor(maxBytes) : null;
      const report = enforceCacheCapacity([], activeSourceId);
      return { report, works: copy(works()) };
    },
    clearBookCacheEntry(accountId: string, href: string, activeSourceId?: string | null): BookCacheMutationResponse {
      const normalized = safeHref(href);
      const key = JSON.stringify([accountId, normalized]);
      const existing = cache.get(key);
      if (!existing) {
        const status = getCacheStatus();
        return {
          report: {
            removedEntries: 0, removedBlobs: 0, freedBytes: 0, affectedSourceIds: [],
            exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes, status,
          },
          works: copy(works()),
        };
      }
      const bKey = blobKeyFor(existing.entry);
      if (protectedBlobKeys(activeSourceId).has(bKey)) {
        throw error("preconditionFailed", "目前開啟中的書檔無法清除快取。");
      }
      cache.delete(key);
      const stillReferenced = [...cache.values()].some((item) => blobKeyFor(item.entry) === bKey);
      const affectedSourceIds = stillReferenced ? [] : markSourcesMissingForPaths(new Set([existing.entry.path]));
      const status = getCacheStatus();
      return {
        report: {
          removedEntries: 1,
          removedBlobs: stillReferenced ? 0 : 1,
          freedBytes: stillReferenced ? 0 : existing.entry.size,
          affectedSourceIds,
          exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes,
          status,
        },
        works: copy(works()),
      };
    },
    clearAllBookCache(activeSourceId?: string | null): BookCacheMutationResponse {
      const protectedKeys = protectedBlobKeys(activeSourceId);
      let removedEntries = 0;
      const removedBlobs = new Map<string, number>();
      const removedPaths = new Set<string>();
      for (const [key, { entry }] of [...cache.entries()]) {
        const bKey = blobKeyFor(entry);
        if (protectedKeys.has(bKey)) continue;
        cache.delete(key);
        removedEntries += 1;
        if (!removedBlobs.has(bKey)) removedBlobs.set(bKey, entry.size);
        removedPaths.add(entry.path);
      }
      const affectedSourceIds = markSourcesMissingForPaths(removedPaths);
      let freedBytes = 0;
      for (const size of removedBlobs.values()) freedBytes += size;
      const status = getCacheStatus();
      return {
        report: {
          removedEntries,
          removedBlobs: removedBlobs.size,
          freedBytes,
          affectedSourceIds,
          exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes,
          status,
        },
        works: copy(works()),
      };
    },
    clearSourceCache(sourceId: string, activeSourceId?: string | null): BookCacheMutationResponse {
      const source = sources().find((item) => item.sourceId === sourceId);
      if (!source) throw error("notFound", "找不到來源。");
      const matchingEntries = [...cache.entries()].filter(([, { entry }]) => entry.path === source.url);
      if (!matchingEntries.length) {
        const status = getCacheStatus();
        return {
          report: {
            removedEntries: 0, removedBlobs: 0, freedBytes: 0, affectedSourceIds: [],
            exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes, status,
          },
          works: copy(works()),
        };
      }
      const bKey = blobKeyFor(matchingEntries[0]![1].entry);
      if (protectedBlobKeys(activeSourceId).has(bKey)) {
        throw error("preconditionFailed", "目前開啟中的書檔無法清除快取。");
      }
      const bindings: Array<[string, string]> = [];
      if (source.davAccountId && source.davHref) {
        bindings.push([source.davAccountId, source.davHref.replace(/^\/+/u, "")]);
      }
      for (const alias of source.davAliases ?? []) {
        const norm = alias.href.replace(/^\/+/u, "");
        if (!bindings.some(([a, h]) => a === alias.accountId && h === norm)) {
          bindings.push([alias.accountId, norm]);
        }
      }
      let removedEntries = 0;
      for (const [acc, href] of bindings) {
        const shared = sources().some((other) => other.sourceId !== sourceId && !other.contentMissing && (
          (other.davAccountId === acc && other.davHref?.replace(/^\/+/u, "") === href)
          || other.davAliases?.some((alias) => alias.accountId === acc && alias.href.replace(/^\/+/u, "") === href)
        ));
        if (!shared && cache.delete(JSON.stringify([acc, href]))) removedEntries += 1;
      }
      const stillReferenced = [...cache.values()].some((item) => blobKeyFor(item.entry) === bKey)
        || sources().some((other) => other.sourceId !== sourceId && !other.contentMissing && other.url === source.url);
      let removedBlobs = 0;
      let freedBytes = 0;
      let affectedSourceIds: string[] = [];
      if (!stillReferenced) {
        removedBlobs = 1;
        freedBytes = matchingEntries[0]![1].entry.size;
        affectedSourceIds = markSourcesMissingForPaths(new Set([source.url]));
      } else if (!source.contentMissing) {
        source.contentMissing = true;
        affectedSourceIds = [source.sourceId];
      }
      const status = getCacheStatus();
      return {
        report: {
          removedEntries, removedBlobs, freedBytes, affectedSourceIds,
          exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes, status,
        },
        works: copy(works()),
      };
    },
    deleteSource(sourceId: string, activeSourceId?: string | null): BookCacheMutationResponse {
      if (activeSourceId && activeSourceId === sourceId) {
        throw error("preconditionFailed", "目前開啟中的來源無法刪除。");
      }
      const allWorks = works();
      let deleted: SourceRecord | null = null;
      for (let wi = allWorks.length - 1; wi >= 0; wi -= 1) {
        const work = allWorks[wi]!;
        for (let ei = work.editions.length - 1; ei >= 0; ei -= 1) {
          const edition = work.editions[ei]!;
          const idx = edition.sources.findIndex((item) => item.sourceId === sourceId);
          if (idx >= 0) {
            deleted = edition.sources.splice(idx, 1)[0]!;
            if (edition.sources.length === 0) work.editions.splice(ei, 1);
            if (work.editions.length === 0) allWorks.splice(wi, 1);
            break;
          }
        }
        if (deleted) break;
      }
      if (!deleted) throw error("notFound", "找不到來源。");
      const bindings: Array<[string, string]> = [];
      if (deleted.davAccountId && deleted.davHref) {
        bindings.push([deleted.davAccountId, deleted.davHref.replace(/^\/+/u, "")]);
      }
      for (const alias of deleted.davAliases ?? []) {
        bindings.push([alias.accountId, alias.href.replace(/^\/+/u, "")]);
      }
      const protectedKeys = protectedBlobKeys(activeSourceId);
      let removedEntries = 0;
      const removedBlobs = new Map<string, number>();
      for (const [acc, href] of bindings) {
        const stillBound = sources().some((other) =>
          (other.davAccountId === acc && other.davHref?.replace(/^\/+/u, "") === href)
          || other.davAliases?.some((alias) => alias.accountId === acc && alias.href.replace(/^\/+/u, "") === href),
        );
        if (stillBound) continue;
        const mapKey = JSON.stringify([acc, href]);
        const cached = cache.get(mapKey);
        if (!cached) continue;
        const bKey = blobKeyFor(cached.entry);
        if (protectedKeys.has(bKey)) continue;
        cache.delete(mapKey);
        removedEntries += 1;
        const stillUsed = [...cache.values()].some((item) => blobKeyFor(item.entry) === bKey)
          || sources().some((other) => !other.contentMissing && other.url === cached.entry.path);
        if (!stillUsed && !removedBlobs.has(bKey)) removedBlobs.set(bKey, cached.entry.size);
      }
      let freedBytes = 0;
      for (const size of removedBlobs.values()) freedBytes += size;
      const status = getCacheStatus();
      return {
        report: {
          removedEntries, removedBlobs: removedBlobs.size, freedBytes, affectedSourceIds: [],
          exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes, status,
        },
        works: copy(works()),
      };
    },
    deleteWork(workId: string, activeSourceId?: string | null): BookCacheMutationResponse {
      const allWorks = works();
      const idx = allWorks.findIndex((work) => work.workId === workId);
      if (idx < 0) throw error("notFound", "找不到作品。");
      const targetWork = allWorks[idx]!;
      const workSources = targetWork.editions.flatMap((edition) => edition.sources);
      if (activeSourceId && workSources.some((item) => item.sourceId === activeSourceId)) {
        throw error("preconditionFailed", "目前開啟中的作品無法刪除。");
      }
      allWorks.splice(idx, 1);
      const protectedKeys = protectedBlobKeys(activeSourceId);
      let removedEntries = 0;
      const removedBlobs = new Map<string, number>();
      for (const src of workSources) {
        const bindings: Array<[string, string]> = [];
        if (src.davAccountId && src.davHref) bindings.push([src.davAccountId, src.davHref.replace(/^\/+/u, "")]);
        for (const alias of src.davAliases ?? []) bindings.push([alias.accountId, alias.href.replace(/^\/+/u, "")]);
        for (const [acc, href] of bindings) {
          const stillBound = sources().some((other) =>
            (other.davAccountId === acc && other.davHref?.replace(/^\/+/u, "") === href)
            || other.davAliases?.some((alias) => alias.accountId === acc && alias.href.replace(/^\/+/u, "") === href),
          );
          if (stillBound) continue;
          const mapKey = JSON.stringify([acc, href]);
          const cached = cache.get(mapKey);
          if (!cached) continue;
          const bKey = blobKeyFor(cached.entry);
          if (protectedKeys.has(bKey)) continue;
          cache.delete(mapKey);
          removedEntries += 1;
          const stillUsed = [...cache.values()].some((item) => blobKeyFor(item.entry) === bKey)
            || sources().some((other) => !other.contentMissing && other.url === cached.entry.path);
          if (!stillUsed && !removedBlobs.has(bKey)) removedBlobs.set(bKey, cached.entry.size);
        }
      }
      let freedBytes = 0;
      for (const size of removedBlobs.values()) freedBytes += size;
      const status = getCacheStatus();
      return {
        report: {
          removedEntries, removedBlobs: removedBlobs.size, freedBytes, affectedSourceIds: [],
          exceedsLimit: status.maxBytes !== null && status.totalBytes > status.maxBytes, status,
        },
        works: copy(works()),
      };
    },
    summary,
    setOffline(value: boolean, targetId = "webdav") {
      offline = value;
      return summary(targetId);
    },
    sync,
    syncManualChecks(
      input: SyncManualChecksInput,
      localChecks: Stage1CheckRecord[],
      localAcceptances: ProviderSpreadAcceptance[],
    ): ManualChecksSyncOutcome {
      requireOnline();
      let remotePath: string;
      let key: string;
      if (input.backend === "webdav") {
        const cfg = account(input.accountId ?? "", "sync");
        remotePath = manualChecksWebdavHref(cfg.syncHref);
        key = `webdav:${cfg.accountId}:${remotePath}`;
      } else {
        const base = input.directoryPath?.trim() || "sync-test-dir";
        remotePath = `${base.replace(/\/+$/u, "")}/${MANUAL_CHECKS_SUBDIR}/${MANUAL_CHECKS_FILENAME}`;
        key = `directory:${remotePath}`;
      }
      const existing = remoteManualChecks.get(key);
      const rank = { untested: 0, fail: 1, partial: 2, pass: 3 } as const;
      const checkMap = new Map<string, Stage1CheckRecord>();
      for (const rec of [...localChecks, ...(existing?.stage1Checks ?? [])]) {
        const k = `${rec.platform}|${rec.providerId}|${rec.capability}`;
        const prev = checkMap.get(k);
        if (!prev || rec.observedAt > prev.observedAt
          || (rec.observedAt === prev.observedAt && (rank[rec.status] > rank[prev.status]
            || (rank[rec.status] === rank[prev.status] && rec.notes > prev.notes)))) {
          checkMap.set(k, copy(rec));
        }
      }
      const acceptMap = new Map<string, ProviderSpreadAcceptance>();
      for (const entry of [...localAcceptances, ...(existing?.spreadAcceptances ?? [])]) {
        const k = `${entry.providerId}|${entry.platform}|${entry.mode}`;
        const prev = acceptMap.get(k);
        if (!prev || entry.updatedAt > prev.updatedAt
          || (entry.updatedAt === prev.updatedAt && Number(entry.accepted) > Number(prev.accepted))) {
          acceptMap.set(k, copy(entry));
        }
      }
      const stage1Checks = [...checkMap.values()].sort((a, b) =>
        a.platform.localeCompare(b.platform) || a.providerId.localeCompare(b.providerId) || a.capability.localeCompare(b.capability));
      const spreadAcceptances = [...acceptMap.values()].sort((a, b) =>
        a.providerId.localeCompare(b.providerId) || a.platform.localeCompare(b.platform) || a.mode.localeCompare(b.mode));
      const changed = !existing
        || !same(existing.stage1Checks, stage1Checks)
        || !same(existing.spreadAcceptances, spreadAcceptances);
      if (!existing && stage1Checks.length === 0 && spreadAcceptances.length === 0) {
        return { remotePath, revision: null, syncedAt: TICK, uploaded: false, stage1Checks, spreadAcceptances };
      }
      const rev = changed ? `"checks-${++revision}"` : existing.revision;
      if (changed) {
        remoteManualChecks.set(key, { revision: rev, stage1Checks: copy(stage1Checks), spreadAcceptances: copy(spreadAcceptances) });
      }
      return {
        remotePath,
        revision: rev,
        syncedAt: TICK,
        uploaded: changed,
        stage1Checks: copy(stage1Checks),
        spreadAcceptances: copy(spreadAcceptances),
      };
    },
    syncDebugFeedback(
      input: SyncManualChecksInput,
      localAllItems: DebugFeedbackRecord[],
    ): DebugFeedbackSyncOutcome {
      requireOnline();
      let remotePath: string;
      let key: string;
      if (input.backend === "webdav") {
        const cfg = account(input.accountId ?? "", "sync");
        remotePath = debugFeedbackWebdavHref(cfg.syncHref);
        key = `webdav:${cfg.accountId}:${remotePath}`;
      } else {
        const base = input.directoryPath?.trim() || "sync-test-dir";
        remotePath = `${base.replace(/\/+$/u, "")}/${MANUAL_CHECKS_SUBDIR}/${DEBUG_FEEDBACK_FILENAME}`;
        key = `directory:${remotePath}`;
      }
      const existing = remoteDebugFeedback.get(key);
      const mergedMap = new Map<string, DebugFeedbackRecord>();
      for (const rec of [...(existing?.items ?? []), ...localAllItems]) {
        if (!rec.id.trim()) continue;
        const prev = mergedMap.get(rec.id);
        const newer = !prev
          || rec.updatedAt > prev.updatedAt
          || (rec.updatedAt === prev.updatedAt && (
            (Boolean(rec.deletedAt) && !prev.deletedAt)
            || (Boolean(rec.deletedAt) === Boolean(prev.deletedAt) && rec.text > prev.text)
          ));
        if (newer) mergedMap.set(rec.id, copy(rec));
      }
      const allMerged = [...mergedMap.values()].sort((a, b) => a.id.localeCompare(b.id));
      const activeItems = allMerged
        .filter((item) => !item.deletedAt)
        .sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id));
      const changed = !existing || !same(existing.items, allMerged);
      if (!existing && allMerged.length === 0) {
        return { remotePath, revision: null, syncedAt: TICK, uploaded: false, items: [] };
      }
      const rev = changed ? `"feedback-${++revision}"` : existing.revision;
      if (changed) {
        remoteDebugFeedback.set(key, { revision: rev, items: copy(allMerged) });
      }
      return {
        remotePath,
        revision: rev,
        syncedAt: TICK,
        uploaded: changed,
        items: copy(activeItems),
      };
    },
    getMergedDebugFeedbackAll(input: SyncManualChecksInput): DebugFeedbackRecord[] {
      let remotePath: string;
      let key: string;
      if (input.backend === "webdav") {
        const cfg = account(input.accountId ?? "", "sync");
        remotePath = debugFeedbackWebdavHref(cfg.syncHref);
        key = `webdav:${cfg.accountId}:${remotePath}`;
      } else {
        const base = input.directoryPath?.trim() || "sync-test-dir";
        remotePath = `${base.replace(/\/+$/u, "")}/${MANUAL_CHECKS_SUBDIR}/${DEBUG_FEEDBACK_FILENAME}`;
        key = `directory:${remotePath}`;
      }
      return copy(remoteDebugFeedback.get(key)?.items ?? []);
    },
    setRemotePosition(targetId: string, sourceId: string, position: SourcePosition) {
      const t = target(targetId);
      const next = copy(position);
      if (sources().find((source) => source.sourceId === sourceId)?.providerId.startsWith("local-")) delete next.url;
      withValue(t.remote, `position:${sourceId}`, next);
      t.revision = `remote-${++revision}`;
    },
    resolve(targetId: string, conflictId: string, expectedRevision: string, choice: ConflictChoice) {
      const t = target(targetId);
      const conflict = t.conflicts.find((item) => item.conflictId === conflictId);
      const latest = capture().get(conflictId) ?? null;
      const refreshed = !conflict || conflict.revision !== expectedRevision || !same(conflict.local, latest);
      if (conflict && !same(conflict.local, latest)) {
        conflict.local = latest;
        conflict.revision = `conflict-${++revision}`;
      }
      if (conflict && !refreshed) {
        withValue(t.baseline, conflictId, conflict.remote ?? undefined);
        if (choice === "remote") apply(conflictId, conflict.remote);
        t.conflicts = t.conflicts.filter((item) => item !== conflict);
      }
      return { state: summary(targetId), works: copy(works()), settings: currentSettings(), refreshed };
    },
    setSchemaVersion(nextVersion: number, targetId = "webdav") {
      schemaVersion = nextVersion <= 1 ? 1 : 2;
      return summary(targetId);
    },
    upgradeSchemaV2(input: SyncNowInput) {
      const migratedFromVersion = schemaVersion;
      if (migratedFromVersion === 1) {
        lastBackupPath = "mock://sync-backups/progress-v1-backup.json";
      }
      schemaVersion = 2;
      const res = sync(input);
      if (setSettings) setSettings(res.settings);
      return {
        migration: {
          outcome: res.outcome,
          backupPath: lastBackupPath,
          backupSha256: lastBackupPath ? "mock-sha256" : null,
          migratedFromVersion,
          schemaVersion,
        },
        state: res.state,
        works: res.works,
        settings: res.settings,
      };
    },
  };
}
