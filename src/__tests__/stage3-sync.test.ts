import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { ipc, onBookCacheProgress } from "../ipc.ts";
import { computeThumbnailDimensions, workCoverSrc } from "../coverThumbnail.ts";
import { createMockStage3 } from "../mock-stage3.ts";
import { mockSetRemotePosition } from "../mock.ts";
import {
  applyBookCacheProgress, applyDavCacheResult, buildNextcloudDavUrl, canAutoRedownloadMissingSource,
  DEFAULT_SYNC_HREF, formatCacheBytes, formatOversizedCacheWarning, NEXTCLOUD_URL_PLACEHOLDER,
  confirmRecovery, createOperationScope, davReadOptions, debugFeedbackWebdavHref, formatSyncConflict, manualChecksWebdavHref,
  parseIpcErrorCode, validateCustomDavUrl,
} from "../stage3-helpers.ts";
import { resolveDevChecksEnabled } from "../devChecks.ts";
import { checkDevChecksBundle, DEV_CHECKS_BUNDLE_MARKERS } from "../../scripts/check-dev-checks-gate.mjs";
import type { BookCacheProgress, SaveDavAccountInput, SourcePosition, WorkSummary } from "../types.ts";

const TEST_NEXTCLOUD_URL = "https://cloud.example.com/";
const CONFIG: SaveDavAccountInput = {
  accountId: "test-main", name: "Test DAV", preset: "nextcloud",
  baseUrl: TEST_NEXTCLOUD_URL, username: "lee", bookRootHref: "/", syncHref: DEFAULT_SYNC_HREF,
};
const SOURCE_ID = "s-sample-local-epub";
const MOCK_TIME = "2026-12-02T12:00:00.000Z";

function sourceIn(works: WorkSummary[], id: string) {
  const source = works.flatMap((work) => work.editions.flatMap((edition) => edition.sources))
    .find((entry) => entry.sourceId === id);
  assert.ok(source, `Expected source ${id}`);
  return source;
}

function position(chapter: number): SourcePosition {
  return {
    chapterId: String(chapter), chapterTitle: `Chapter ${chapter}`,
    firstLineSnippet: "First line.\nSecond line.", precision: "first-line",
    direction: "vertical-rl", spreadMode: "unknown", updatedAt: MOCK_TIME,
  };
}

test("Nextcloud preview preserves installation paths and percent-encodes the username", () => {
  assert.equal(NEXTCLOUD_URL_PLACEHOLDER, TEST_NEXTCLOUD_URL);
  assert.throws(() => buildNextcloudDavUrl("", "reader"), /\[invalidDavPath\]/u);
  assert.equal(buildNextcloudDavUrl(TEST_NEXTCLOUD_URL, "reader"), TEST_NEXTCLOUD_URL + "remote.php/dav/files/reader/");
  assert.equal(buildNextcloudDavUrl("https://host/cloud/", "山 @a/b+!"), "https://host/cloud/remote.php/dav/files/%E5%B1%B1%20%40a%2Fb%2B%21/");
  assert.equal(buildNextcloudDavUrl("https://host/cloud/remote.php/dav/files/lee", "lee"), "https://host/cloud/remote.php/dav/files/lee/");
  assert.throws(() => buildNextcloudDavUrl("https://host/", ".."), /\[invalidDavPath\]/u);
});

test("custom DAV validation accepts collections and local test URLs", () => {
  assert.equal(validateCustomDavUrl("https://host/custom/dav/").href, "https://host/custom/dav/");
  assert.equal(validateCustomDavUrl("http://127.0.0.1:8080/dav/", true).href, "http://127.0.0.1:8080/dav/");
  for (const value of ["", "ftp://host/dav", "https://user:sample@host/dav", "https://host/dav?", "https://host/dav#folder"]) {
    assert.throws(() => validateCustomDavUrl(value), /\[invalidDavPath\]/u);
  }
  assert.throws(() => validateCustomDavUrl("http://host/dav/", true), /\[insecureTransport\]/u);
});

test("DAV account IPC redacts credentials and retains a blank credential only for the same identity", async () => {
  const secret = "fixture-token-801";
  const saved = await ipc.saveWebdavConfig({ ...CONFIG, secret });
  const read = await ipc.getWebdavConfig(CONFIG.accountId);
  assert.deepEqual(read, saved);
  assert.equal(saved.hasCredential, true);
  const listed = (await ipc.listWebdavConfigs()).find((entry) => entry.accountId === saved.accountId);
  assert.deepEqual(listed, saved);
  for (const entry of [saved, read, listed]) {
    assert.equal(Object.hasOwn(entry ?? {}, "secret"), false);
    assert.equal(Object.hasOwn(entry ?? {}, "clearSecret"), false);
    assert.equal(JSON.stringify(entry).includes(secret), false);
  }
  assert.equal((await ipc.saveWebdavConfig({ ...CONFIG, baseUrl: "https://CLOUD.example.com:443/cloud", secret: "" })).hasCredential, true);
  await assert.rejects(ipc.saveWebdavConfig({ ...CONFIG, baseUrl: "", secret }), /\[invalidDavPath\]/u);
  assert.equal((await ipc.saveWebdavConfig({ ...CONFIG, username: "another", secret: "" })).hasCredential, false);
  await ipc.saveWebdavConfig({ ...CONFIG, secret });
  assert.equal((await ipc.saveWebdavConfig({ ...CONFIG, baseUrl: "https://other.example/", secret: "" })).hasCredential, false);
  await ipc.saveWebdavConfig({ ...CONFIG, secret });
  assert.equal((await ipc.saveWebdavConfig({ ...CONFIG, secret, clearSecret: true })).hasCredential, false);
  assert.deepEqual(await ipc.testWebdavConnection(CONFIG.accountId), { status: 207 });
});

test("book progress handles known and unknown totals and ignores events from prior requests", () => {
  const queued: BookCacheProgress = {
    requestId: "new", accountId: "dav", href: "sample.txt", receivedBytes: 0, totalBytes: null, state: "queued",
  };
  assert.equal(applyBookCacheProgress(null, queued), null);
  const downloading = applyBookCacheProgress(queued, { ...queued, state: "downloading", receivedBytes: 12 });
  assert.equal(downloading?.receivedBytes, 12);
  assert.equal(downloading?.totalBytes, null);
  const known = applyBookCacheProgress(downloading, { ...queued, state: "downloading", receivedBytes: 20, totalBytes: 30 });
  assert.equal(known?.totalBytes, 30);
  const stillKnown = applyBookCacheProgress(known, { ...queued, state: "downloading", receivedBytes: 25 });
  assert.equal(stillKnown?.totalBytes, 30);
  assert.strictEqual(applyBookCacheProgress(known, { ...queued, requestId: "old", state: "ready" }), known);
  assert.strictEqual(applyBookCacheProgress(known, { ...queued, href: "other.txt" }), known);
});

test("mock progress emits unknown-size downloads and preserves a verified stale copy offline", async () => {
  const accountId = "download-account";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId });
  const folder = await ipc.listWebdavDirectory(accountId, "novels/");
  assert.equal(folder.entries[0].cached, false);
  const events: BookCacheProgress[] = [];
  const unlisten = await onBookCacheProgress((event) => events.push(event));
  try {
    const href = "novels/sample.txt";
    const result = await ipc.cacheWebdavBook({ accountId, href, requestId: "unknown" });
    assert.equal(result.inspection.providerId, "local-txt");
    assert.deepEqual(events.map((event) => event.state), ["queued", "downloading", "downloading", "verifying", "ready"]);
    assert.ok(events.some((event) => event.state === "downloading" && event.totalBytes === null && event.receivedBytes > 0));
    assert.ok(events.every((event) => event.requestId === "unknown" && event.accountId === accountId && event.href === href));
    assert.equal(events.at(-1)?.totalBytes, result.cached.entry.size);
    const listing = await ipc.listWebdavDirectory(accountId, "novels/");
    assert.equal(listing.entries[0].localSha256, result.cached.entry.sha256);
    assert.ok(listing.entries[0].cachedAt);

    await ipc.setSyncOffline(true);
    const changedListing = { ...listing.entries[0], stale: true, etag: '"updated"', contentLength: result.cached.entry.size + 1 };
    const read = davReadOptions(changedListing, false);
    assert.deepEqual(read, { expectedEtag: changedListing.etag, expectedSize: changedListing.contentLength, forceRefresh: true });
    const stale = await ipc.cacheWebdavBook({ accountId, href, requestId: "offline", ...read });
    assert.equal(stale.cached.entry.stale, true);
    assert.equal(stale.cached.refreshError, "offline");
    assert.equal(applyDavCacheResult(changedListing, stale.cached.entry).stale, true);
    assert.equal(events.at(-1)?.state, "stale");
    await assert.rejects(ipc.cacheWebdavBook({ accountId, href: "sample.pdf", requestId: "uncached" }), /\[offline\]/u);
    assert.equal(events.at(-1)?.state, "error");
  } finally {
    await ipc.setSyncOffline(false);
    unlisten();
  }
});

test("offline sync preserves pending work and retries to convergence on both storage backends", async () => {
  const accountId = "sync-account";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId, purpose: "sync" });
  for (const config of [
    { targetId: "directory-convergence", backend: "directory", directoryPath: "test-folder" },
    { targetId: "webdav-convergence", backend: "webdav", accountId },
  ] as const) {
    const pending = await ipc.getSyncState(config.targetId);
    assert.ok(pending.pendingChangesCount > 0);
    const offline = await ipc.setSyncOffline(true, config.targetId);
    assert.equal(offline.offline, true);
    await assert.rejects(ipc.syncNow(config), (err) => parseIpcErrorCode(err) === "OFFLINE");
    assert.deepEqual(await ipc.getSyncState(config.targetId), offline);
    await ipc.setSyncOffline(false, config.targetId);
    const published = await ipc.syncNow(config);
    assert.equal(published.state.pendingChangesCount, 0);
    assert.ok(published.state.lastSyncedAt);
    assert.ok(published.state.lastRevision);
    await ipc.saveLocalPosition(SOURCE_ID, position(8));
    assert.equal((await ipc.getSyncState(config.targetId)).pendingChangesCount, 1);
    assert.equal((await ipc.syncNow(config)).state.pendingChangesCount, 0);
    assert.equal((await ipc.syncNow(config)).state.pendingChangesCount, 0);
    await ipc.saveLocalPosition(SOURCE_ID, position(9));
  }
});

test("conflict comparison identifies a backward jump and a stale revision requires a fresh choice", async () => {
  const config = { targetId: "position-conflict", backend: "directory" } as const;
  await ipc.saveLocalPosition(SOURCE_ID, position(8));
  await ipc.syncNow(config);
  await ipc.saveLocalPosition(SOURCE_ID, position(12));
  mockSetRemotePosition(config.targetId, SOURCE_ID, position(4));
  const diverged = await ipc.syncNow(config);
  assert.equal(diverged.state.conflicts.length, 1);
  const conflict = diverged.state.conflicts[0];
  const text = formatSyncConflict(conflict);
  assert.match(text.remote, /Chapter 4/u);
  assert.match(text.remote, /First line\./u);
  assert.doesNotMatch(text.remote, /Second line/u);
  assert.ok(text.remote.includes(MOCK_TIME));
  assert.match(text.remote, /回跳/u);
  assert.doesNotMatch(text.local, /回跳/u);

  await ipc.saveLocalPosition(SOURCE_ID, position(13));
  const refreshed = await ipc.resolveSyncConflict(config.targetId, conflict.conflictId, conflict.revision, "remote");
  assert.equal(refreshed.refreshed, true);
  assert.equal(sourceIn(refreshed.works, SOURCE_ID).position?.chapterId, "13");
  const latest = refreshed.state.conflicts[0];
  assert.notEqual(latest.revision, conflict.revision);
  assert.match(formatSyncConflict(latest).local, /Chapter 13/u);
  const resolved = await ipc.resolveSyncConflict(config.targetId, latest.conflictId, latest.revision, "remote");
  assert.equal(resolved.refreshed, false);
  assert.equal(resolved.state.conflicts.length, 0);
  assert.equal(sourceIn(resolved.works, SOURCE_ID).position?.chapterId, "4");
  assert.equal((await ipc.syncNow(config)).state.pendingChangesCount, 0);
});

test("conflict formatting covers status, metadata and Kindle Location", () => {
  const record = {
    conflictId: "x", targetId: "id", entityKey: "w", entityKind: "work", label: "Sample",
    field: "status", base: "unread", local: "reading", remote: "read", revision: "1", createdAt: MOCK_TIME,
  };
  assert.equal(formatSyncConflict(record).remote, "已讀");
  assert.equal(formatSyncConflict({ ...record, field: "series_name", remote: "New series" }).field, "系列");
  const summary = formatSyncConflict({
    ...record, field: "position", base: { kindleLocation: "840" }, remote: { kindleLocation: "360", updatedAt: MOCK_TIME },
  });
  assert.match(summary.remote, /Kindle Location 360[\s\S]*回跳/u);
  assert.equal(parseIpcErrorCode("[CONFLICT_REVISION_MISMATCH] stale"), "CONFLICT_REVISION_MISMATCH");
  assert.equal(parseIpcErrorCode(new Error("[conflictRevisionMismatch] stale")), "CONFLICT_REVISION_MISMATCH");
  assert.equal(parseIpcErrorCode(new Error("ordinary failure")), null);
});

test("relink previews a hash mismatch without mutating the synced source and preserves the anchor after confirmation", async () => {
  const id = "s-sample-missing-local";
  const before = sourceIn((await ipc.getBootstrapState()).works, id);
  assert.equal(before.contentMissing, true);
  await assert.rejects(ipc.relinkLocalSourceFile(id, "wrong-format.pdf"), /\[unsupportedFormat\]/u);
  const preview = await ipc.relinkLocalSourceFile(id, "local-edition.epub");
  assert.equal(preview.confirmationRequired, true);
  assert.equal(preview.mismatchReason, "hash-or-identity");
  assert.equal(preview.contentChanged, true);
  assert.notEqual(preview.currentHash, preview.previousHash);
  assert.deepEqual(sourceIn((await ipc.getBootstrapState()).works, id), before);
  assert.equal(preview.candidateHash, preview.currentHash);
  assert.ok(preview.sourceRevision);
  const tokenless = await ipc.relinkLocalSourceFile(id, "local-edition.epub", true);
  assert.equal(tokenless.confirmationRequired, true);

  const changed = await ipc.relinkLocalSourceFile(id, "replacement.epub", true, preview.candidateHash, preview.sourceRevision);
  assert.equal(changed.confirmationRequired, true);
  assert.notEqual(changed.candidateHash, preview.candidateHash);
  assert.equal(changed.sourceRevision, preview.sourceRevision);
  assert.deepEqual(sourceIn((await ipc.getBootstrapState()).works, id), before);

  await ipc.saveLocalPosition(id, { ...before.position!, chapterId: "changed-while-confirming" });
  const concurrent = sourceIn((await ipc.getBootstrapState()).works, id);
  const refreshed = await ipc.relinkLocalSourceFile(id, "local-edition.epub", true, preview.candidateHash, preview.sourceRevision);
  assert.equal(refreshed.confirmationRequired, true);
  assert.equal(refreshed.candidateHash, preview.candidateHash);
  assert.notEqual(refreshed.sourceRevision, preview.sourceRevision);
  assert.deepEqual(sourceIn((await ipc.getBootstrapState()).works, id), concurrent);

  const result = await ipc.relinkLocalSourceFile(id, "local-edition.epub", true, refreshed.candidateHash, refreshed.sourceRevision);
  assert.equal(result.confirmationRequired, false);
  assert.equal(result.contentChanged, true);
  assert.equal(result.source.contentMissing, false);
  assert.equal(result.source.url, "local-edition.epub");
  assert.deepEqual(result.source.position, concurrent.position);
});

test("WebDAV mismatches and stale confirmations preserve the source until the latest preview is confirmed", async () => {
  const accountId = "bind-account";
  const id = "s-sample-missing";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId });
  const before = sourceIn((await ipc.getBootstrapState()).works, id);
  assert.equal(before.contentMissing, true);
  assert.ok(before.davHref);
  const request = { accountId, href: before.davHref, requestId: "bind", sourceId: id };
  const preview = await ipc.cacheWebdavBook(request);
  assert.equal(preview.confirmationRequired, true);
  assert.equal(preview.mismatchReason, "hash-or-identity");
  assert.equal(preview.candidateHash, preview.inspection.fileHash);
  assert.ok(preview.sourceRevision);
  assert.equal(preview.works, undefined);
  assert.deepEqual(sourceIn((await ipc.getBootstrapState()).works, id), before);

  const wrongHash = await ipc.cacheWebdavBook({ ...request, ...confirmRecovery(preview), expectedCandidateHash: "other-bytes" });
  assert.equal(wrongHash.confirmationRequired, true);
  assert.equal(wrongHash.candidateHash, preview.candidateHash);
  assert.deepEqual(sourceIn((await ipc.getBootstrapState()).works, id), before);

  await ipc.saveLocalPosition(id, { ...before.position!, chapterId: "changed-while-confirming" });
  const concurrent = sourceIn((await ipc.getBootstrapState()).works, id);
  const refreshed = await ipc.cacheWebdavBook({ ...request, ...confirmRecovery(preview) });
  assert.equal(refreshed.confirmationRequired, true);
  assert.notEqual(refreshed.sourceRevision, preview.sourceRevision);
  assert.deepEqual(sourceIn((await ipc.getBootstrapState()).works, id), concurrent);
  const result = await ipc.cacheWebdavBook({ ...request, ...confirmRecovery(refreshed) });
  assert.equal(result.confirmationRequired, false);
  assert.ok(result.works);
  assert.equal(result.inspection.providerId, "local-epub");
  assert.equal(result.contentChanged, true);
  const source = sourceIn(result.works, id);
  assert.equal(source.contentMissing, false);
  assert.equal(source.davAccountId, accountId);
  assert.equal(source.davHref, before.davHref);
  assert.equal(source.url, result.cached.entry.path);
  assert.deepEqual(source.position, concurrent.position);
  assert.equal((await ipc.openLocalBook(id)).contentChanged, true);
});

test("a late download cannot open a dialog after its screen unmounts or its operation is replaced", async () => {
  const oldScreen = createOperationScope();
  const isCurrent = oldScreen.begin();
  const opened: string[] = [];
  const late = Promise.resolve().then(() => {
    if (isCurrent()) opened.push("old screen");
  });
  oldScreen.dispose();
  const newScreen = createOperationScope();
  const superseded = newScreen.begin();
  const current = newScreen.begin();
  await late;
  if (superseded()) opened.push("superseded request");
  if (current()) opened.push("new screen");
  assert.deepEqual(opened, ["new screen"]);
});

test("an older directory response cannot replace the latest listing or clear its loading state", async () => {
  const browsing = createOperationScope();
  let entries = ["previous directory"];
  let loading = false;
  async function browse(response: Promise<string[]>) {
    const isCurrent = browsing.begin();
    entries = [];
    loading = true;
    const result = await response;
    if (isCurrent()) {
      entries = result;
      loading = false;
    }
  }

  const first = browse(Promise.resolve(["stale folder"]));
  const second = browse(Promise.resolve().then(() => ["current folder"]));
  assert.deepEqual(entries, []);
  await first;
  assert.deepEqual(entries, []);
  assert.equal(loading, true);
  await second;
  assert.deepEqual(entries, ["current folder"]);
  assert.equal(loading, false);
});

test("connection tests and recovery previews require the original account and operation generation", () => {
  const scope = createOperationScope();
  let accountId = "A";
  let sourceId = "first-book";
  const testIsCurrent = scope.begin(() => accountId === "A");
  assert.equal(testIsCurrent(), true);
  accountId = "B";
  assert.equal(testIsCurrent(), false);
  accountId = "";
  assert.equal(testIsCurrent(), false);
  scope.begin();
  accountId = "A";
  assert.equal(testIsCurrent(), false);

  const recoveryIsCurrent = scope.begin(() => accountId === "A" && sourceId === "first-book");
  assert.equal(recoveryIsCurrent(), true);
  sourceId = "second-book";
  assert.equal(recoveryIsCurrent(), false);
  scope.begin();
  sourceId = "first-book";
  assert.equal(recoveryIsCurrent(), false);
});

test("WebDAV rechecks the bytes at the same href and uses identity when both hashes are absent", async () => {
  const id = "s-sample-missing";
  const { works } = await ipc.getBootstrapState();
  const source = sourceIn(works, id);
  source.fileHash = null;
  source.position = { ...source.position!, contentHash: null };
  source.identityKey = "known-edition";
  const original = structuredClone(source);
  const inspected = await ipc.inspectLocalFile("coastal-night-train.epub");
  let hash = "first-remote-version";
  const stage3 = createMockStage3(() => works, async (path) => ({
    ...inspected, inspection: { ...inspected.inspection, filePath: path, fileHash: hash },
  }));
  stage3.saveAccount(CONFIG);
  const input = { accountId: CONFIG.accountId, href: "coastal-night-train.epub", sourceId: id, requestId: "changed-bytes" };

  const first = await stage3.cacheBook(input);
  assert.equal(first.mismatchReason, "hash-or-identity");
  assert.equal(first.candidateHash, hash);
  assert.deepEqual(source, original);

  hash = "second-remote-version";
  const refreshed = await stage3.cacheBook({ ...input, ...confirmRecovery(first) });
  assert.equal(refreshed.confirmationRequired, true);
  assert.equal(refreshed.candidateHash, hash);
  assert.equal(refreshed.sourceRevision, first.sourceRevision);
  assert.deepEqual(source, original);
  const confirmed = await stage3.cacheBook({ ...input, ...confirmRecovery(refreshed) });
  assert.equal(confirmed.confirmationRequired, false);
  assert.equal(source.fileHash, hash);
  assert.deepEqual(source.position, original.position);
});

test("WebDAV book store and sync configs are strictly isolated by purpose", async () => {
  const bookAccount = await ipc.saveWebdavConfig({
    ...CONFIG,
    accountId: "isolated-books",
    name: "Book Server",
    purpose: "books",
    bookRootHref: "/books",
    syncHref: "",
  });
  const syncAccount = await ipc.saveWebdavConfig({
    ...CONFIG,
    accountId: "isolated-sync",
    name: "Sync Server",
    purpose: "sync",
    baseUrl: "https://sync.example/dav/",
    preset: "custom",
    bookRootHref: "",
    syncHref: "/conf/progress.json",
  });
  assert.equal(bookAccount.purpose, "books");
  assert.equal(syncAccount.purpose, "sync");

  const books = await ipc.listWebdavConfigs("books");
  const syncs = await ipc.listWebdavConfigs("sync");
  assert.ok(books.some((item) => item.accountId === "isolated-books"));
  assert.ok(!books.some((item) => item.accountId === "isolated-sync"));
  assert.ok(syncs.some((item) => item.accountId === "isolated-sync"));
  assert.ok(!syncs.some((item) => item.accountId === "isolated-books"));

  // Cross-purpose operations and in-place purpose mutation must be rejected.
  await assert.rejects(
    ipc.listWebdavDirectory("isolated-sync", ""),
    /\[preconditionFailed\]/u,
  );
  await assert.rejects(
    ipc.syncNow({ targetId: "bad-purpose", backend: "webdav", accountId: "isolated-books" }),
    /\[preconditionFailed\]/u,
  );
  await assert.rejects(
    ipc.saveWebdavConfig({ ...CONFIG, accountId: "isolated-books", purpose: "sync" }),
    /\[preconditionFailed\]/u,
  );
  await assert.rejects(
    ipc.saveWebdavConfig({ ...CONFIG, accountId: "bad-sync-path", purpose: "sync", syncHref: "/folder/" }),
    /\[invalidDavPath\]/u,
  );
});

test("WebDavScreen, SyncScreen, and MissingContentDialog keep book store and sync configs separated", () => {
  const root = process.cwd();
  const webdavScreen = fs.readFileSync(path.join(root, "src/screens/WebDavScreen.tsx"), "utf8");
  const syncScreen = fs.readFileSync(path.join(root, "src/screens/SyncScreen.tsx"), "utf8");
  const missingDialog = fs.readFileSync(path.join(root, "src/components/MissingContentDialog.tsx"), "utf8");

  assert.match(webdavScreen, /state\.bookAccounts/);
  assert.doesNotMatch(webdavScreen, /state\.syncAccounts|進度同步路徑/);
  assert.match(webdavScreen, /purpose:\s*"books"/);

  assert.match(syncScreen, /state\.syncAccounts/);
  assert.match(syncScreen, /purpose:\s*"sync"/);
  assert.match(syncScreen, /進度同步路徑/);
  assert.doesNotMatch(syncScreen, /switchScreen\("webdav"\)|書庫根路徑/);

  assert.match(missingDialog, /state\.bookAccounts/);
  assert.doesNotMatch(missingDialog, /syncAccountId|syncAccounts/);
});

test("dev-checks build flag defaults to dev/debug only and supports explicit SHUYU_DEV_CHECKS override", () => {
  assert.equal(resolveDevChecksEnabled("serve", {}), true);
  assert.equal(resolveDevChecksEnabled("build", {}), false);
  assert.equal(resolveDevChecksEnabled("build", { TAURI_ENV_DEBUG: "true" }), true);
  assert.equal(resolveDevChecksEnabled("build", { TAURI_ENV_DEBUG: "false" }), false);
  assert.equal(resolveDevChecksEnabled("build", { SHUYU_DEV_CHECKS: "1" }), true);
  assert.equal(resolveDevChecksEnabled("serve", { SHUYU_DEV_CHECKS: "0" }), false);
  assert.equal(resolveDevChecksEnabled("build", { TAURI_ENV_DEBUG: "true", SHUYU_DEV_CHECKS: "false" }), false);

  const devBundle = DEV_CHECKS_BUNDLE_MARKERS.join(" ");
  assert.deepEqual(checkDevChecksBundle(devBundle, true), []);
  assert.equal(checkDevChecksBundle("clean release bundle", false).length, 0);
  assert.match(checkDevChecksBundle(devBundle, false)[0] ?? "", /leaked/i);
  assert.match(checkDevChecksBundle("Stage 1 驗收矩陣 only", true)[0] ?? "", /missing/i);
});

test("manual checks sync resolves into a dedicated dev-checks subdir, enforces sync purpose/offline, and merges results", async () => {
  assert.equal(manualChecksWebdavHref("/.shuyu/progress-v1.json"), ".shuyu/dev-checks/manual-checks-v1.json");
  assert.equal(manualChecksWebdavHref("progress-v1.json"), "dev-checks/manual-checks-v1.json");
  assert.throws(() => manualChecksWebdavHref("/folder/"), /\[invalidDavPath\]/u);

  const syncAccountId = "manual-checks-sync";
  const bookAccountId = "manual-checks-books";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId: syncAccountId, purpose: "sync", syncHref: "/.shuyu/progress-v1.json" });
  await ipc.saveWebdavConfig({ ...CONFIG, accountId: bookAccountId, purpose: "books" });

  await ipc.saveStage1Check("macos", "bilinovel", "login", "pass", "Synced check");
  await ipc.setProviderSpreadAcceptance("kindle-jp", "macos", "paired", true);

  await assert.rejects(
    ipc.syncManualChecks({ backend: "webdav", accountId: bookAccountId }),
    /\[preconditionFailed\]/u,
  );

  await ipc.setSyncOffline(true);
  await assert.rejects(
    ipc.syncManualChecks({ backend: "webdav", accountId: syncAccountId }),
    /\[offline\]/u,
  );
  await ipc.setSyncOffline(false);

  const first = await ipc.syncManualChecks({ backend: "webdav", accountId: syncAccountId });
  assert.equal(first.remotePath, ".shuyu/dev-checks/manual-checks-v1.json");
  assert.equal(first.uploaded, true);
  assert.ok(first.stage1Checks.some((r) => r.platform === "macos" && r.providerId === "bilinovel" && r.status === "pass"));
  assert.ok(first.spreadAcceptances.some((e) => e.platform === "macos" && e.providerId === "kindle-jp" && e.accepted));

  const second = await ipc.syncManualChecks({ backend: "webdav", accountId: syncAccountId });
  assert.equal(second.uploaded, false);
  assert.equal(second.revision, first.revision);
});

test("debug feedback sync uses its own feedback-v1.json file and syncNow auto-syncs both dev sidecars", async () => {
  assert.equal(debugFeedbackWebdavHref("/.shuyu/progress-v1.json"), ".shuyu/dev-checks/feedback-v1.json");
  assert.equal(debugFeedbackWebdavHref("progress-v1.json"), "dev-checks/feedback-v1.json");
  assert.notEqual(
    debugFeedbackWebdavHref("/.shuyu/progress-v1.json"),
    manualChecksWebdavHref("/.shuyu/progress-v1.json"),
  );
  assert.throws(() => debugFeedbackWebdavHref("/folder/"), /\[invalidDavPath\]/u);

  const syncAccountId = "dev-auto-sync";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId: syncAccountId, purpose: "sync", syncHref: "/.shuyu/progress-v1.json" });

  await ipc.saveStage1Check("android", "bilinovel", "open_book", "pass", "Auto-synced check");
  const added = await ipc.addDebugFeedback("Illustration overflow check", "fb-test-1");
  assert.ok(added.some((item) => item.id === "fb-test-1" && item.text === "Illustration overflow check"));

  const syncRes = await ipc.syncNow({
    targetId: `webdav:${syncAccountId}`,
    backend: "webdav",
    accountId: syncAccountId,
  });
  assert.equal(syncRes.manualChecksSync?.remotePath, ".shuyu/dev-checks/manual-checks-v1.json");
  assert.equal(syncRes.manualChecksSync?.uploaded, true);
  assert.equal(syncRes.feedbackSync?.remotePath, ".shuyu/dev-checks/feedback-v1.json");
  assert.equal(syncRes.feedbackSync?.uploaded, true);
  assert.ok(syncRes.debugFeedback?.some((item) => item.id === "fb-test-1"));

  const removed = await ipc.removeDebugFeedback("fb-test-1");
  assert.ok(!removed.some((item) => item.id === "fb-test-1"));
  const fbSync = await ipc.syncDebugFeedback({ backend: "webdav", accountId: syncAccountId });
  assert.equal(fbSync.remotePath, ".shuyu/dev-checks/feedback-v1.json");
  assert.equal(fbSync.uploaded, true);
  assert.ok(!fbSync.items.some((item) => item.id === "fb-test-1"));
});

test("bookshelf thumbnail helpers bound dimensions, prefer cached coverUrl, and sync sidecar covers cleanly", async () => {
  assert.deepEqual(computeThumbnailDimensions(1200, 1800), { width: 240, height: 360 });
  assert.deepEqual(computeThumbnailDimensions(1000, 500), { width: 240, height: 120 });
  assert.deepEqual(computeThumbnailDimensions(120, 180), { width: 120, height: 180 });
  assert.deepEqual(computeThumbnailDimensions(0, -10), { width: 1, height: 1 });

  assert.equal(
    workCoverSrc({ coverUrl: "cover://localhost/abc.jpg", coverDataUrl: "data:image/jpeg;base64,AA==" }),
    "cover://localhost/abc.jpg",
  );
  assert.equal(
    workCoverSrc({ coverUrl: null, coverDataUrl: "data:image/jpeg;base64,AA==" }),
    "data:image/jpeg;base64,AA==",
  );
  assert.equal(workCoverSrc({ coverUrl: null, coverDataUrl: null }), null);

  const boot = await ipc.getBootstrapState();
  const work = boot.works[0]!;
  const cover = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  await ipc.saveWorkCover(work.workId, cover);

  const targetId = "dir:thumb-mock-sync";
  const synced = await ipc.syncNow({ targetId, backend: "directory" });
  assert.equal(synced.outcome.status, "synced");
  assert.equal(synced.state.pendingChangesCount, 0);
  const syncedWork = synced.works.find((item) => item.workId === work.workId);
  assert.equal(syncedWork?.coverDataUrl, cover);

  // Clearing the local work's cover in memory and re-syncing restores it from the sidecar thumbnail cache.
  await ipc.saveWorkCover(work.workId, "");
  const restored = await ipc.syncNow({ targetId, backend: "directory" });
  assert.equal(restored.outcome.status, "synced");
  assert.equal(restored.state.pendingChangesCount, 0);
  assert.equal(restored.works.find((item) => item.workId === work.workId)?.coverDataUrl, cover);
});

test("book cache IPC tracks usage, enforces LRU capacity, warns on oversized single book, and clears entries", async () => {
  const accountId = "cache-mgmt-books";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId, purpose: "books" });
  await ipc.clearAllBookCache();
  await ipc.setBookCacheLimit(null);

  const epubRes = await ipc.cacheWebdavBook({ accountId, href: "coastal-night-train.epub", requestId: "c1" });
  const pdfRes = await ipc.cacheWebdavBook({ accountId, href: "sample.pdf", requestId: "c2" });
  const txtRes = await ipc.cacheWebdavBook({ accountId, href: "novels/sample.txt", requestId: "c3" });

  // Import the EPUB as a shelf source so we can verify contentMissing updates on clear/eviction.
  const worksAfterImport = await ipc.upsertSourceAndPosition({
    providerId: epubRes.inspection.providerId,
    identityKey: epubRes.inspection.identityKey || "local-epub:test-cache",
    title: "Coastal Cache Test",
    author: "Tester",
    url: epubRes.cached.entry.path,
    fileHash: epubRes.cached.entry.sha256,
    fileSize: epubRes.cached.entry.size,
    position: position(2),
  }, { accountId, href: epubRes.cached.entry.href });
  const linkedSource = worksAfterImport
    .flatMap((work) => work.editions.flatMap((edition) => edition.sources))
    .find((item) => item.url === epubRes.cached.entry.path);
  assert.ok(linkedSource);

  // Touch the EPUB by opening it -> PDF becomes oldest (LRU).
  await ipc.openLocalBook(linkedSource.sourceId);

  const fullStatus = await ipc.getBookCacheStatus();
  assert.equal(fullStatus.entryCount, 3);
  assert.equal(fullStatus.blobCount, 3);
  assert.equal(fullStatus.maxBytes, null);

  // Set limit to hold EPUB + TXT but not PDF -> PDF must be evicted first.
  const capTwo = epubRes.cached.entry.size + txtRes.cached.entry.size;
  const lowered = await ipc.setBookCacheLimit(capTwo);
  assert.equal(lowered.report.removedBlobs, 1);
  assert.equal(lowered.report.exceedsLimit, false);
  const rootListing = await ipc.listWebdavDirectory(accountId, "");
  assert.equal(rootListing.entries.find((e) => e.href === "sample.pdf")?.cached, false);
  assert.equal(rootListing.entries.find((e) => e.href === "coastal-night-train.epub")?.cached, true);

  // Lower cap below a single book's size -> evicts remaining 2 books and marks linked EPUB contentMissing=true.
  const capSmall = 100;
  const loweredBelowOne = await ipc.setBookCacheLimit(capSmall);
  assert.equal(loweredBelowOne.report.removedBlobs, 2);
  assert.equal(loweredBelowOne.report.exceedsLimit, false);
  const evictedSource = sourceIn(loweredBelowOne.works, linkedSource.sourceId);
  assert.equal(evictedSource.contentMissing, true);
  assert.equal(evictedSource.davAccountId, accountId);
  assert.equal(evictedSource.davHref, "coastal-night-train.epub");
  assert.equal(evictedSource.position?.chapterId, "2");

  // Oversized single book download: PDF (> capSmall) stays cached and flags exceedsLimit=true.
  const oversizedFirst = await ipc.cacheWebdavBook({ accountId, href: "sample.pdf", requestId: "c4" });
  assert.equal(oversizedFirst.cachePrune?.exceedsLimit, true);
  assert.equal(oversizedFirst.cachePrune?.status.blobCount, 1);
  assert.equal(oversizedFirst.cachePrune?.status.totalBytes, pdfRes.cached.entry.size);

  // Downloading another oversized book evicts the previous one, keeps the new book, and still flags exceedsLimit=true.
  const oversizedDownload = await ipc.cacheWebdavBook({ accountId, href: "coastal-night-train.epub", requestId: "c4b" });
  assert.equal(oversizedDownload.cachePrune?.removedBlobs, 1);
  assert.equal(oversizedDownload.cachePrune?.exceedsLimit, true);
  assert.equal(oversizedDownload.cachePrune?.status.blobCount, 1);
  const warnText = formatOversizedCacheWarning(
    oversizedDownload.cached.entry.size,
    capSmall,
    oversizedDownload.cachePrune?.removedBlobs ?? 0,
  );
  assert.ok(warnText.includes(formatCacheBytes(oversizedDownload.cached.entry.size)));
  assert.ok(warnText.includes(formatCacheBytes(capSmall)));

  // Auto re-download eligibility: true online with matching book account, false when offline or unbound.
  const accounts = await ipc.listWebdavConfigs("books");
  assert.equal(canAutoRedownloadMissingSource(evictedSource, accounts, false), true);
  assert.equal(canAutoRedownloadMissingSource(evictedSource, accounts, true), false);
  assert.equal(canAutoRedownloadMissingSource({ ...evictedSource, davAccountId: null }, accounts, false), false);

  // Clear single entry & clear all.
  await ipc.setBookCacheLimit(null);
  const clearedOne = await ipc.clearBookCacheEntry(accountId, "coastal-night-train.epub");
  assert.equal(clearedOne.report.removedBlobs, 1);
  assert.equal(clearedOne.report.status.blobCount, 0);

  await ipc.cacheWebdavBook({ accountId, href: "sample.pdf", requestId: "c5" });
  const clearedAll = await ipc.clearAllBookCache();
  assert.equal(clearedAll.report.removedBlobs, 1);
  assert.equal(clearedAll.report.status.totalBytes, 0);
});

test("WebDavScreen exposes cache storage controls, per-book clear, two-step clear all, and oversize warnings", () => {
  const webdavSrc = fs.readFileSync(path.resolve("src/screens/WebDavScreen.tsx"), "utf8");
  assert.match(webdavSrc, /aria-label="本機書檔快取"/u);
  assert.match(webdavSrc, /id="sel-cache-limit"/u);
  assert.match(webdavSrc, /id="input-cache-limit-mb"/u);
  assert.match(webdavSrc, /id="btn-apply-cache-limit"/u);
  assert.match(webdavSrc, /id="btn-clear-all-cache"/u);
  assert.match(webdavSrc, /id="btn-confirm-clear-all-cache"/u);
  assert.match(webdavSrc, /clearBookCacheEntry/u);
  assert.match(webdavSrc, /formatOversizedCacheWarning/u);
  assert.doesNotMatch(webdavSrc, /\b(?:window\.)?confirm\s*\(/u, "WebDavScreen should use inline confirmation instead of native confirm()");
});

test("shelf per-copy cache clear and record deletion IPC work cleanly and LibraryScreen exposes direct controls", async () => {
  const accountId = "shelf-copy-books";
  await ipc.saveWebdavConfig({ ...CONFIG, accountId, purpose: "books" });
  await ipc.clearAllBookCache();
  await ipc.setBookCacheLimit(null);

  const dl = await ipc.cacheWebdavBook({ accountId, href: "coastal-night-train.epub", requestId: "sc1" });
  const works1 = await ipc.upsertSourceAndPosition({
    providerId: dl.inspection.providerId,
    identityKey: "local-epub:shelf-copy-1",
    title: "Shelf Copy One",
    author: "Tester",
    url: dl.cached.entry.path,
    fileHash: dl.cached.entry.sha256,
    fileSize: dl.cached.entry.size,
    position: position(3),
  }, { accountId, href: dl.cached.entry.href });
  const work = works1.find((w) => w.title === "Shelf Copy One");
  assert.ok(work);
  const src1 = work.editions[0]!.sources[0]!;

  // Add a second copy to the same work.
  const works2 = await ipc.upsertSourceAndPosition({
    targetWorkId: work.workId,
    relation: "same-edition",
    providerId: "local-txt",
    identityKey: "local-txt:shelf-copy-2",
    title: "Shelf Copy Two",
    author: "Tester",
    url: "/local/external-copy.txt",
    fileHash: "c".repeat(64),
    fileSize: 99,
  });
  const src2 = works2
    .find((w) => w.workId === work.workId)!
    .editions.flatMap((e) => e.sources)
    .find((s) => s.title === "Shelf Copy Two");
  assert.ok(src2);

  // Per-copy cache clear flips only the cached copy to contentMissing=true and preserves its position.
  const cleared = await ipc.clearSourceCache(src1.sourceId);
  assert.equal(cleared.report.removedBlobs, 1);
  assert.equal(cleared.report.status.totalBytes, 0);
  const clearedSrc1 = sourceIn(cleared.works, src1.sourceId);
  assert.equal(clearedSrc1.contentMissing, true);
  assert.equal(clearedSrc1.position?.chapterId, "3");

  // Re-cache src1, then delete src1 -> removes copy + cache blob, keeps work and src2.
  await ipc.cacheWebdavBook({ accountId, href: "coastal-night-train.epub", requestId: "sc2", sourceId: src1.sourceId });
  const afterDelSrc = await ipc.deleteSource(src1.sourceId);
  assert.equal(afterDelSrc.report.removedBlobs, 1);
  const survivingWork = afterDelSrc.works.find((w) => w.workId === work.workId);
  assert.ok(survivingWork);
  assert.equal(survivingWork.editions.flatMap((e) => e.sources).length, 1);

  // Delete entire work -> removes work cleanly.
  const afterDelWork = await ipc.deleteWork(work.workId);
  assert.equal(afterDelWork.works.some((w) => w.workId === work.workId), false);

  // Verify LibraryScreen exposes direct per-copy cache clear and inline two-step delete controls.
  const librarySrc = fs.readFileSync(path.resolve("src/screens/LibraryScreen.tsx"), "utf8");
  assert.match(librarySrc, /btn-clear-source-cache/u);
  assert.match(librarySrc, /clearSourceCache/u);
  assert.match(librarySrc, /btn-delete-source/u);
  assert.match(librarySrc, /btn-confirm-delete-source/u);
  assert.match(librarySrc, /deleteSource/u);
  assert.match(librarySrc, /btn-delete-work/u);
  assert.match(librarySrc, /deleteWork/u);
});
