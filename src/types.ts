// Shared data types — mirrors docs/stage1-contract.md §2 exactly (JSON camelCase over Tauri IPC).

export type WorkStatus = "unread" | "reading" | "read";
export type ShelfTagScope = { seriesId: string } | "volume";
export type ReaderFontFamily = "serif" | "sans";
export type PageTurnDirection = "auto" | "rtl" | "ltr";
export type ReaderHudMetric =
  | "clock"
  | "readSpeed"
  | "continuousTime"
  | "chapterRemainingPages"
  | "chapterEta"
  | "bookEta"
  | "battery";
export interface ReaderSettings {
  fontSize: number;
  fontFamily: ReaderFontFamily;
  hudEnabled?: boolean;
  hudMetrics?: ReaderHudMetric[];
  remindersEnabled?: boolean;
  restReminderMinutes?: number;
}
export interface BatteryStatus {
  levelPercent: number | null;
  charging: boolean | null;
}
export type ReadingDirection = "auto" | "vertical-rl" | "horizontal-tb";
export type SpreadMode = "paired" | "single" | "unknown";
export type CheckStatus = "untested" | "pass" | "partial" | "fail";

export type Stage1Capability =
  | "login"
  | "session_persist"
  | "open_book"
  | "extract_metadata"
  | "read_position"
  | "restore_position";

export type PositionPrecision =
  | "first-line"
  | "epub-cfi"
  | "pdf-page"
  | "txt-offset"
  | "kindle-location"
  | "chapter-only"
  | "manual-location";

export interface SourcePosition {
  chapterId?: string | null;
  chapterTitle?: string | null;
  url?: string | null;
  paragraphIndex?: number | null;
  charOffset?: number | null;
  firstLineSnippet?: string | null;
  kindleLocation?: string | null;
  epubCfi?: string | null;
  pageNumber?: number | null;
  pageRatio?: number | null;
  contentHash?: string | null;
  precision: PositionPrecision;
  direction: ReadingDirection;
  spreadMode: SpreadMode;
  updatedAt: string; // ISO-8601 UTC
}

export interface DavSourceAlias {
  accountId: string;
  href: string;
}

export interface SourceRecord {
  sourceId: string;
  davAccountId?: string | null;
  davHref?: string | null;
  davEtag?: string | null;
  davAliases?: DavSourceAlias[];
  contentMissing?: boolean;
  metadataPlaceholder?: boolean;
  editionId: string;
  workId: string;
  providerId: string; // e.g. "bilinovel" | "kindle-jp" | "local-epub" | "local-pdf" | "local-txt"
  identityKey: string; // e.g. "site:bilinovel:9" | "kindle-jp:B00..." | "isbn:978..."
  title: string;
  author: string;
  url: string;
  language?: string | null;
  fileHash?: string | null;
  fileSize?: number | null;
  editionLabel?: string | null;
  detectedDirection?: ReadingDirection | null;
  directionPref: ReadingDirection; // defaults to "vertical-rl" when unspecified
  pageTurnDirection?: PageTurnDirection; // per-book override; defaults to "auto"
  position?: SourcePosition | null;
}

export interface EditionSummary {
  editionId: string;
  workId: string;
  label: string; // e.g. "原版" or translator/language
  sources: SourceRecord[];
}

export interface WorkSummary {
  workId: string;
  title: string;
  author: string;
  status: WorkStatus;
  editions: EditionSummary[];
  lastReadSourceId?: string | null;
  lastReadAt?: string | null;
  seriesId?: string | null;
  seriesName?: string | null;
  volumeNumber?: string | null;
  seriesTags?: string[];
  volumeTags?: string[];
  coverDataUrl?: string | null;
  coverUrl?: string | null;
  coverSha256?: string | null;
}

export interface WorkDetailsInput {
  workId: string;
  title: string;
  author: string;
  seriesName: string;
  volumeNumber: string;
  status?: WorkStatus;
}

export interface SiteProfileSummary {
  id: string;
  name: string;
  hosts: string[];
  rawJson: string;
}

export interface Stage1CheckRecord {
  platform: string; // "windows" | "macos" | "linux" | "android"
  providerId: string; // "bilinovel" | "kindle-jp"
  capability: Stage1Capability;
  status: CheckStatus;
  notes: string;
  observedAt: string;
}

export interface DebugFeedbackRecord {
  id: string;
  text: string;
  createdAt: string;
  updatedAt: string;
  deletedAt?: string | null;
}

export interface BootstrapState {
  appVersion: string;
  platform: string;
  arch: string;
  portable: boolean;
  dataDir: string;
  works: WorkSummary[];
  profiles: SiteProfileSummary[];
  spreadAcceptances: ProviderSpreadAcceptance[];
  stage1Checks: Stage1CheckRecord[];
  debugFeedback?: DebugFeedbackRecord[];
  settings: ReaderSettings;
}

export type ProviderObservationStatus = "ready" | "unmatchedUrl" | "missingFields" | "authRequired" | "positionUnavailable";

export interface ProfileValidationResult {
  valid: boolean;
  errors: string[];
  warnings: string[];
  profileId: string | null;
  name: string | null;
  hosts: string[];
  pageIds: string[];
}

export interface ExportedSiteProfile {
  profileId: string;
  name: string;
  version: number;
  rawJson: string;
  history: { version: number; savedAt: string }[];
}

export interface ProviderSpreadAcceptance {
  providerId: string;
  platform: string;
  mode: SpreadMode;
  accepted: boolean;
  updatedAt: string;
}

export interface ProbeResult {
  status: ProviderObservationStatus;
  missingFields: string[];
  diagnosticMessage?: string | null;
  canPersistPosition: boolean;
  locationTotal?: number | null;
  progressPercent?: number | null;
  url: string;
  pageTitle: string;
  matchedPageId?: string | null; // e.g. "detail" | "catalog" | "chapter"
  restrictedMessage?: string | null;
  identityKey?: string | null;
  workIdFromSite?: string | null;
  title?: string | null;
  author?: string | null;
  position: SourcePosition;
}

export type SourceRelation = "separate" | "same-edition" | "translation";

export interface UpsertSourceInput {
  sourceId?: string | null;
  targetWorkId?: string | null;
  relation?: SourceRelation;
  providerId: string;
  identityKey: string;
  title: string;
  author: string;
  url: string;
  language?: string | null;
  seriesName?: string | null;
  volumeNumber?: string | null;
  coverDataUrl?: string | null;
  fileHash?: string | null;
  fileSize?: number | null;
  editionLabel?: string | null;
  detectedDirection?: ReadingDirection | null;
  directionPref?: ReadingDirection;
  pageTurnDirection?: PageTurnDirection;
  position?: SourcePosition | null;
}

export type LocalFormat = "epub" | "pdf" | "txt";
export type IdentifierQuality = "isbn" | "publisher-id" | "pdf-id" | "manual" | "none";
export type CandidateMatchKind = "exact-source-hash" | "exact-identity-key" | "same-title-author";

export interface LocalFileInspection {
  format: LocalFormat;
  providerId: string;
  filePath: string;
  fileName: string;
  fileHash: string;
  fileSize: number;
  title?: string | null;
  author?: string | null;
  language?: string | null;
  seriesName?: string | null;
  volumeNumber?: string | null;
  coverDataUrl?: string | null;
  editionLabel?: string | null;
  identityKey?: string | null;
  identifierQuality: IdentifierQuality;
  rawIdentifiers: string[];
  detectedDirection?: ReadingDirection | null;
  metadataIncomplete: boolean;
  encoding?: string | null;
  pageCount?: number | null;
  chapterCount?: number | null;
  totalChars?: number | null;
}

export interface CandidateMatch {
  kind: CandidateMatchKind;
  workId: string;
  workTitle: string;
  workAuthor: string;
  editionId?: string | null;
  editionLabel?: string | null;
  sourceId?: string | null;
  sourceProviderId?: string | null;
  sourceUrl?: string | null;
  contentChanged: boolean;
  reason: string;
}

export interface LocalInspectionResponse {
  inspection: LocalFileInspection;
  candidates: CandidateMatch[];
}

export interface EpubSpineItem {
  index: number;
  idref: string;
  href: string;
  title: string;
  charCount: number;
  isImageOnly: boolean;
  spreadProperty?: string | null;
}

export interface EpubTocItem {
  title: string;
  href: string;
  spineIndex?: number | null;
  level: number;
}

export interface EpubManifestPayload {
  title: string;
  author: string;
  detectedDirection?: ReadingDirection | null;
  spine: EpubSpineItem[];
  toc: EpubTocItem[];
  totalChars: number;
}

export interface EpubChapterPayload {
  spineIndex: number;
  href: string;
  title: string;
  html: string;
  detectedDirection?: ReadingDirection | null;
  plainTextLen: number;
  isImageOnly: boolean;
  spreadProperty?: string | null;
  charCount: number;
}

export interface TxtParagraph {
  index: number;
  charStart: number;
  text: string;
}

export interface TxtSectionPayload {
  index: number;
  title: string;
  charStart: number;
  charEnd: number;
  paragraphs: TxtParagraph[];
}

export interface TxtDocumentPayload {
  encoding: string;
  totalChars: number;
  sections: TxtSectionPayload[];
}

export interface RecoveryPreview {
  confirmationRequired: boolean;
  mismatchReason?: string | null;
  candidateHash?: string | null;
  sourceRevision?: string | null;
}

export interface RecoveryConfirmation {
  confirmChanged?: boolean;
  expectedCandidateHash?: string | null;
  expectedSourceRevision?: string | null;
}

export interface LocalBookOpenResult extends RecoveryPreview {
  source: SourceRecord;
  confirmationRequired: boolean;
  mismatchReason?: string | null;
  work: WorkSummary;
  format: LocalFormat;
  fileMissing: boolean;
  contentChanged: boolean;
  previousHash?: string | null;
  currentHash?: string | null;
  epub?: EpubManifestPayload | null;
  txt?: TxtDocumentPayload | null;
  pdfPageCount?: number | null;
  detectedDirection?: ReadingDirection | null;
}

export interface RestoreOutcome {
  restored: boolean;
  verifiedSnippet?: boolean;
  kindleLocation?: string | null;
  method: "chapter-only" | "first-line-dom" | "kindle-goto" | "url-only" | "manual-prompt";
  targetUrl: string;
  detail: string;
}

export interface OpenExternalReaderResult {
  activeUrl: string;
}

export interface ExternalReaderNavigatedPayload {
  phase?: "started" | "finished" | "title";
  url: string;
  pageTitle?: string | null;
}

export type DavPreset = "nextcloud" | "custom";
export type DavAccountPurpose = "books" | "sync";

interface DavAccountFields {
  accountId: string;
  name: string;
  preset: DavPreset;
  baseUrl: string;
  bookRootHref: string;
  syncHref: string;
  username: string;
}

export interface SaveDavAccountInput extends DavAccountFields {
  purpose?: DavAccountPurpose;
  secret?: string;
  clearSecret?: boolean;
}

export interface DavAccountPublic extends DavAccountFields {
  purpose: DavAccountPurpose;
  hasCredential: boolean;
  updatedAt: string;
}

export interface DavConnectionStatus {
  status: number;
}

export interface DavBinding {
  accountId: string;
  href: string;
}

export interface DavDirectoryEntry {
  href: string;
  displayName: string;
  isCollection: boolean;
  contentLength: number | null;
  etag: string | null;
  contentType: string | null;
  lastModified: string | null;
  cached: boolean;
  stale: boolean;
  cachedAt: string | null;
  localSha256: string | null;
}

export interface DavDirectoryListing extends DavBinding {
  entries: DavDirectoryEntry[];
  cachedAt?: string | null;
  fromCache?: boolean;
  collectionGeneration?: number;
}

export interface DavBatchImportEntry {
  href: string;
  displayName: string;
  contentLength: number | null;
  etag?: string | null;
}

export interface DavBatchImportResponse {
  scannedCount: number;
  importedCount: number;
  skippedCount: number;
  failed: Array<{ href: string; error: string }>;
  works: WorkSummary[];
}

export interface CacheWebDavBookInput extends DavBinding, RecoveryConfirmation {
  requestId: string;
  sourceId?: string | null;
  expectedEtag?: string | null;
  expectedSize?: number | null;
  expectedSha256?: string | null;
  forceRefresh?: boolean;
  fromCachedListing?: boolean;
}

export interface CachedBookEntry extends DavBinding {
  etag: string | null;
  sha256: string;
  size: number;
  path: string;
  cachedAt: string;
  lastVerifiedAt: string | null;
  lastAccessedAt?: string | null;
  stale: boolean;
}

export interface BookCacheStatus {
  totalBytes: number;
  blobCount: number;
  entryCount: number;
  maxBytes: number | null;
}

export interface BookCachePruneReport {
  removedEntries: number;
  removedBlobs: number;
  freedBytes: number;
  affectedSourceIds: string[];
  exceedsLimit: boolean;
  status: BookCacheStatus;
}

export interface BookCacheMutationResponse {
  report: BookCachePruneReport;
  works: WorkSummary[];
}

export interface CacheWebDavBookResponse extends LocalInspectionResponse, RecoveryPreview {
  resolvedSourceId?: string;
  cached: { entry: CachedBookEntry; refreshError: string | null };
  works?: WorkSummary[];
  contentChanged: boolean;
  cachePrune?: BookCachePruneReport | null;
}

export interface BookCacheProgress extends DavBinding {
  requestId: string;
  receivedBytes: number;
  totalBytes: number | null;
  state: "queued" | "downloading" | "verifying" | "ready" | "stale" | "error";
}

export type ConflictChoice = "local" | "remote";

export interface SyncConflictRecord {
  conflictId: string;
  targetId: string;
  entityKey: string;
  entityKind: string;
  field: string;
  label: string;
  base: unknown;
  local: unknown;
  remote: unknown;
  revision: string;
  createdAt: string;
}

export interface SyncStateSummary {
  pendingChangesCount: number;
  offline: boolean;
  lastSyncedAt: string | null;
  lastRevision: string | null;
  conflicts: SyncConflictRecord[];
  schemaVersion?: number;
  baselineSchemaVersion?: number | null;
  needsV2Migration?: boolean;
  lastBackupPath?: string | null;
}

export interface SyncNowInput {
  targetId: string;
  backend: "webdav" | "directory";
  accountId?: string | null;
  directoryPath?: string | null;
}

export interface SyncOutcome {
  status: string;
  conflicts: SyncConflictRecord[];
  revision: string | null;
}

export interface DevSidecarSyncSummary {
  remotePath: string;
  revision: string | null;
  syncedAt: string;
  uploaded: boolean;
}

export interface SyncNowResponse {
  outcome: SyncOutcome;
  state: SyncStateSummary;
  works: WorkSummary[];
  settings: ReaderSettings;
  stage1Checks?: Stage1CheckRecord[];
  spreadAcceptances?: ProviderSpreadAcceptance[];
  debugFeedback?: DebugFeedbackRecord[];
  manualChecksSync?: DevSidecarSyncSummary;
  feedbackSync?: DevSidecarSyncSummary;
}

export interface UpgradeMigrationOutcome {
  outcome: SyncOutcome;
  backupPath?: string | null;
  backupSha256?: string | null;
  migratedFromVersion?: number | null;
  schemaVersion: number;
}

export interface UpgradeSyncSchemaResponse {
  migration: UpgradeMigrationOutcome;
  state: SyncStateSummary;
  works: WorkSummary[];
  settings: ReaderSettings;
}

export interface SyncManualChecksInput {
  backend: "webdav" | "directory";
  accountId?: string | null;
  directoryPath?: string | null;
}

export interface ManualChecksSyncOutcome {
  remotePath: string;
  revision: string | null;
  syncedAt: string;
  uploaded: boolean;
  stage1Checks: Stage1CheckRecord[];
  spreadAcceptances: ProviderSpreadAcceptance[];
}

export interface DebugFeedbackSyncOutcome {
  remotePath: string;
  revision: string | null;
  syncedAt: string;
  uploaded: boolean;
  items: DebugFeedbackRecord[];
}

export interface ResolveConflictResponse {
  state: SyncStateSummary;
  works: WorkSummary[];
  settings: ReaderSettings;
  refreshed: boolean;
}

export type UpdateCheckStatus =
  | "updateAvailable"
  | "upToDate"
  | "noRelease"
  | "offline"
  | "rateLimited";

export interface ReleaseAssetMatch {
  name: string;
  downloadUrl: string;
  size: number;
}

export interface UpdateCheckResult {
  status: UpdateCheckStatus;
  currentVersion: string;
  latestVersion?: string | null;
  releaseName?: string | null;
  releaseUrl: string;
  publishedAt?: string | null;
  notes?: string | null;
  matchedAsset?: ReleaseAssetMatch | null;
  checkedAt: string;
  fromCache: boolean;
}

export const STAGE1_PLATFORMS = ["windows", "macos", "linux", "android"] as const;
export const STAGE1_PROVIDERS = ["bilinovel", "kindle-jp"] as const;
export const STAGE1_CAPABILITIES: readonly Stage1Capability[] = [
  "login",
  "session_persist",
  "open_book",
  "extract_metadata",
  "read_position",
  "restore_position",
];
export const CHECK_STATUSES: readonly CheckStatus[] = ["untested", "pass", "partial", "fail"];
export const WORK_STATUSES: readonly WorkStatus[] = ["unread", "reading", "read"];
