# Book Cache Clearing & LRU Capacity Limit — Design

- **Date:** 2026-12-15
- **Scope:** WebDAV downloaded book cache (`reader-core::cache`, `BackendAdapter`, `WebDavScreen`, `appStore`)
- **Status:** Approved (updated with oversized single-file user warning)

---

## 1. Intent & Why

Downloaded WebDAV books accumulate indefinitely inside `<data_dir>/cache/books/{sha256}.{ext}` with no way for the user to inspect total disk usage, manually clear cached books, or cap storage growth. On mobile devices (Android) and portable desktop installs, large illustrated EPUBs and PDFs can quickly consume gigabytes.

Users need:
1. **Manual cache clearing** — clear all downloaded cached books in one action, or clear an individual cached book.
2. **Configurable maximum cache capacity with automatic LRU fade-out** — set a device-local storage cap (or leave unlimited) so downloading a new book or lowering the cap automatically evicts the least-recently-used cached book blobs first.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Track recency (`last_accessed_at`) on WebDAV cached books, refreshed on download, cache hit, and local book open (`open_local_book`).
- Expose cache usage summary (total unique blob bytes, cached file count, configured max capacity, and per-entry metadata).
- Support clearing a **single cached entry** (`(accountId, href)`) and clearing **all cached books**.
- Support a **device-local** maximum cache capacity setting (`app_settings` key `book_cache_max_bytes`, default unlimited) that automatically evicts the oldest (LRU) blobs whenever:
  - a new or updated WebDAV book finishes caching, or
  - the user sets/lowers the capacity limit.
- Preserve all shelf works, editions, covers, reading positions, and WebDAV bindings when cached files are cleared or evicted; mark affected shelf sources `content_missing = 1` without triggering spurious sync diffs.
- Seamlessly auto re-download an evicted/cleared WebDAV-bound book when the user re-opens it from Library while online (falling back to `MissingContentDialog` when offline or when remote content hash changed).
- Maintain full mock/web parity (`src/mock-stage3.ts` / `src/mock.ts`) and offline Rust/frontend builds.

### Non-Goals
- **Local imported files (`imported-books/`)** are never touched by cache clearing or eviction — they have no remote WebDAV source to re-download from.
- **Cross-device syncing of the cache limit** — storage constraints differ sharply between phones and desktops, so `book_cache_max_bytes` stays device-local (excluded from `ReaderSettings` sync v2).
- **WebDAV directory listing cache (`dav_dir_cache`) and cover thumbnails (`covers/`)** — tiny metadata/thumbnails remain outside the book blob cache cap.
- **Dedicated Settings tab** — cache controls live inside `WebDavScreen` where WebDAV book downloads already happen.

### Anti-Goals
- Never delete a shared content-addressed `{sha256}.{ext}` blob while another non-evicted `book_cache` entry still references it.
- Never self-evict the book that was just downloaded (even if a single book exceeds `max_cache_bytes` — evict all other older blobs, keep the newly downloaded book readable, and explicitly warn the user).
- Never delete a blob belonging to an actively open book in `LocalReaderScreen`.
- Never double-count shared `{sha256}.{ext}` blobs in total disk usage calculations.
- Never fail silently or leave stale in-memory `EpubRuntimeCache` entries pointing at deleted files.

---

## 3. Constraints

- **Offline build compatibility:** No new Rust crates or npm packages (`cargo test --offline`, `npm run ci:check` must pass).
- **Safe SQLite migration:** Idempotent `ensure_column` on `book_cache` for `last_accessed_at` with backfill `COALESCE(last_verified_at, cached_at)`.
- **Sync isolation:** Marking `sources.content_missing = 1` on eviction/clear must not mutate synced columns (`updated_at`, `file_hash`, `dav_href`, `position`). `sync/projection.rs` already treats `content_missing` as device-local.
- **Android & Windows filesystem safety:** Tolerate `ErrorKind::NotFound` on blob unlink; avoid removing `.tmp/` or active `.part` files.
- **Mobile layout & theme invariants:** Respect existing `scripts/check-android-reader-invariants.mjs` and `theme-tokens` WCAG contrast checks (no horizontal overflow on 411px mobile screens).

---

## 4. Approaches Considered

### Approach A (Selected): Blob-Grouped LRU Eviction (`book_cache.last_accessed_at`)
- Add `last_accessed_at TEXT` to `book_cache`, updated on cache write, cache hit, and `open_local_book` (matched by cached blob `relative_path`).
- Group eviction candidates by unique `relative_path` (disk blob), computing each blob's recency as `MAX(COALESCE(last_accessed_at, cached_at))` across all `book_cache` rows pointing to it.
- When total unique blob bytes exceed `max_cache_bytes`, evict the oldest non-pinned blobs one by one (deleting all `book_cache` rows for that blob, unlinking the file, and marking matching `sources` as `content_missing = 1`) until `total_bytes <= max_cache_bytes` or only pinned blobs remain.
- **Tradeoff:** Adds one column migration and a tiny `UPDATE` on `open_local_book`, in exchange for never evicting a book the user is actively reading just because it was downloaded earlier, and guaranteeing every eviction actually frees disk bytes even with deduplicated blobs.

### Approach B (Rejected): FIFO Eviction by Existing `cached_at`
- Evict strictly by `cached_at ASC` without adding `last_accessed_at`.
- **Why rejected:** Long-running novels or slow-read books downloaded weeks ago would be evicted ahead of freshly downloaded books the user already finished. User explicitly selected LRU (Option 1).

---

## 5. Detailed Design

### 5.1 Storage Schema & Settings (`reader-core`)

1. **`book_cache` column (`src-tauri/crates/reader-core/src/store/stage3.rs`)**:
   - `ensure_column(&tx, "book_cache", "last_accessed_at", "TEXT")?;`
   - One-time backfill in migration:
     `UPDATE book_cache SET last_accessed_at = COALESCE(last_verified_at, cached_at) WHERE last_accessed_at IS NULL;`
   - Add `pub last_accessed_at: Option<String>` to `CachedBookEntry` (`#[serde(default)]`).
2. **Device-local capacity setting (`app_settings`)**:
   - Key: `book_cache_max_bytes`
   - Value: `""` / absent = unlimited (`None`); positive integer string (`u64`) = byte cap (`Some(bytes)`).
   - Helpers on `ReaderStore`:
     - `pub fn book_cache_max_bytes(&self) -> Result<Option<u64>, CoreError>`
     - `pub fn set_book_cache_max_bytes(&self, max_bytes: Option<u64>) -> Result<Option<u64>, CoreError>` (treats `Some(0)` as `None` / unlimited).

### 5.2 `BookCache` Operations (`src-tauri/crates/reader-core/src/cache.rs`)

Add structured response types:
```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCacheStatus {
    pub total_bytes: u64,
    pub blob_count: usize,
    pub entry_count: usize,
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookCachePruneReport {
    pub removed_entries: usize,
    pub removed_blobs: usize,
    pub freed_bytes: u64,
    pub affected_source_ids: Vec<String>,
    pub exceeds_limit: bool,
    pub status: BookCacheStatus,
}
```

Core methods on `BookCache`:
1. **`status(&self, store: &ReaderStore) -> Result<BookCacheStatus, CoreError>`**:
   - Reads `book_cache` rows whose `valid_blob_path` passes and whose file exists on disk (using actual `metadata.len()`).
   - Deduplicates by `relative_path` for `total_bytes` and `blob_count`; counts valid rows as `entry_count`; reads `max_bytes` from `store.book_cache_max_bytes()`.
2. **`touch_accessed(&self, store: &ReaderStore, account_id: &str, href: &str)`** & **`touch_accessed_by_path(&self, store: &ReaderStore, file_path: &Path)`**:
   - Updates `book_cache.last_accessed_at = now_utc_iso()`.
   - Called on cache hit & download commit inside `ensure_cached_with_size_hint`, and inside `open_local_book_inner` when the opened local file resides inside `cache.root()`.
3. **`clear_entry(&self, store: &ReaderStore, account_id: &str, href: &str, protected_paths: &[PathBuf]) -> Result<BookCachePruneReport, CoreError>`**:
   - Inside an `Immediate` SQLite transaction:
     - Looks up `relative_path` and `size` for `(account_id, href)`.
     - Rejects with `CoreError::PreconditionFailed` (or skips) if that blob is in `protected_paths` (currently open in reader).
     - Deletes `(account_id, href)` from `book_cache`.
     - Checks if any other `book_cache` row still references `relative_path`.
     - If zero remaining references: marks matching `sources` (`url` equals `<cache_root>/<relative_path>`) with `content_missing = 1` (without touching `updated_at`), commits transaction, then removes the blob file from disk (ignoring `NotFound`).
   - Returns `BookCachePruneReport` including `affected_source_ids` so `BackendAdapter` can call `invalidate_epub_cache` for each affected source.
4. **`clear_all(&self, store: &ReaderStore, protected_paths: &[PathBuf]) -> Result<BookCachePruneReport, CoreError>`**:
   - Inside an `Immediate` SQLite transaction:
     - Identifies all non-protected `book_cache` rows and non-protected blob files inside `cache.root()` (never touching `.tmp/`).
     - Deletes non-protected `book_cache` rows.
     - Marks every `sources` row whose `url` points to a removed blob path inside `cache.root()` as `content_missing = 1`.
     - Commits transaction, then unlinks the removed blob files (plus any orphan `.epub`/`.pdf`/`.txt` blobs in `cache.root()` not referenced by remaining `book_cache` rows or any non-missing `sources.url`).
5. **`enforce_capacity(&self, store: &ReaderStore, pinned_paths: &[PathBuf]) -> Result<BookCachePruneReport, CoreError>`**:
   - Reads `max_bytes = store.book_cache_max_bytes()?`. If `None`, returns a zero-removal report with current status.
   - First prunes orphan `.epub`/`.pdf`/`.txt` blobs inside `cache.root()` not referenced by `book_cache` or any non-missing `sources.url`.
   - Computes unique blobs from `book_cache` with:
     - `effective_last_accessed = MAX(COALESCE(last_accessed_at, cached_at))`
     - `earliest_cached = MIN(cached_at)`
     - `disk_bytes` (file size on disk, fallback `size`)
   - Sums `total_bytes` across all tracked blobs. While `total_bytes > max_bytes`:
     - Picks the next non-pinned blob ordered by `(effective_last_accessed ASC, earliest_cached ASC, relative_path ASC)`.
     - If no non-pinned blob remains, stops (single oversized pinned book is kept intact, and `exceeds_limit` is set to `true` when `status.total_bytes > max_bytes`).
     - Deletes all `book_cache` rows referencing that `relative_path`, marks matching `sources` as `content_missing = 1`, commits, unlinks blob, decrements `total_bytes`.
   - Returns `BookCachePruneReport` with `affected_source_ids` and `exceeds_limit = max_bytes.is_some_and(|cap| status.total_bytes > cap)`.

### 5.3 Backend Integration & Auto-Triggers (`src-tauri/src/backend_adapter/`)

1. **New Tauri commands** (registered in `src-tauri/src/lib.rs`, implemented in `src-tauri/src/backend_adapter/stage3.rs`):
   - `get_book_cache_status() -> BookCacheStatus`
   - `set_book_cache_limit(max_bytes: Option<u64>, active_source_id: Option<String>) -> BookCacheMutationResponse`
   - `clear_book_cache_entry(account_id: String, href: String, active_source_id: Option<String>) -> BookCacheMutationResponse`
   - `clear_all_book_cache(active_source_id: Option<String>) -> BookCacheMutationResponse`
   - Where `BookCacheMutationResponse` returns `{ report: BookCachePruneReport, works: Vec<WorkSummary> }` so the frontend immediately refreshes both cache usage stats and Library `contentMissing` badges without an extra roundtrip.
2. **Post-download auto-eviction (`cache_webdav_book`)**:
   - After `ensure_cached_with_size_hint` succeeds and inspection completes, calls `cache.enforce_capacity(&store, &[cached.entry.path.clone()])`.
   - Invalidates `EpubRuntimeCache` for every `source_id` in `report.affected_source_ids`.
   - When eviction affected any shelf source, ensures `CacheWebDavBookResponse.works` is populated so the frontend store updates evicted books' `contentMissing` state immediately!
   - Also includes optional `cache_prune: Option<BookCachePruneReport>` (containing `status`, `removed_blobs`, `freed_bytes`, `exceeds_limit`) on `CacheWebDavBookResponse` so `WebDavScreen` and `appStore` update usage, show eviction notices, and warn the user whenever a downloaded single book exceeds `max_bytes` (`exceeds_limit == true`).
3. **LRU touch on book open (`open_local_book_inner`)**:
   - After confirming the local file exists and opening it, calls `book_cache.touch_accessed_by_path(&store, path)` (best-effort, non-fatal if file is outside `cache/books/`).

### 5.4 Seamless Re-Open of Evicted WebDAV Books (`src/state/appStore.ts`)

In `openLocalReaderForSource`:
- Relax the auto-download condition from:
  `targetSource.metadataPlaceholder && targetSource.davAccountId && targetSource.davHref`
  to:
  `Boolean(targetSource.davAccountId && targetSource.davHref) && !state.syncState?.offline`
- Pass `forceRefresh: Boolean(targetSource.metadataPlaceholder)` (so evicted books download cleanly without bypassing validators unnecessarily; `recover_source` verifies SHA-256 against `source.fileHash` and opens directly into `LocalReaderScreen` at the saved position if unchanged, or falls back to `MissingContentDialog` with confirmation preview if remote content changed or download fails).

### 5.5 UI Design (`src/screens/WebDavScreen.tsx`)

Add a compact **本機書檔快取** panel in `WebDavScreen` (between `書庫帳戶設定` and `遠端書檔`):

```text
+-----------------------------------------------------------------------+
| 本機書檔快取                                      已使用 142.5 MB / 512 MB |
| 目前快取 6 本（6 個檔案），超過上限時會自動清除最耐未閱讀嘅書檔。            |
|                                                                       |
| [容量上限:  512 MB v ]   [自訂 MB (選自訂時顯示)]  [套用上限]          |
| [清除全部快取]  (兩步確認：再次點擊「確認清除全部」/「取消」)               |
+-----------------------------------------------------------------------+
```

- **Capacity presets** *(builder call — confirm or adjust)*:
  `不限` (`null`), `256 MB`, `512 MB`, `1 GB`, `2 GB`, `5 GB`, `自訂 (MB)` (minimum `10 MB` in UI input).
- **Clear All**: two-step inline confirmation (`清除全部快取` → `確認清除全部` + `取消`) — avoids native `confirm()` blocking issues on Android WebView while preventing accidental taps.
- **Per-book clear**: on each cached file row in `遠端書檔` (where `entry.cached` is true), add a quiet `清除快取` button right next to `更新快取`. Clicking it calls `clearBookCacheEntry(accountId, entry.href)`, updates the row's `cached`/`stale` badge immediately, refreshes `cacheStatus` and `works`, and shows a status message.
- **Oversized single book warning:**
  - When a downloaded book exceeds `max_bytes` (`cachePrune.exceedsLimit === true` or `entry.size > maxBytes`), keep the book readable after evicting all other older blobs, and display an explicit warning:
    - On `WebDavScreen`: warning banner/alert showing the file size vs configured limit (e.g. `此書檔大小（620.0 MB）超過快取上限（512 MB），已保留此書並清除其他舊快取。`).
    - When auto-downloading from Library into `LocalReaderScreen`: set app notice and push a `warn` reader reminder (`此書檔超過快取上限，已暫時保留`).
    - In the `本機書檔快取` panel: whenever `maxBytes != null && totalBytes > maxBytes`, show a persistent warning status line.
- **Usage feedback**: after any download, eviction, limit change, or clear, refresh `cacheStatus` and update `entries()` cached flags accordingly.

---

## 6. Verification Plan

1. **Rust `reader-core` tests (`src-tauri/crates/reader-core/tests/stage3_cache.rs`)**:
   - Migration adds `last_accessed_at` and backfills from `last_verified_at` / `cached_at`.
   - `book_cache_max_bytes` round-trip (`None` / `Some(0)` -> `None` / `Some(N)`).
   - LRU eviction order: download A, B, C; touch A (`touch_accessed_by_path`); set cap -> B is evicted before A, and newly downloaded pinned blob is never self-evicted even when larger than cap.
   - Shared-blob safety: two WebDAV entries pointing to identical SHA-256 count once in `total_bytes`; clearing one entry keeps the disk blob; clearing the second deletes the blob and marks linked `sources.content_missing = 1` without bumping `sources.updated_at`.
   - `clear_all` deletes all `book_cache` rows & blobs, preserves `imported-books/` files, marks cache-backed sources `content_missing = 1`, and skips protected paths.
2. **Frontend tests (`src/__tests__/stage3-sync.test.ts`)**:
   - Mock IPC parity for `getBookCacheStatus`, `setBookCacheLimit`, `clearBookCacheEntry`, `clearAllBookCache`.
   - LRU auto-eviction and single/all clear behavior in `mock-stage3.ts`.
   - Re-opening an evicted WebDAV source auto re-downloads when online.
   - Source-level UI presence checks for cache management panel & per-entry clear button in `WebDavScreen.tsx`.
3. **Full repo checks**:
   - `npm run ci:check` (`oxlint`, `check-solid2-config`, `check-android-reader-invariants`, `check-release-version`, `tsc --noEmit`, frontend tests, `vite build`, `check-dev-checks-gate`, Rust `reader-core` tests).
   - `cargo check --manifest-path src-tauri/Cargo.toml --all-targets --offline`.

---

## 7. Builder Calls Made (Confirm or Override)

- **Default capacity:** Unlimited (`null`) until user configures a cap.
- **UI presets:** `不限` / `256 MB` / `512 MB` / `1 GB` / `2 GB` / `5 GB` / `自訂 (MB, >= 10)`.
- **Clear All UX:** Inline two-step confirmation button (no native `window.confirm` popup).
- **Oversized single book:** Never self-evicted; older blobs are evicted first, the just-downloaded book stays readable, and the user is explicitly warned (both on `WebDavScreen` and via notice/reader reminder on Library auto-download).
- **Re-opening evicted books:** Automatically re-downloads from WebDAV when online; falls back to `MissingContentDialog` when offline or on hash mismatch.
