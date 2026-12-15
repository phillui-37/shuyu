# Stage 3 WebDAV cache and progress sync

WebDAV provides two independent services. The book cache downloads EPUB, PDF and TXT for local reading. Progress sync exchanges a versioned JSON snapshot. Each device configures its own account, credentials and local book bindings.

## WebDAV book cache

- Nextcloud resolves the user's DAV collection from the server URL, including an installation subpath. Custom WebDAV accepts a collection URL. Paths are collection-relative and validated before use. Authentication uses HTTPS except for loopback test servers. Requests refuse redirects and public account responses redact credentials.
- Listings report format, remote metadata and cache status. A cached book is opened through the local reader. Before use, the cache verifies local size and SHA-256 and can refresh stale content when online. Offline mode uses a verified local copy, with a stale indicator when applicable.
- Downloads stream into unique `.part` files. The cache verifies completeness and any expected length, strong validator or SHA-256 before publishing a verified blob and recording its metadata. An interrupted or invalid download leaves the previous verified copy available. Publication checks the account and competing cache writes.
- Binding or relinking a synced source compares the expected content identity. A mismatch requires a separate confirmation tied to the candidate hash and source revision. If either changed, the client must present the new inspection and request confirmation again.

## Adapter contract

`ProgressSyncAdapter` in `reader-core/src/sync.rs` exposes `target_id()`, `read() -> Option<VersionedSnapshot>`, and `compare_and_swap(expected, snapshot) -> SyncRevision`. Operations return a `Result`. A revision is opaque, and the expected value is either `Missing` or `Exact(revision)`.

- `WebDavSyncAdapter` reads the configured remote resource (default `.shuyu/progress-v1.json` relative to the collection root). Create the parent collection before first use. A present resource needs a strong ETag. Writes use `If-None-Match: *` for creation and `If-Match` for replacement. When the write outcome is uncertain, a read-back can confirm an identical canonical snapshot.
- `DirectorySyncAdapter` uses `progress-v1.json` in the configured shared directory, defaulting to `sync-test-dir` under app data. It uses a content digest for the revision and serializes comparison and atomic replacement under a writer lock.

## Snapshot privacy allowlist

Schema v2 (current default) extends v1 with optional global `readerSettings` (font size/family, HUD toggle/metrics, reminders, plus `updatedAt` for last-write-wins merge) and per-source optional `pageTurnDirection` (`rtl` / `ltr`, omitted when `auto`). Both v1 and v2 include `schemaVersion`, optional `operationId`, `ancestorOperationIds` and `deviceSeqs`, and maps of `works`, `editions`, `sources`, `positions` and `tombstones`. The types reject unknown snapshot fields. Readers accept both `schemaVersion` 1 and 2; clients can optionally stay in v1 compatibility mode (stripping `readerSettings` and `pageTurnDirection`) until all devices upgrade, and automatically promote to v2 once a v2 remote is observed. Upgrading from v1 to v2 writes a local restorable v1 snapshot backup under `<data_dir>/sync-backups/` before replacing the remote snapshot. The projection and sanitizer define the canonical export.

- Works carry bibliographic title, author, series and volume, status, and record timestamps and deletion state. Editions carry work IDs, labels, timestamps and deletion state.
- Shelf tags stay on each device. When sync removes a work, its volume tags merge into the one surviving work identified by aliases or moved sources. A split across multiple destinations leaves their tags unchanged.
- When a work deletion or source binding conflicts, the local store retains the destinations of completed moves with the conflict. If a destination later merges into another work, pending transfers follow that merge. Accepting deletion transfers the volume tags to a unique surviving destination. Saving a tag editor compares the originally displayed tags inside the replacement transaction so newly inherited tags survive stale saves.
- Series tags use the same key as `groupWorksBySeries`. JavaScript `trim()` strips U+FEFF and preserves U+0085 at the ends of a name. Rust `str::trim` does the reverse for those two characters, so the store uses `trim_series_name` for series keys.
- Sources carry their work/edition IDs, provider, portable identity, optional file hash and size, source bibliographic metadata, text direction preference (`directionPref`), and optional per-book page-turn override (`pageTurnDirection`, v2+). A source may carry a validated DAV-relative href or a sanitized HTTP(S) URL. URL credentials, fragments and query strings are removed, with the validated Kindle JP Cloud Reader ASIN as the query exception.
- Positions carry source-relative chapter or page identity, EPUB CFI or character/paragraph offsets, PDF page and ratio, short first-line anchor, Kindle Location, optional content hash, precision, direction, spread mode and update time. Chapter URL identifiers are sanitized as well.
- Account credentials, account configuration, device-local paths and cache bindings, book bytes, WebView cookies and session state stay local to each device. Book thumbnails are never placed inside `progress-v1.json`; they sync through a separate content-addressed sidecar cache beside `progress-v1.json`.

## Sidecar thumbnail cache

- Thumbnails are cached locally on each device as content-addressed files under `<data_dir>/covers/<sha256>.<ext>` (JPEG/PNG/WebP/GIF, bounded to 2 MiB; imported and PDF covers are downscaled to compact `<= 240×360` JPEG thumbnails). Tauri serves cached bookshelf thumbnails through the trusted main-webview `cover://` (`http://cover.localhost` on Windows/Android) protocol with `Cache-Control: private, max-age=31536000, immutable` so `WorkSummary` payloads omit redundant inline base64 data.
- During `sync_now`, after progress sync finishes, a best-effort sidecar thumbnail pass exchanges `<sync_parent>/thumbnails/index-v1.json` and immutable blobs `<sync_parent>/thumbnails/<sha256>.<ext>` (under the sync directory or WebDAV parent collection of `sync_href`).
- `progress-v1.json` stays free of cover blobs. Blobs are uploaded with `If-None-Match: *` before updating `index-v1.json`, merged last-writer-wins with `sync_aliases` remapping and tombstone pruning, and SHA-256 verified before caching locally for bookshelf display (including offline and `contentMissing` works).

## Merge and conflict protocol

The coordinator merges the last accepted baseline for the target, a captured local snapshot and the current remote revision. It reconciles trusted identities and aliases before comparing changes. Identical or one-sided changes merge automatically. Global `readerSettings` (v2+) merges last-write-wins by `updatedAt` without creating manual conflicts. Divergent edits to other fields produce a conflict with the base, local and remote values. A reading position is compared as a unit, including a deliberate backward jump. A source move that overlaps a position edit can become a single binding conflict.

The app retains unresolved alternatives for review. The user supplies a conflict ID, the revision displayed with it and a choice. If the conflict is stale, the command returns refreshed state and the UI presents the current alternatives. Sync retries conditional-write races against the new remote revision. The local baseline and pending-write journal preserve uncertain attempts and edits made after the local capture. Pending changes can be sent on the next successful sync.

## IPC

Commands use camelCase arguments over Tauri IPC. The frontend types live in [src/types.ts](../src/types.ts) and the typed calls in [src/ipc.ts](../src/ipc.ts).

- Accounts and browsing use `list_webdav_configs`, `get_webdav_config`, `save_webdav_config`, `test_webdav_connection` and `list_webdav_directory`.
- `cache_webdav_book` accepts the account, relative href, request ID, optional source and integrity/confirmation guards. The `book-cache-progress` event includes `requestId`, `accountId`, `href`, `receivedBytes`, nullable `totalBytes` and `state`. Consumers match the active request ID.
- `get_sync_state({ targetId })` returns offline state, pending count, baseline, schema version, migration state, backup path and conflicts for the target. `set_sync_offline({ offline, targetId? })` changes the persisted offline setting, and `set_sync_schema_version({ schemaVersion, targetId? })` toggles v1 compatibility vs v2 mode.
- `sync_now({ targetId, backend, accountId?, directoryPath? })` accepts `webdav` or `directory` and returns `outcome`, updated `state`, `works` and `settings`.
- `upgrade_sync_schema_v2({ targetId, backend, accountId?, directoryPath? })` backs up an existing v1 snapshot locally, switches to v2, runs sync, and returns `migration`, `state`, `works` and `settings`.
- `resolve_sync_conflict({ targetId, conflictId, revision, choice })` returns `state`, `works`, `settings` and whether a stale choice caused a refresh. Sync state updates arrive in command responses.
