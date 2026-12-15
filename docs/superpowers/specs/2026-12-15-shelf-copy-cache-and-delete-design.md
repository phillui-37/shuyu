# Bookshelf Per-Copy Cache Clear & Shelf Record Deletion — Design

- **Date:** 2026-12-15
- **Scope:** `reader-core` (`cache.rs`, `store.rs`), `BackendAdapter`, `LibraryScreen.tsx`, `appStore.ts`, mock parity
- **Status:** Approved by user ("go ahead")

## 1. Summary

Extends PR #32's book cache management with two direct bookshelf (`LibraryScreen`) actions:
1. **Per-copy cache clear (`clear_source_cache`)**: Every locally cached WebDAV source row on `LibraryScreen` exposes a direct `清快取` button (no need to open `WorkDetailsDialog`), removing that source's `book_cache` binding(s), unlinking the `{sha256}.{ext}` blob if unreferenced, marking `content_missing = 1` without touching sync state, and invalidating `EpubRuntimeCache`.
2. **Shelf record deletion (`delete_source` / `delete_work`)**:
   - Every source row on `LibraryScreen` exposes an inline two-step `刪除` (`刪除` → `確認刪除` / `取消`) action. Deleting the last source in an edition or work automatically removes the empty edition/work, prunes empty series (`series_tombstones`), and cleans up unreferenced covers.
   - Multi-source works (`totalSources > 1`) also expose an inline two-step `刪除作品` action on the work header.
   - Deletions record tombstones in `deleted_entities` (`source`, `position`, `edition`, `work`) so they sync cleanly across devices.
   - Deleting a shelf record also cleans up unreferenced app-internal copies (`cache/books/` entries/blobs and `imported-books/` files) without ever touching external user files or remote WebDAV files.
