# Book Cache Clearing & LRU Capacity Limit Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add manual single-book/all-book cache clearing, a device-local maximum cache capacity setting with automatic blob-grouped LRU eviction, explicit user warnings when a single cached book exceeds the capacity limit, and seamless online re-download when re-opening evicted WebDAV books.

**Architecture:** Extend `reader-core`'s SQLite `book_cache` table with `last_accessed_at` and device-local `app_settings` key `book_cache_max_bytes`, implementing blob-grouped LRU eviction, refcount-safe deletion, and `sources.content_missing = 1` updates inside `BookCache`. Expose 4 Tauri commands in `backend_adapter/stage3.rs` (registered in both `dev_checks` and non-`dev_checks` handlers), wire post-download eviction + open-book LRU touch + `EpubRuntimeCache` invalidation, and surface cache stats, capacity controls, clear actions, and oversize warnings in `WebDavScreen.tsx` and `appStore.ts` with full mock parity.

**Tech Stack:** Rust (`reader-core`, `rusqlite`, Tauri 2), TypeScript, Solid 2.0 (`WebDavScreen.tsx`, `appStore.ts`), Node built-in test runner (`node:test`), `oxlint`, `vite`.

**Spec:** [2026-12-15-book-cache-management-design.md](../specs/2026-12-15-book-cache-management-design.md)

## Global Constraints

- Offline build compatibility: zero new crates in `Cargo.toml` and zero new npm packages (`cargo test --offline`, `cargo check --all-targets --offline`, `npm run ci:check` must pass).
- Never touch `imported-books/` local imports, `covers/` thumbnails, or `dav_dir_cache` rows.
- Device-local capacity setting: `book_cache_max_bytes` stays in `app_settings` and is NOT added to synced `ReaderSettings`.
- Sync isolation: marking `sources.content_missing = 1` during cache clear/eviction must NOT modify `sources.updated_at`, `file_hash`, `dav_href`, or `source_positions`.
- Shared-blob safety: deduplicated `{sha256}.{ext}` files are counted once in `total_bytes`, never deleted while another `book_cache` row references them, and grouped by `relative_path` with `MAX(COALESCE(last_accessed_at, cached_at))` for LRU ordering.
- Oversized single book protection: never self-evict a newly downloaded pinned blob or protected active-reader blob; evict all other older blobs first, set `exceeds_limit = true`, and warn the user explicitly.
- Preserve existing Android layout invariants (`scripts/check-android-reader-invariants.mjs`) and theme token contrast rules (`src/__tests__/theme-tokens.test.ts`).

## Review Focus

1. **Duplicate/shared SHA-256 blob across two WebDAV entries (or accounts):** Total cache size counts the physical blob once; clearing one entry keeps the file on disk and keeps the other entry readable; LRU eviction does not evict a blob while any alias pointing to it was recently accessed. (Pinned in Task 1)
2. **Single downloaded file larger than `max_bytes`:** Evicts all older non-pinned blobs, retains the newly downloaded book intact and readable, sets `exceeds_limit: true`, and surfaces a clear user warning both on `WebDavScreen` and via notice/reader reminder on Library auto-download. (Pinned in Task 1, Task 3, Task 4)
3. **Sync non-pollution when cache is cleared or evicted:** Clearing or auto-evicting cached books flips `sources.content_missing = 1` without bumping `sources.updated_at` or creating pending sync changes, while keeping `dav_account_id`, `dav_href`, `file_hash`, and reading position intact. (Pinned in Task 1)
4. **Clearing or lowering cap while a book is actively open or already missing on disk:** Protected active-book blob is skipped (never unlinked out from under `LocalReaderScreen`), `ErrorKind::NotFound` on already-removed blobs is handled gracefully, and `EpubRuntimeCache` is invalidated for every evicted/cleared source. (Pinned in Task 1, Task 2)
5. **Re-opening an evicted WebDAV book when offline vs online vs remote hash changed:** Online unchanged book auto re-downloads and opens at saved position without confirmation; offline skips wasted error loop and opens `MissingContentDialog`; remote hash mismatch surfaces `MissingContentDialog` with confirmation preview. (Pinned in Task 3)

---

### Task 1: Rust `reader-core` Schema, Settings & Blob-Grouped LRU `BookCache`

**Files:**
- Modify: `src-tauri/crates/reader-core/src/store/stage3.rs`
- Modify: `src-tauri/crates/reader-core/src/cache.rs`
- Modify: `src-tauri/crates/reader-core/src/lib.rs`
- Test: `src-tauri/crates/reader-core/tests/stage3_cache.rs`

**Interfaces:**
- Consumes: `ReaderStore::{get_app_setting, set_app_setting}`, `now_utc_iso()`, `safe_relative()`.
- Produces:
  - `ReaderStore::book_cache_max_bytes(&self) -> Result<Option<u64>, CoreError>`
  - `ReaderStore::set_book_cache_max_bytes(&self, max_bytes: Option<u64>) -> Result<Option<u64>, CoreError>`
  - `CachedBookEntry.last_accessed_at: Option<String>`
  - `BookCacheStatus { total_bytes: u64, blob_count: usize, entry_count: usize, max_bytes: Option<u64> }`
  - `BookCachePruneReport { removed_entries: usize, removed_blobs: usize, freed_bytes: u64, affected_source_ids: Vec<String>, exceeds_limit: bool, status: BookCacheStatus }`
  - `BookCache::root(&self) -> &Path`
  - `BookCache::status(&self, store: &ReaderStore) -> Result<BookCacheStatus, CoreError>`
  - `BookCache::touch_accessed(&self, store: &ReaderStore, account_id: &str, href: &str) -> Result<(), CoreError>`
  - `BookCache::touch_accessed_by_path(&self, store: &ReaderStore, file_path: &Path) -> Result<bool, CoreError>`
  - `BookCache::clear_entry(&self, store: &ReaderStore, account_id: &str, href: &str, protected_paths: &[PathBuf]) -> Result<BookCachePruneReport, CoreError>`
  - `BookCache::clear_all(&self, store: &ReaderStore, protected_paths: &[PathBuf]) -> Result<BookCachePruneReport, CoreError>`
  - `BookCache::enforce_capacity(&self, store: &ReaderStore, pinned_paths: &[PathBuf]) -> Result<BookCachePruneReport, CoreError>`

- [ ] **Step 1: Write failing Rust tests in `src-tauri/crates/reader-core/tests/stage3_cache.rs`**

Add tests covering:
- `book_cache_max_bytes_setting_round_trip`: defaults to `None`, `Some(0)` normalizes to `None`, `Some(512 * 1024 * 1024)` persists and clears back to `None`.
- `book_cache_lru_eviction_and_oversized_pinned_warning`: caches A, B, C; touches A via `touch_accessed_by_path`; sets cap smaller than `A + B + C`; verifies B is evicted before A, A and C remain readable, and caching an oversized D pinned with `&[d.entry.path]` evicts A and C while keeping D readable with `report.exceeds_limit == true`.
- `book_cache_shared_blob_refcount_and_sync_isolation`: caches identical bytes under two WebDAV entries (`acct-1/a.txt`, `acct-2/copy.txt`) and links a shelf source; asserts `status.blob_count == 1`, `status.entry_count == 2`, `status.total_bytes == bytes.len()`; clears `acct-1/a.txt` and asserts blob file still exists and source stays `content_missing == false`; clears `acct-2/copy.txt` and asserts blob file is deleted, source becomes `content_missing == true`, `dav_account_id`/`dav_href`/`file_hash`/`updated_at` are unchanged, and `affected_source_ids` contains the source ID.
- `book_cache_clear_all_respects_protected_path_and_preserves_imported_books`: creates a file in `imported-books/`, caches two books, calls `clear_all` protecting book 1's path; asserts book 1 stays cached and on disk, book 2 is removed, `imported-books/` is untouched, and a second `clear_all(&[])` clears book 1 cleanly even if the blob file was already deleted externally.

- [ ] **Step 2: Run targeted tests to verify they fail**

Run: `cargo test --manifest-path src-tauri/crates/reader-core/Cargo.toml --test stage3_cache --offline`
Expected: FAIL (missing `book_cache_max_bytes`, `BookCacheStatus`, `BookCachePruneReport`, and `BookCache` methods).

- [ ] **Step 3: Add `last_accessed_at` migration & `book_cache_max_bytes` setting helpers in `src-tauri/crates/reader-core/src/store/stage3.rs`**

- In `migrate()`:
  - `ensure_column(&tx, "book_cache", "last_accessed_at", "TEXT")?;`
  - `tx.execute("UPDATE book_cache SET last_accessed_at = COALESCE(last_verified_at, cached_at) WHERE last_accessed_at IS NULL", [])?;`
- On `ReaderStore`:
  - Implement `book_cache_max_bytes(&self) -> Result<Option<u64>, CoreError>` reading `app_settings` key `book_cache_max_bytes` (returning `None` for missing, empty, or `"0"`).
  - Implement `set_book_cache_max_bytes(&self, max_bytes: Option<u64>) -> Result<Option<u64>, CoreError>` normalizing `Some(0)` -> `None`, writing `""` for `None` or decimal string for `Some(v)`.

- [ ] **Step 4: Implement `BookCache` status, LRU touch, clear, and blob-grouped capacity eviction in `src-tauri/crates/reader-core/src/cache.rs` and re-export in `lib.rs`**

- Add `#[serde(default)] pub last_accessed_at: Option<String>` to `CachedBookEntry` and include `last_accessed_at` in `SELECT` / `INSERT ... ON CONFLICT DO UPDATE` queries (updating `last_accessed_at = now` on both cache hit and write inside `ensure_cached_with_size_hint`).
- Define `BookCacheStatus` and `BookCachePruneReport` (`#[serde(rename_all = "camelCase")]`), and re-export both from `reader_core::cache` and `reader_core` root (`lib.rs`).
- Implement path-matching helper comparing `sources.url` against `<cache_root>/<relative_path>` safely (matching exact path or `parent == cache_root && file_name == relative_path`), updating `sources SET content_missing = 1 WHERE source_id = ?1` without touching `updated_at`.
- Implement `status`, `touch_accessed`, `touch_accessed_by_path`, `clear_entry`, `clear_all`, and `enforce_capacity` (including safe orphan `.epub`/`.pdf`/`.txt` blob pruning that skips `.tmp/`, pinned/protected paths, remaining `book_cache` rows, and any non-missing `sources.url`).
- For `clear_entry`: if target blob is in `protected_paths`, return `Err(CoreError::PreconditionFailed)`.
- Set `exceeds_limit = max_bytes.is_some_and(|cap| status.total_bytes > cap)` on every `BookCachePruneReport`.

- [ ] **Step 5: Run Rust `reader-core` test suite to verify pass**

Run: `cargo test --manifest-path src-tauri/crates/reader-core/Cargo.toml --offline`
Expected: PASS (all existing + 4 new `stage3_cache` tests pass).

- [ ] **Step 6: Commit Task 1**

Stage and commit `reader-core` changes with a concise commit message (`feat(cache): add LRU access tracking, clearing, and capacity eviction in reader-core`).

---

### Task 2: Tauri Backend IPC Commands, Post-Download Eviction & Open-Book LRU Touch

**Files:**
- Modify: `src-tauri/src/backend_adapter/stage3.rs`
- Modify: `src-tauri/src/backend_adapter.rs`
- Modify: `src-tauri/src/lib.rs`

**Interfaces:**
- Consumes: Task 1's `BookCache::{status, touch_accessed_by_path, clear_entry, clear_all, enforce_capacity}`, `ReaderStore::set_book_cache_max_bytes`, `BackendAdapter::invalidate_epub_cache`.
- Produces (Tauri IPC commands, camelCase args/results):
  - `get_book_cache_status() -> BookCacheStatus`
  - `set_book_cache_limit(max_bytes: Option<u64>, active_source_id: Option<String>) -> BookCacheMutationResponse`
  - `clear_book_cache_entry(account_id: String, href: String, active_source_id: Option<String>) -> BookCacheMutationResponse`
  - `clear_all_book_cache(active_source_id: Option<String>) -> BookCacheMutationResponse`
  - `BookCacheMutationResponse { report: BookCachePruneReport, works: Vec<WorkSummary> }`
  - `CacheWebDavBookResponse.cache_prune: Option<BookCachePruneReport>`

- [ ] **Step 1: Wire LRU touch in `open_local_book_inner` (`src-tauri/src/backend_adapter.rs`)**

- Pass `&adapter.book_cache` (or call `adapter.book_cache.touch_accessed_by_path(&store, Path::new(&res.source.url))` in `open_local_book` and `relink_local_source_file` whenever `!res.file_missing`), ignoring errors only if the path is not inside `cache.root()`.

- [ ] **Step 2: Add helper + 4 Tauri commands + post-download eviction in `src-tauri/src/backend_adapter/stage3.rs`**

- Add `BookCacheMutationResponse { report: BookCachePruneReport, works: Vec<WorkSummary> }`.
- Add helper `protected_paths_for_source(store: &ReaderStore, cache: &BookCache, active_source_id: Option<&str>) -> Vec<PathBuf>` resolving `sources.url` when it resides under `cache.root()`.
- Implement:
  - `get_book_cache_status`
  - `set_book_cache_limit`: persists `store.set_book_cache_max_bytes(max_bytes)`, runs `cache.enforce_capacity(&store, &protected)`, invalidates `EpubRuntimeCache` for `report.affected_source_ids`, returns `{ report, works }`.
  - `clear_book_cache_entry`: runs `cache.clear_entry(&store, &account_id, &href, &protected)`, invalidates `EpubRuntimeCache` for `report.affected_source_ids`, returns `{ report, works }`.
  - `clear_all_book_cache`: runs `cache.clear_all(&store, &protected)`, invalidates `EpubRuntimeCache` for `report.affected_source_ids`, returns `{ report, works }`.
- In `cache_webdav_book`:
  - After `ensure_cached_with_size_hint` + `inspect_local_file` + optional `recover_source`, call `cache.enforce_capacity(&store, &[cached.entry.path.clone()])`.
  - Collect `report.affected_source_ids` and invalidate `adapter.invalidate_epub_cache(&sid)` for each after `run(...)` completes.
  - If `works` is `None` and `!report.affected_source_ids.is_empty()`, populate `works = Some(store.list_works()?)` so evicted shelf books immediately flip to `contentMissing: true` in the frontend.
  - Attach `cache_prune: Some(report)` to `CacheWebDavBookResponse`.

- [ ] **Step 3: Register all 4 commands in BOTH `invoke_handler()` blocks in `src-tauri/src/lib.rs`**

- Add `backend_adapter::stage3::get_book_cache_status`, `set_book_cache_limit`, `clear_book_cache_entry`, `clear_all_book_cache` to both `#[cfg(dev_checks)]` and `#[cfg(not(dev_checks))]` `invoke_handler()`.

- [ ] **Step 4: Verify Rust compiles cleanly under both feature configurations**

Run:
- `cargo check --manifest-path src-tauri/Cargo.toml --all-targets --offline`
- `cargo test --manifest-path src-tauri/Cargo.toml --offline`
Expected: PASS with 0 warnings.

- [ ] **Step 5: Commit Task 2**

Stage and commit `src-tauri/src/` changes (`feat(cache): expose book cache management IPC and post-download eviction`).

---

### Task 3: Frontend Types, IPC, Mock Parity & Seamless Evicted-Book Re-Download

**Files:**
- Modify: `src/types.ts`
- Modify: `src/ipc.ts`
- Modify: `src/stage3-helpers.ts`
- Modify: `src/mock-stage3.ts`
- Modify: `src/mock.ts`
- Modify: `src/state/appStore.ts`
- Test: `src/__tests__/stage3-sync.test.ts`

**Interfaces:**
- Consumes: Task 2 IPC contracts.
- Produces:
  - `BookCacheStatus`, `BookCachePruneReport`, `BookCacheMutationResponse` in `src/types.ts`
  - `CachedBookEntry.lastAccessedAt?: string | null` and `CacheWebDavBookResponse.cachePrune?: BookCachePruneReport | null`
  - `ipc.{getBookCacheStatus, setBookCacheLimit, clearBookCacheEntry, clearAllBookCache}`
  - Pure formatting/warning helpers in `src/stage3-helpers.ts`: `formatCacheBytes(bytes: number): string`, `formatOversizedCacheWarning(fileSizeBytes: number, maxBytes: number, evictedBlobs?: number): string`
  - `AppStoreState.bookCacheStatus: BookCacheStatus | null`
  - `AppStoreActions.{refreshBookCacheStatus, setBookCacheLimit, clearBookCacheEntry, clearAllBookCache}`

- [ ] **Step 1: Write failing frontend unit tests in `src/__tests__/stage3-sync.test.ts`**

Add tests covering:
- `book cache IPC tracks usage, enforces LRU capacity, warns on oversized single book, and clears single/all entries`:
  - Saves a books WebDAV account, downloads 3 books (`coastal-night-train.epub`, `sample.pdf`, `novels/sample.txt`), verifies `getBookCacheStatus()` reports `entryCount === 3` and `maxBytes === null`.
  - Sets `setBookCacheLimit(15000)` (smaller than 2×12345); verifies oldest blob is evicted (`removedBlobs >= 1`, `exceedsLimit === false`, evicted entry shows `cached: false` in `listWebdavDirectory`).
  - Sets `setBookCacheLimit(1000)` (smaller than a single book); downloads a book and verifies `cachePrune.exceedsLimit === true`, the downloaded book remains cached, and `formatOversizedCacheWarning(...)` contains both file size and limit.
  - Tests `clearBookCacheEntry` (clears one entry, marks linked source `contentMissing: true` while retaining `davAccountId`/`davHref`/position) and `clearAllBookCache` (clears remaining entries and resets `totalBytes === 0`).
- `re-opening an evicted WebDAV-bound source auto re-downloads when online and falls back when offline` (verifying helper/store condition).

- [ ] **Step 2: Run frontend tests to verify they fail**

Run: `npm run test:frontend`
Expected: FAIL (missing `getBookCacheStatus` / `setBookCacheLimit` / `clearBookCacheEntry` / `clearAllBookCache` / `formatOversizedCacheWarning`).

- [ ] **Step 3: Add types, IPC wrappers, helpers, and full mock implementation**

- `src/types.ts`: add `BookCacheStatus`, `BookCachePruneReport`, `BookCacheMutationResponse`, optional `lastAccessedAt` on `CachedBookEntry`, optional `cachePrune` on `CacheWebDavBookResponse`.
- `src/ipc.ts`: add the 4 commands to `CommandMap` and `ipc` object.
- `src/stage3-helpers.ts`: add `formatCacheBytes(bytes)` and `formatOversizedCacheWarning(fileSizeBytes, maxBytes, evictedBlobs)` (plus helper `canAutoRedownloadMissingSource(source, accounts, offline)` so the online/offline re-open rule is pure and unit-tested).
- `src/mock-stage3.ts` & `src/mock.ts`: track `maxCacheBytes: number | null` and `lastAccessedAt` per cached entry (refreshed on cache write/hit and `open_local_book`), implement `get_book_cache_status`, `set_book_cache_limit`, `clear_book_cache_entry`, `clear_all_book_cache`, and post-download LRU eviction inside `cache_webdav_book` (including `exceedsLimit` and `sources.contentMissing = true` updates).

- [ ] **Step 4: Wire `appStore.ts` actions and seamless evicted-book auto re-download + oversize warning**

- Add `bookCacheStatus` state and `refreshBookCacheStatus`, `setBookCacheLimit`, `clearBookCacheEntry`, `clearAllBookCache` actions (passing `state.activeLocalSource?.sourceId ?? null` as `activeSourceId` so an open book is protected, and updating `draft.boot.works` + `draft.bookCacheStatus` from mutation responses).
- In `cacheBook`: update `draft.bookCacheStatus` from `result.cachePrune?.status` when present.
- In `openLocalReaderForSource`:
  - Use `canAutoRedownloadMissingSource(targetSource, state.bookAccounts, Boolean(state.syncState?.offline))` so any evicted/cleared WebDAV-bound book auto re-downloads when online (with `forceRefresh: Boolean(targetSource.metadataPlaceholder)`).
  - If `response.cachePrune?.exceedsLimit` and `response.cachePrune.status.maxBytes != null`, set `actions.setNotice(formatOversizedCacheWarning(...))` AND push a `warn` reader reminder (`group: "cache"`, `text: "此書檔超過快取上限，已暫時保留"`) after opening `LocalReaderScreen`.

- [ ] **Step 5: Run frontend tests and typecheck to verify pass**

Run: `npm run typecheck; npm run test:frontend`
Expected: PASS.

- [ ] **Step 6: Commit Task 3**

Stage and commit frontend core/IPC/mock/store changes (`feat(cache): add frontend IPC, mock LRU eviction, and auto re-download`).

---

### Task 4: `WebDavScreen` Book Cache Storage Panel, Per-Book Clear & Oversize Warning UI

**Files:**
- Modify: `src/screens/WebDavScreen.tsx`
- Modify: `src/styles.css`
- Test: `src/__tests__/stage3-sync.test.ts`

**Interfaces:**
- Consumes: Task 3's `AppStoreState.bookCacheStatus`, `AppStoreActions.{refreshBookCacheStatus, setBookCacheLimit, clearBookCacheEntry, clearAllBookCache}`, `formatCacheBytes`, `formatOversizedCacheWarning`.
- Produces: `本機書檔快取` panel in `WebDavScreen.tsx` (`#sel-cache-limit`, `#input-cache-limit-mb`, `#btn-apply-cache-limit`, `#btn-clear-all-cache`, `#btn-confirm-clear-all-cache`) and per-entry `清除快取` button on cached rows.

- [ ] **Step 1: Write failing UI invariant tests in `src/__tests__/stage3-sync.test.ts`**

Add source-level test asserting `WebDavScreen.tsx` includes:
- `本機書檔快取` section with `#sel-cache-limit`, `#btn-apply-cache-limit`, `#btn-clear-all-cache`, and two-step inline confirmation (no `window.confirm` / `confirm(` call).
- Per-book `清除快取` action wired to `clearBookCacheEntry`.
- Oversized single-file warning display via `formatOversizedCacheWarning` / `exceedsLimit`.

- [ ] **Step 2: Run frontend tests to verify the new UI test fails**

Run: `npm run test:frontend`
Expected: FAIL.

- [ ] **Step 3: Implement cache management UI in `src/screens/WebDavScreen.tsx` and compact styling in `src/styles.css`**

- Load `actions.refreshBookCacheStatus()` on mount of `WebDavScreen`.
- Render `本機書檔快取` panel showing:
  - Usage summary: `已使用 {formatCacheBytes(totalBytes)}` + `/ {formatCacheBytes(maxBytes)}` (or `/ 不限`), plus `{blobCount} 個書檔（{entryCount} 筆紀錄）`.
  - Persistent warning `<p class="alert" role="alert">` whenever `maxBytes != null && totalBytes > maxBytes`.
  - Capacity selector (`#sel-cache-limit`) with presets: `不限`, `256 MB`, `512 MB`, `1 GB`, `2 GB`, `5 GB`, `自訂 (MB)` + numeric MB input (`#input-cache-limit-mb`, `min="10"`) when custom is selected + `套用上限` button (`#btn-apply-cache-limit`).
  - Inline two-step `清除全部快取` (`#btn-clear-all-cache` -> `確認清除全部` `#btn-confirm-clear-all-cache` + `取消`), disabled when `blobCount === 0` or busy.
  - Status/warning/error feedback (`cacheMessage`, `cacheWarning`, `cacheError`).
- On each cached file row in `遠端書檔` (`<Show when={entry.cached}>`), add `<button type="button" class="btn quiet">清除快取</button>` calling `clearEntry(entry)` (with `event.stopPropagation()`), clearing that row's `cached`/`stale` flags on success.
- After `download()` succeeds:
  - If `response.cachePrune?.exceedsLimit && response.cachePrune.status.maxBytes != null`, display explicit warning via `formatOversizedCacheWarning(local.size, response.cachePrune.status.maxBytes, response.cachePrune.removedBlobs)` in `downloadError`/warning alert (and `actions.setNotice(...)` when navigating to reader).
  - Else if `response.cachePrune && response.cachePrune.removedBlobs > 0`, show status notice (`已依容量上限自動清除 ${response.cachePrune.removedBlobs} 個最舊快取（釋放 ${formatCacheBytes(response.cachePrune.freedBytes)}）。`) and refresh cached status of currently visible `entries()` (or re-fetch cached directory metadata).
- In `src/styles.css`: add lightweight responsive rules for `.cache-summary-row` / `.cache-limit-row` using existing CSS theme tokens (`var(--line)`, `var(--muted)`, `var(--accent)`, `var(--paper)`) with `min-width: 0` and flex-wrap so mobile 411px stays overflow-free.

- [ ] **Step 4: Run full CI verification suite**

Run:
- `npm run ci:check`
- `cargo check --manifest-path src-tauri/Cargo.toml --all-targets --offline`
- `cargo test --manifest-path src-tauri/Cargo.toml --offline`
Expected: ALL PASS (0 lint warnings, `solid2-config` OK, `android-reader-invariants` OK, `release-version` OK, `tsc --noEmit` OK, all frontend tests PASS, `vite build` OK, `check:dev-checks-gate` OK, all Rust tests PASS).

- [ ] **Step 5: Commit Task 4 & update local `.reader-history/` records**

- Commit `WebDavScreen.tsx`, `styles.css`, tests, and design/plan docs.
- Record conversation and decision snapshot under `.reader-history/` per repository `AGENTS.md`.
