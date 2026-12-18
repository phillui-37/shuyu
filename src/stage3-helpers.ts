import type { BookCacheProgress, CachedBookEntry, DavAccountPublic, DavDirectoryEntry, RecoveryConfirmation, RecoveryPreview, SourceRecord, SyncConflictRecord } from "./types.ts";

export const NEXTCLOUD_URL_PLACEHOLDER = "https://cloud.example.com/";
export const DEFAULT_SYNC_HREF = "/.shuyu/progress-v1.json";
export const MANUAL_CHECKS_SUBDIR = "dev-checks";
export const MANUAL_CHECKS_FILENAME = "manual-checks-v1.json";
export const DEBUG_FEEDBACK_FILENAME = "feedback-v1.json";

function devChecksSidecarHref(syncHref: string, filename: string): string {
  const trimmed = (syncHref.trim() || DEFAULT_SYNC_HREF).replace(/^\/+/u, "");
  if (!trimmed || trimmed.endsWith("/") || /[?#\\]/u.test(trimmed)) {
    throw new Error("[invalidDavPath] 請先設定有效的同步檔案路徑。");
  }
  const slash = trimmed.lastIndexOf("/");
  const parent = slash >= 0 ? trimmed.slice(0, slash).replace(/\/+$/u, "") : "";
  return parent
    ? `${parent}/${MANUAL_CHECKS_SUBDIR}/${filename}`
    : `${MANUAL_CHECKS_SUBDIR}/${filename}`;
}

export function manualChecksWebdavHref(syncHref: string): string {
  return devChecksSidecarHref(syncHref, MANUAL_CHECKS_FILENAME);
}

export function debugFeedbackWebdavHref(syncHref: string): string {
  return devChecksSidecarHref(syncHref, DEBUG_FEEDBACK_FILENAME);
}

export function validateCustomDavUrl(value: string, authenticated = false): URL {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw new Error("[invalidDavPath] 請輸入有效的 WebDAV 網址。");
  }
  if (!/^https?:$/u.test(url.protocol) || !url.hostname || url.username || url.password
      || url.href.includes("?") || url.href.includes("#")) {
    throw new Error("[invalidDavPath] 請輸入不含帳密、查詢參數或片段的 HTTP(S) 網址。");
  }
  const loopback = /^(?:localhost|127\.\d+\.\d+\.\d+|\[::1\])$/iu.test(url.hostname);
  if (authenticated && url.protocol === "http:" && !loopback) {
    throw new Error("[insecureTransport] 使用帳密時須以 HTTPS 連線。");
  }
  return url;
}

export function buildNextcloudDavUrl(serverUrl: string, username: string): string {
  if (!username || username === "." || username === "..") {
    throw new Error("[invalidDavPath] 請輸入 Nextcloud 使用者名稱。");
  }
  const url = validateCustomDavUrl(serverUrl.trim(), true);
  const collection = "/remote.php/dav/files";
  const path = url.pathname.replace(/\/+$/u, "");
  const encoded = encodeURIComponent(username).replace(/[!'()*]/gu, (ch) =>
    "%" + ch.charCodeAt(0).toString(16).toUpperCase(),
  );
  url.pathname = path.includes(collection + "/")
    ? path + "/"
    : path.replace(/\/remote\.php\/dav\/files$/u, "") + collection + "/" + encoded + "/";
  return url.href;
}

export function applyBookCacheProgress(
  current: BookCacheProgress | null, event: BookCacheProgress,
): BookCacheProgress | null {
  if (!current || current.requestId !== event.requestId || current.accountId !== event.accountId
      || current.href !== event.href) return current;
  if (["ready", "stale", "error"].includes(current.state)
      && ["queued", "downloading", "verifying"].includes(event.state)) return current;
  return {
    ...event,
    receivedBytes: Math.max(current.receivedBytes, event.receivedBytes),
    totalBytes: event.totalBytes ?? current.totalBytes,
  };
}

export function parseIpcErrorCode(error: unknown): string | null {
  const message = error instanceof Error ? error.message : String(error);
  const code = /^\[([A-Za-z][A-Za-z0-9_]*)\]/u.exec(message)?.[1];
  return code?.replace(/([a-z0-9])([A-Z])/gu, "$1_$2").toUpperCase() ?? null;
}

const FIELD_LABELS: Record<string, string> = {
  status: "閱讀狀態", title: "書名", author: "作者", seriesName: "系列", volumeNumber: "卷次",
  label: "版本", updatedAt: "更新時間", providerId: "來源", language: "語言", davHref: "WebDAV 路徑",
  editionLabel: "版本", binding: "來源連結", position: "閱讀位置",
  source: "來源", work: "作品", edition: "版本", identityKey: "書籍識別", fileHash: "檔案雜湊",
  directionPref: "閱讀方向", pageTurnDirection: "翻頁方向", detectedDirection: "檔案方向", deleted: "已刪除", entity: "書架資料",
};
const STATUS_LABELS: Record<string, string> = { unread: "未讀", reading: "閱讀中", read: "已讀" };

function record(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : null;
}

function textValue(value: unknown): string {
  if (value === null || value === undefined || value === "") return "—";
  if (typeof value === "string" || typeof value === "number") return String(value);
  if (typeof value === "boolean") return value ? "是" : "否";
  return JSON.stringify(value);
}

function positionOrder(base: unknown, value: unknown): number {
  const before = record(base);
  const after = record(value);
  if (!before || !after) return 0;
  for (const key of ["kindleLocation", "pageNumber", "chapterId"] as const) {
    const left = before[key];
    const right = after[key];
    if (left == null || right == null || !/^\d+(?:\.\d+)?$/u.test(String(left))
        || !/^\d+(?:\.\d+)?$/u.test(String(right))) continue;
    if (Number(left) !== Number(right)) return Number(right) - Number(left);
  }
  if (before.chapterId !== after.chapterId || before.url !== after.url) return 0;
  for (const key of ["paragraphIndex", "charOffset", "pageRatio"] as const) {
    const left = before[key];
    const right = after[key];
    if (typeof left === "number" && typeof right === "number" && left !== right) return right - left;
  }
  return 0;
}

function conflictValue(field: string, value: unknown): string {
  const fields = record(value);
  if (field === "position" && fields) {
    const lines = [
      fields.chapterTitle ?? fields.chapterId,
      typeof fields.firstLineSnippet === "string" ? fields.firstLineSnippet.split(/\r?\n/u)[0] : null,
      fields.kindleLocation ? `Kindle Location ${String(fields.kindleLocation)}` : null,
      fields.pageNumber != null ? `第 ${String(fields.pageNumber)} 頁` : null,
      fields.updatedAt,
    ];
    return lines.filter(Boolean).map(textValue).join("\n") || "—";
  }
  if (fields) {
    return Object.entries(fields)
      .filter(([key, entry]) => FIELD_LABELS[key] && entry != null)
      .map(([key, entry]) => `${FIELD_LABELS[key]}：${conflictValue(key, entry)}`)
      .join("\n") || textValue(value);
  }
  return field === "status" ? STATUS_LABELS[String(value)] ?? textValue(value) : textValue(value);
}

export function formatSyncConflict(conflict: SyncConflictRecord) {
  const field = conflict.field.replace(/_([a-z])/gu, (_, letter: string) => letter.toUpperCase());
  const format = (value: unknown, compareWithLocal = false) => {
    const anchor = (entry: unknown) =>
      field === "binding" ? record(entry)?.position : field === "position" ? entry : null;
    const summary = conflictValue(field, value);
    const earlierThanBase = positionOrder(anchor(conflict.base), anchor(value)) < 0;
    const earlierThanLocal = compareWithLocal && positionOrder(anchor(conflict.local), anchor(value)) < 0;
    if (earlierThanBase) return `${summary}\n回跳至較基準早的位置`;
    if (earlierThanLocal) return `${summary}\n回跳至較本機早的位置`;
    return summary;
  };
  return {
    source: conflict.label,
    field: FIELD_LABELS[field] ?? field,
    base: format(conflict.base),
    local: format(conflict.local),
    remote: format(conflict.remote, true),
  };
}

export function davReadOptions(entry: DavDirectoryEntry, refresh: boolean) {
  return {
    expectedEtag: entry.etag,
    expectedSize: entry.contentLength,
    forceRefresh: refresh || entry.stale,
  };
}

export function applyDavCacheResult(entry: DavDirectoryEntry, cached: CachedBookEntry): DavDirectoryEntry {
  return { ...entry, cached: true, stale: cached.stale, cachedAt: cached.cachedAt, localSha256: cached.sha256 };
}

export const OFFLINE_BOOK_NOTICE = "正在開啟離線快取副本，內容可能並非最新版本。";

export function formatCacheBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  if (bytes >= 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${Math.round(bytes)} B`;
}

export function formatOversizedCacheWarning(
  fileSizeBytes: number,
  maxBytes: number,
  evictedBlobs = 0,
): string {
  const suffix = evictedBlobs > 0
    ? `，已保留此書並自動清除 ${evictedBlobs} 個較舊快取。`
    : "，已暫時保留此書供閱讀。";
  return `此書檔大小（${formatCacheBytes(fileSizeBytes)}）超過快取上限（${formatCacheBytes(maxBytes)}）${suffix}`;
}

export function canAutoRedownloadMissingSource(
  source: Pick<SourceRecord, "contentMissing" | "davAccountId" | "davHref">,
  bookAccounts: ReadonlyArray<Pick<DavAccountPublic, "accountId">>,
  offline: boolean,
): boolean {
  if (!source.contentMissing || offline || !source.davAccountId || !source.davHref) return false;
  return bookAccounts.some((account) => account.accountId === source.davAccountId);
}

export function confirmRecovery(preview: RecoveryPreview): RecoveryConfirmation {
  return {
    confirmChanged: true,
    expectedCandidateHash: preview.candidateHash,
    expectedSourceRevision: preview.sourceRevision,
  };
}

export function createOperationScope() {
  let generation = 0;
  let disposed = false;
  return {
    begin(isInContext?: () => boolean) {
      const current = ++generation;
      return () => !disposed && current === generation && (isInContext?.() ?? true);
    },
    dispose() {
      disposed = true;
      generation++;
    },
  };
}
