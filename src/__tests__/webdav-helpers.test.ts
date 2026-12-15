import assert from "node:assert/strict";
import fs from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import path from "node:path";
import test from "node:test";
import { ipc } from "../ipc.ts";
import { deduplicateMockPlaceholder, mockRecoveryPreview } from "../mock-stage3.ts";
import type { DavDirectoryEntry, SourceRecord, WorkSummary } from "../types.ts";
import { filterSortDavEntries, importedSource, isSupportedBookEntry, normalizeDavDirHref, normalizeDavHref, selectableHrefs, shouldCancelLongPress, toggleHrefSelection } from "../webdav-helpers.ts";

const entries: DavDirectoryEntry[] = [
  { href: "Book10.epub", displayName: "Book10.epub", isCollection: false, contentLength: 100, etag: null, contentType: null, lastModified: "Fri, 01 Jan 2026 00:00:00 GMT", cached: false, stale: false, cachedAt: null, localSha256: null },
  { href: "Book2.pdf", displayName: "Book2.pdf", isCollection: false, contentLength: 2000, etag: null, contentType: null, lastModified: "Mon, 05 Jan 2026 00:00:00 GMT", cached: true, stale: false, cachedAt: null, localSha256: null },
  { href: "Book3.txt", displayName: "Book3.txt", isCollection: false, contentLength: null, etag: null, contentType: null, lastModified: null, cached: false, stale: false, cachedAt: null, localSha256: null },
  { href: "folder/", displayName: "folder", isCollection: true, contentLength: null, etag: null, contentType: null, lastModified: null, cached: false, stale: false, cachedAt: null, localSha256: null },
];

const works: WorkSummary[] = [{
  workId: "work", title: "Book2", author: "", status: "unread", editions: [{
    editionId: "edition", workId: "work", label: "Original", sources: [{
      sourceId: "source", workId: "work", editionId: "edition", providerId: "local-pdf",
      identityKey: "id", title: "Book2", author: "", url: "", directionPref: "vertical-rl",
      davAccountId: "account", davHref: "/Book2.pdf",
    }],
  }],
}];

test("directory controls keep folders first and sort across all 6 sort directions accurately", () => {
  assert.deepEqual(
    filterSortDavEntries(entries, "", "all", "all", "name-asc", "account", works).map((entry) => entry.displayName),
    ["folder", "Book2.pdf", "Book3.txt", "Book10.epub"],
  );
  assert.deepEqual(
    filterSortDavEntries(entries, "", "all", "all", "name-desc", "account", works).map((entry) => entry.displayName),
    ["folder", "Book10.epub", "Book3.txt", "Book2.pdf"],
  );
  // HTTP dates: "Mon, 05 Jan 2026" is newer than "Fri, 01 Jan 2026" even though "F" < "M".
  assert.deepEqual(
    filterSortDavEntries(entries, "", "all", "all", "modified-newest", "account", works).map((entry) => entry.displayName),
    ["folder", "Book2.pdf", "Book10.epub", "Book3.txt"],
  );
  assert.deepEqual(
    filterSortDavEntries(entries, "", "all", "all", "modified-oldest", "account", works).map((entry) => entry.displayName),
    ["folder", "Book10.epub", "Book2.pdf", "Book3.txt"],
  );
  assert.deepEqual(
    filterSortDavEntries(entries, "", "all", "all", "size-largest", "account", works).map((entry) => entry.displayName),
    ["folder", "Book2.pdf", "Book10.epub", "Book3.txt"],
  );
  assert.deepEqual(
    filterSortDavEntries(entries, "", "all", "all", "size-smallest", "account", works).map((entry) => entry.displayName),
    ["folder", "Book10.epub", "Book2.pdf", "Book3.txt"],
  );
  assert.deepEqual(filterSortDavEntries(entries, "book", "epub", "all", "name-asc", "account", works).map((entry) => entry.href), ["Book10.epub"]);
  // Format filter also checks decoded href filename when displayName omits the extension or dot is percent-encoded.
  const encodedEntry = { ...entries[0], href: "Book%2Eepub", displayName: "Book Title Only" };
  assert.equal(isSupportedBookEntry(encodedEntry), true);
  assert.deepEqual(
    filterSortDavEntries([encodedEntry], "", "epub", "all", "name-asc", "account", works).map((entry) => entry.href),
    ["Book%2Eepub"],
  );
  assert.deepEqual(filterSortDavEntries(entries, "", "all", "imported", "name-asc", "account", works).map((entry) => entry.href), ["Book2.pdf"]);
  assert.deepEqual(filterSortDavEntries(entries, "", "all", "cached", "size-largest", "account", works).map((entry) => entry.href), ["Book2.pdf"]);
});

test("href normalization matches imported records without leading slashes", () => {
  assert.equal(normalizeDavHref("///folder/Book2.pdf"), "folder/Book2.pdf");
  assert.equal(normalizeDavDirHref("/novels/"), "novels");
  assert.equal(importedSource(entries[1], "account", works)?.sourceId, "source");
  assert.equal(importedSource(entries[1], "other-account", works), undefined);
});

test("selection and long-press helpers preserve the movement threshold and book-only scope", () => {
  assert.equal(shouldCancelLongPress({ x: 4, y: 4 }, { x: 14, y: 4 }), false);
  assert.equal(shouldCancelLongPress({ x: 4, y: 4 }, { x: 15, y: 4 }), true);
  assert.deepEqual(selectableHrefs(entries), ["Book10.epub", "Book2.pdf", "Book3.txt"]);
  assert.deepEqual(toggleHrefSelection(["Book2.pdf"], "Book2.pdf"), []);
  assert.deepEqual(toggleHrefSelection([], "Book10.epub"), ["Book10.epub"]);
});

test("batch import creates metadata-only placeholders that materialize cleanly on first download while real hashless identities still require confirmation", async () => {
  const accountId = "dav-batch-placeholder-test";
  await ipc.saveWebdavConfig({
    accountId,
    name: "Batch Test",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });

  const imported = await ipc.batchImportWebdavRecords(accountId, "", null);
  assert.equal(imported.importedCount, 2);
  assert.equal(imported.skippedCount, 0);
  const epubSource = imported.works
    .flatMap((work) => work.editions.flatMap((edition) => edition.sources))
    .find((source) => source.davAccountId === accountId && source.davHref === "coastal-night-train.epub");
  assert.ok(epubSource);
  assert.equal(epubSource.contentMissing, true);
  assert.equal(epubSource.metadataPlaceholder, true);

  // First download of the placeholder materializes without confirmation and enriches metadata.
  const materialized = await ipc.cacheWebdavBook({
    accountId,
    href: "coastal-night-train.epub",
    requestId: "req-placeholder-1",
    sourceId: epubSource.sourceId,
  });
  assert.equal(materialized.confirmationRequired, false);
  const opened = await ipc.openLocalBook(epubSource.sourceId);
  assert.equal(opened.fileMissing, false);
  assert.equal(opened.source.contentMissing, false);
  assert.equal(opened.source.metadataPlaceholder, false);

  // A non-placeholder hashless source with a known real identity still flags mismatch.
  const knownIdentitySource: SourceRecord = {
    sourceId: "src-known-id",
    workId: "w-known",
    editionId: "e-known",
    providerId: "local-epub",
    identityKey: "isbn:9784041099999",
    title: "Other Book",
    author: "Author",
    url: "",
    directionPref: "vertical-rl",
    davAccountId: accountId,
    davHref: "coastal-night-train.epub",
    contentMissing: true,
    metadataPlaceholder: false,
  };
  const preview = mockRecoveryPreview(
    knownIdentitySource,
    materialized.inspection,
    {},
    false,
    { accountId, href: "coastal-night-train.epub" },
  );
  assert.equal(preview.confirmationRequired, true);
  assert.equal(preview.mismatchReason, "hash-or-identity");
});

test("mock batchImport decodes percent-encoded extensions, skips unsupported files, checks placeholder ETag, and deduplicates identical hashes on materialization", async () => {
  const accountId = "dav-batch-edge-cases";
  await ipc.saveWebdavConfig({
    accountId,
    name: "Edge Cases",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });

  // Percent-encoded extension decodes to local-epub; unsupported and malformed entries are skipped.
  const encodedImport = await ipc.batchImportWebdavRecords(accountId, null, [
    { href: "Book%2Eepub", displayName: "Book", contentLength: 100, etag: '"e-encoded"' },
    { href: "notes.md", displayName: "notes.md", contentLength: 20, etag: '"e-md"' },
    { href: "bad%ZZ.epub", displayName: "bad", contentLength: 20, etag: '"e-bad"' },
  ]);
  assert.equal(encodedImport.importedCount, 1);
  assert.equal(encodedImport.skippedCount, 2);
  const encodedSrc = encodedImport.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .find((s) => s.davAccountId === accountId && s.davHref === "Book%2Eepub");
  assert.ok(encodedSrc);
  assert.equal(encodedSrc.providerId, "local-epub");
  assert.equal(encodedSrc.davEtag, '"e-encoded"');

  // Self-contained setup: create a matching materialized source in this test so it runs in isolation.
  const localPath = "/edge-cases/coastal-night-train.epub";
  const inspected = await ipc.inspectLocalFile(localPath);
  const withExisting = await ipc.upsertSourceAndPosition({
    providerId: "local-epub",
    identityKey: "edge-existing-coastal",
    title: "Existing Coastal",
    author: "",
    url: localPath,
    fileHash: inspected.inspection.fileHash,
    relation: "separate",
  });
  const existingMaterialized = withExisting
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .find((s) => s.identityKey === "edge-existing-coastal");
  assert.ok(existingMaterialized);

  // Import a placeholder with a stale ETag and equal size; opening it even with stale listing
  // expectedEtag/expectedSize returns confirmationRequired + contentChanged instead of throwing preconditionFailed.
  const mismatchImport = await ipc.batchImportWebdavRecords(accountId, null, [
    { href: "coastal-night-train.epub", displayName: "coastal-night-train.epub", contentLength: 12345, etag: '"stale-etag"' },
  ]);
  assert.equal(mismatchImport.importedCount, 1);
  const mismatchSrc = mismatchImport.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .find((s) => s.davAccountId === accountId && s.davHref === "coastal-night-train.epub");
  assert.ok(mismatchSrc);
  await ipc.setShelfTags(mismatchSrc.workId, "volume", ["待讀"]);
  const blocked = await ipc.cacheWebdavBook({
    accountId,
    href: "coastal-night-train.epub",
    requestId: "req-etag-mismatch",
    sourceId: mismatchSrc.sourceId,
    expectedEtag: '"stale-etag"',
    expectedSize: 12345,
  });
  assert.equal(blocked.confirmationRequired, true);
  assert.equal(blocked.contentChanged, true);
  assert.equal(blocked.mismatchReason, "hash-or-identity");

  // Confirming materialization of a placeholder whose hash already exists in the library
  // deduplicates into the existing materialized source and returns resolvedSourceId.
  const confirmed = await ipc.cacheWebdavBook({
    accountId,
    href: "coastal-night-train.epub",
    requestId: "req-etag-confirm-dedup",
    sourceId: mismatchSrc.sourceId,
    confirmChanged: true,
    expectedCandidateHash: blocked.candidateHash,
    expectedSourceRevision: blocked.sourceRevision,
  });
  assert.equal(confirmed.confirmationRequired, false);
  const allAfterDav = confirmed.works?.flatMap((w) => w.editions.flatMap((e) => e.sources)) ?? [];
  assert.equal(allAfterDav.some((s) => s.sourceId === mismatchSrc.sourceId), false);
  assert.ok(confirmed.resolvedSourceId);
  const survivorAfterDav = allAfterDav.find((s) => s.sourceId === confirmed.resolvedSourceId);
  assert.equal(survivorAfterDav?.fileHash, inspected.inspection.fileHash);
  assert.deepEqual(confirmed.works?.find((w) => w.workId === survivorAfterDav?.workId)?.volumeTags, ["待讀"]);

  // Confirmed local relink of a same-account placeholder also deduplicates into the existing source.
  const relinkImport = await ipc.batchImportWebdavRecords(accountId, null, [
    { href: "copy-coastal-night-train.epub", displayName: "copy-coastal-night-train.epub", contentLength: 12345, etag: '"epub-1"' },
  ]);
  const relinkPlaceholder = relinkImport.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .find((s) => s.davAccountId === accountId && s.davHref === "copy-coastal-night-train.epub");
  assert.ok(relinkPlaceholder);
  const relinkPreview = await ipc.relinkLocalSourceFile(relinkPlaceholder.sourceId, localPath);
  assert.equal(relinkPreview.confirmationRequired, true);
  const relinkOpened = await ipc.relinkLocalSourceFile(
    relinkPlaceholder.sourceId,
    localPath,
    true,
    relinkPreview.candidateHash,
    relinkPreview.sourceRevision,
  );
  assert.notEqual(relinkOpened.source.sourceId, relinkPlaceholder.sourceId);
  const allAfterRelink = (await ipc.getBootstrapState()).works.flatMap((w) => w.editions.flatMap((e) => e.sources));
  assert.equal(allAfterRelink.some((s) => s.sourceId === relinkPlaceholder.sourceId), false);
  // Rescanning both hrefs under the same account skips both (0 imported, 2 skipped) via alias tracking,
  // and the bookstore UI helper recognizes the merged alias as imported.
  const sameAccountRescan = await ipc.batchImportWebdavRecords(accountId, null, [
    { href: "coastal-night-train.epub", displayName: "coastal-night-train.epub", contentLength: 12345, etag: '"epub-1"' },
    { href: "copy-coastal-night-train.epub", displayName: "copy-coastal-night-train.epub", contentLength: 12345, etag: '"epub-1"' },
  ]);
  assert.equal(sameAccountRescan.importedCount, 0);
  assert.equal(sameAccountRescan.skippedCount, 2);
  const aliasedEntry: DavDirectoryEntry = {
    ...entries[0],
    href: "copy-coastal-night-train.epub",
    displayName: "copy-coastal-night-train.epub",
  };
  assert.equal(
    importedSource(aliasedEntry, accountId, sameAccountRescan.works)?.sourceId,
    relinkOpened.source.sourceId,
  );
  assert.deepEqual(
    filterSortDavEntries([aliasedEntry], "", "all", "imported", "name-asc", accountId, sameAccountRescan.works).map((e) => e.href),
    ["copy-coastal-night-train.epub"],
  );

  // Reading a surviving source through a known alias preserves its primary DAV binding so rescanning
  // both the original href and the alias still returns 0 imported / 2 skipped.
  const aliasReadAccount = "dav-alias-read-keep-primary";
  await ipc.saveWebdavConfig({
    accountId: aliasReadAccount,
    name: "Alias Read",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books-alias-read.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });
  const aliasReadEntries = [
    { href: "primary-coastal.epub", displayName: "primary-coastal.epub", contentLength: 12345, etag: '"epub-1"' },
    { href: "coastal-night-train.epub", displayName: "coastal-night-train.epub", contentLength: 12345, etag: '"epub-1"' },
  ];
  const aliasImported = await ipc.batchImportWebdavRecords(aliasReadAccount, null, aliasReadEntries);
  const aliasSources = aliasImported.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .filter((s) => s.davAccountId === aliasReadAccount);
  const primarySrc = aliasSources.find((s) => s.davHref === "primary-coastal.epub")!;
  const secondarySrc = aliasSources.find((s) => s.davHref === "coastal-night-train.epub")!;
  const pPrimary = await ipc.relinkLocalSourceFile(primarySrc.sourceId, localPath);
  await ipc.relinkLocalSourceFile(primarySrc.sourceId, localPath, true, pPrimary.candidateHash, pPrimary.sourceRevision);
  const pSecondary = await ipc.relinkLocalSourceFile(secondarySrc.sourceId, localPath);
  await ipc.relinkLocalSourceFile(secondarySrc.sourceId, localPath, true, pSecondary.candidateHash, pSecondary.sourceRevision);
  // Now open the merged alias ("coastal-night-train.epub") against the surviving primary source.
  const openedViaAlias = await ipc.cacheWebdavBook({
    accountId: aliasReadAccount,
    href: "coastal-night-train.epub",
    requestId: "req-open-known-alias",
    sourceId: primarySrc.sourceId,
  });
  assert.equal(openedViaAlias.confirmationRequired, false);
  const rescanAfterAliasOpen = await ipc.batchImportWebdavRecords(aliasReadAccount, null, aliasReadEntries);
  assert.equal(rescanAfterAliasOpen.importedCount, 0);
  assert.equal(rescanAfterAliasOpen.skippedCount, 2);

  // Chained merges A -> B -> C preserve all earlier aliases onto C (0 imported / 3 skipped on rescan).
  const chainAccountId = "dav-chain-alias";
  await ipc.saveWebdavConfig({
    accountId: chainAccountId,
    name: "Chain Alias",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books-chain.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });
  const chainEntries = [
    { href: "chain-a.epub", displayName: "chain-a.epub", contentLength: null },
    { href: "chain-b.epub", displayName: "chain-b.epub", contentLength: null },
    { href: "chain-c.epub", displayName: "chain-c.epub", contentLength: null },
  ];
  const chainPath = "/chain/identical-book.epub";
  const chainImported = await ipc.batchImportWebdavRecords(chainAccountId, null, chainEntries);
  const chainSources = chainImported.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .filter((s) => s.davAccountId === chainAccountId);
  assert.equal(chainSources.length, 3);
  const [chainA, chainB, chainC] = chainEntries.map((item) => chainSources.find((s) => s.davHref === item.href)!);
  // Pre-seed an alias on chainB (simulating A -> B) and merge B into C after materializing C.
  const cPreview = await ipc.relinkLocalSourceFile(chainC.sourceId, chainPath);
  await ipc.relinkLocalSourceFile(chainC.sourceId, chainPath, true, cPreview.candidateHash, cPreview.sourceRevision);
  for (const ph of [chainA, chainB]) {
    const p = await ipc.relinkLocalSourceFile(ph.sourceId, chainPath);
    await ipc.relinkLocalSourceFile(ph.sourceId, chainPath, true, p.candidateHash, p.sourceRevision);
  }
  const chainRescan = await ipc.batchImportWebdavRecords(chainAccountId, null, chainEntries);
  assert.equal(chainRescan.importedCount, 0);
  assert.equal(chainRescan.skippedCount, 3);
  for (const item of chainEntries) {
    assert.equal(
      importedSource({ ...entries[0], href: item.href, displayName: item.displayName }, chainAccountId, chainRescan.works)?.sourceId,
      chainC.sourceId,
    );
  }
  // Direct unit check of chained alias retargeting A -> B -> C via deduplicateMockPlaceholder.
  const chainWorks: WorkSummary[] = [
    { workId: "wc", title: "C", author: "", status: "reading", editions: [{ editionId: "ec", workId: "wc", label: "原版", sources: [{ sourceId: "sc", workId: "wc", editionId: "ec", providerId: "local-epub", identityKey: "ic", title: "C", author: "", url: "/c.epub", directionPref: "auto", fileHash: "h-chain", davAccountId: "acct-c", davHref: "c.epub" }] }] },
    { workId: "wb", title: "B", author: "", status: "unread", editions: [{ editionId: "eb", workId: "wb", label: "原版", sources: [{ sourceId: "sb", workId: "wb", editionId: "eb", providerId: "local-epub", identityKey: "ib", title: "B", author: "", url: "", directionPref: "auto", davAccountId: "acct-c", davHref: "b.epub", davAliases: [{ accountId: "acct-c", href: "a.epub" }], contentMissing: true, metadataPlaceholder: true }] }] },
  ];
  const mergedC = deduplicateMockPlaceholder(
    chainWorks,
    chainWorks[1].editions[0].sources[0],
    { ...inspected.inspection, fileHash: "h-chain" },
    "/c.epub",
  );
  assert.equal(mergedC?.sourceId, "sc");
  assert.deepEqual(
    mergedC?.davAliases?.map((a) => a.href).sort(),
    ["a.epub", "b.epub"],
  );

  // Materializing a missing survivor via deduplicateMockPlaceholder refreshes fileSize and detectedDirection.
  const missingSurvivor: SourceRecord = {
    sourceId: "s-missing-survivor", workId: "w-surv", editionId: "e-surv", providerId: "local-epub",
    identityKey: "isbn:surv", title: "Survivor", author: "", url: "", directionPref: "auto",
    fileHash: "hash-sync-1", fileSize: 7, contentMissing: true, metadataPlaceholder: false,
  };
  const redundantPlaceholder: SourceRecord = {
    sourceId: "s-placeholder-dup", workId: "w-dup", editionId: "e-dup", providerId: "local-epub",
    identityKey: "webdav:a:dup.epub", title: "Dup", author: "", url: "", directionPref: "auto",
    contentMissing: true, metadataPlaceholder: true,
  };
  const dedupWorks: WorkSummary[] = [
    { workId: "w-dup", title: "Dup", author: "", status: "unread", editions: [{ editionId: "e-dup", workId: "w-dup", label: "原版", sources: [redundantPlaceholder] }] },
    { workId: "w-surv", title: "Survivor", author: "", status: "reading", editions: [{ editionId: "e-surv", workId: "w-surv", label: "原版", sources: [missingSurvivor] }] },
  ];
  const materializedSurvivor = deduplicateMockPlaceholder(
    dedupWorks,
    redundantPlaceholder,
    { ...inspected.inspection, fileHash: "hash-sync-1", fileSize: 100, detectedDirection: "vertical-rl" },
    "/local/survivor.epub",
  );
  assert.equal(materializedSurvivor?.sourceId, "s-missing-survivor");
  assert.equal(materializedSurvivor?.contentMissing, false);
  assert.equal(materializedSurvivor?.fileSize, 100);
  assert.equal(materializedSurvivor?.detectedDirection, "vertical-rl");
  assert.equal(dedupWorks.length, 1);

  // Deduplicating a WebDAV placeholder against a healthy unbound local survivor transfers the DAV
  // binding while keeping the survivor's readable local file path intact.
  const healthySurvivor: SourceRecord = {
    sourceId: "s-healthy-local", workId: "w-healthy", editionId: "e-healthy", providerId: "local-epub",
    identityKey: "isbn:healthy", title: "Healthy", author: "", url: "/local/healthy.epub", directionPref: "auto",
    fileHash: "hash-healthy-1", fileSize: 200, contentMissing: false, metadataPlaceholder: false,
  };
  const healthyPlaceholder: SourceRecord = {
    sourceId: "s-placeholder-healthy", workId: "w-ph", editionId: "e-ph", providerId: "local-epub",
    identityKey: "webdav:a:healthy.epub", title: "Healthy", author: "", url: "", directionPref: "auto",
    davAccountId: "acct-healthy", davHref: "healthy.epub", contentMissing: true, metadataPlaceholder: true,
  };
  const healthyWorks: WorkSummary[] = [
    { workId: "w-ph", title: "Healthy", author: "", status: "unread", editions: [{ editionId: "e-ph", workId: "w-ph", label: "原版", sources: [healthyPlaceholder] }] },
    { workId: "w-healthy", title: "Healthy", author: "", status: "reading", editions: [{ editionId: "e-healthy", workId: "w-healthy", label: "原版", sources: [healthySurvivor] }] },
  ];
  const boundHealthy = deduplicateMockPlaceholder(
    healthyWorks,
    healthyPlaceholder,
    { ...inspected.inspection, fileHash: "hash-healthy-1", fileSize: 200 },
    "mock://dav/healthy.epub",
    { accountId: "acct-healthy", href: "healthy.epub" },
  );
  assert.equal(boundHealthy?.sourceId, "s-healthy-local");
  assert.equal(boundHealthy?.url, "/local/healthy.epub");
  assert.equal(boundHealthy?.davAccountId, "acct-healthy");
  assert.equal(boundHealthy?.davHref, "healthy.epub");
  assert.equal(healthyWorks.length, 1);

  // Confirmed local relink (no explicit binding) transfers the placeholder's stored DAV binding
  // onto an unbound healthy survivor so reimporting the same href is skipped.
  const localRelinkAccountId = "dav-local-relink-binding";
  await ipc.saveWebdavConfig({
    accountId: localRelinkAccountId,
    name: "Local Relink Binding",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });
  const uniqueLocalPath = "/local-relink-unique/unique-copy.epub";
  const uniqueInspected = await ipc.inspectLocalFile(uniqueLocalPath);
  await ipc.upsertSourceAndPosition({
    providerId: "local-epub",
    identityKey: "unique-local-relink-book",
    title: "Unique Local",
    author: "",
    url: uniqueLocalPath,
    fileHash: uniqueInspected.inspection.fileHash,
    relation: "separate",
  });
  const relinkEntries = [{ href: "unique-copy.epub", displayName: "unique-copy.epub", contentLength: null }];
  const uniqueImported = await ipc.batchImportWebdavRecords(localRelinkAccountId, null, relinkEntries);
  const uniquePlaceholder = uniqueImported.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .find((s) => s.davAccountId === localRelinkAccountId && s.davHref === "unique-copy.epub");
  assert.ok(uniquePlaceholder);
  const uniquePreview = await ipc.relinkLocalSourceFile(uniquePlaceholder.sourceId, uniqueLocalPath);
  const uniqueRelinked = await ipc.relinkLocalSourceFile(
    uniquePlaceholder.sourceId,
    uniqueLocalPath,
    true,
    uniquePreview.candidateHash,
    uniquePreview.sourceRevision,
  );
  assert.equal(uniqueRelinked.source.url, uniqueLocalPath);
  assert.equal(uniqueRelinked.source.davAccountId, localRelinkAccountId);
  assert.equal(uniqueRelinked.source.davHref, "unique-copy.epub");
  const reimported = await ipc.batchImportWebdavRecords(localRelinkAccountId, null, relinkEntries);
  assert.equal(reimported.importedCount, 0);
  assert.equal(reimported.skippedCount, 1);

  // A second WebDAV account relinking the same local file keeps its own binding so rescanning it skips cleanly.
  const secondAccountId = "dav-local-relink-binding-b";
  await ipc.saveWebdavConfig({
    accountId: secondAccountId,
    name: "Local Relink Binding B",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books-b.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });
  const secondImported = await ipc.batchImportWebdavRecords(secondAccountId, null, relinkEntries);
  const secondPlaceholder = secondImported.works
    .flatMap((w) => w.editions.flatMap((e) => e.sources))
    .find((s) => s.davAccountId === secondAccountId && s.davHref === "unique-copy.epub");
  assert.ok(secondPlaceholder);
  const secondPreview = await ipc.relinkLocalSourceFile(secondPlaceholder.sourceId, uniqueLocalPath);
  const secondRelinked = await ipc.relinkLocalSourceFile(
    secondPlaceholder.sourceId,
    uniqueLocalPath,
    true,
    secondPreview.candidateHash,
    secondPreview.sourceRevision,
  );
  assert.equal(secondRelinked.source.sourceId, secondPlaceholder.sourceId);
  assert.equal(secondRelinked.source.davAccountId, secondAccountId);
  const secondReimported = await ipc.batchImportWebdavRecords(secondAccountId, null, relinkEntries);
  assert.equal(secondReimported.importedCount, 0);
  assert.equal(secondReimported.skippedCount, 1);

  // A cached book in a second WebDAV account matching only another account's file_hash still imports
  // for the second account so its bookstore marks it as imported.
  const cachedOtherAccount = "dav-cached-second-account";
  await ipc.saveWebdavConfig({
    accountId: cachedOtherAccount,
    name: "Cached Second Account",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books-cached-b.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });
  await ipc.cacheWebdavBook({
    accountId: cachedOtherAccount,
    href: "coastal-night-train.epub",
    requestId: "req-cache-second-acct",
  });
  const cachedSecondImport = await ipc.batchImportWebdavRecords(cachedOtherAccount, null, [
    { href: "coastal-night-train.epub", displayName: "coastal-night-train.epub", contentLength: 12345, etag: '"epub-1"' },
  ]);
  assert.equal(cachedSecondImport.importedCount, 1);
  assert.equal(cachedSecondImport.skippedCount, 0);
  assert.ok(
    importedSource(
      { ...entries[0], href: "coastal-night-train.epub", displayName: "coastal-night-train.epub" },
      cachedOtherAccount,
      cachedSecondImport.works,
    ),
  );

  // Offline cached directory snapshot recomputes live local cache flags for recently downloaded books.
  const offlineDirAccount = "dav-offline-cache-flags";
  await ipc.saveWebdavConfig({
    accountId: offlineDirAccount,
    name: "Offline Flags",
    purpose: "books",
    preset: "custom",
    baseUrl: "https://books-offline.example.test/dav/",
    bookRootHref: "/",
    syncHref: "",
    username: "reader",
    secret: "pw",
  });
  await ipc.listWebdavDirectory(offlineDirAccount, "");
  const dl = await ipc.cacheWebdavBook({ accountId: offlineDirAccount, href: "coastal-night-train.epub", requestId: "req-offline-flag" });
  const cachedDir = await ipc.getCachedWebdavDirectory(offlineDirAccount, "");
  const cachedItem = cachedDir?.entries.find((e) => e.href === "coastal-night-train.epub");
  assert.equal(cachedItem?.cached, true);
  assert.equal(cachedItem?.stale, false);
  assert.equal(cachedItem?.cachedAt, dl.cached.entry.cachedAt);
  assert.equal(cachedItem?.localSha256, dl.cached.entry.sha256);
  // After an offline failed refresh, getCachedWebdavDirectory reflects the stale transition too.
  await ipc.setSyncOffline(true);
  try {
    await ipc.cacheWebdavBook({
      accountId: offlineDirAccount,
      href: "coastal-night-train.epub",
      requestId: "req-offline-stale",
      forceRefresh: true,
    });
    const staleDir = await ipc.getCachedWebdavDirectory(offlineDirAccount, "");
    const staleItem = staleDir?.entries.find((e) => e.href === "coastal-night-train.epub");
    assert.equal(staleItem?.cached, true);
    assert.equal(staleItem?.stale, true);
    assert.equal(staleItem?.cachedAt, dl.cached.entry.cachedAt);
    assert.equal(staleItem?.localSha256, dl.cached.entry.sha256);
  } finally {
    await ipc.setSyncOffline(false);
  }
});

test("same-directory refresh marks retained entries as cached until live listing resolves", async () => {
  const sourceText = fs.readFileSync(path.join(process.cwd(), "src/screens/WebDavScreen.tsx"), "utf8");
  const slice = (start: string, end: string) => {
    const from = sourceText.indexOf(start);
    const to = sourceText.indexOf(end, from);
    assert.ok(from >= 0 && to > from, `expected ${start}..${end}`);
    return sourceText.slice(from, to);
  };
  const body = slice("  async function browse(", "  createEffect(") + slice("  async function download(", "  const visibleEntries");
  const entry: DavDirectoryEntry = {
    href: "book.txt", displayName: "book.txt", isCollection: false, contentLength: 4096,
    etag: null, contentType: null, lastModified: null, cached: false, stale: false, cachedAt: null, localSha256: null,
  };
  let fromCache = false;
  let isLoading = false;
  let currentEntries: DavDirectoryEntry[] = [entry];
  let resolveLive!: (listing: { href: string; entries: DavDirectoryEntry[]; collectionGeneration: number }) => void;
  const capturedInputs: Array<{ fromCachedListing?: boolean }> = [];
  const noop = () => undefined;
  const env = {
    browsedAccountId: "a",
    browsing: { begin: () => () => true },
    downloads: { begin: () => () => true },
    batchOperation: { begin: () => () => true },
    selectedAccount: () => ({ accountId: "a" }),
    normalizeDavDirHref,
    isSupportedBookEntry,
    href: () => "",
    setHref: noop,
    entries: () => currentEntries,
    setEntries: (next: DavDirectoryEntry[] | ((prev: DavDirectoryEntry[]) => DavDirectoryEntry[])) => {
      currentEntries = typeof next === "function" ? next(currentEntries) : next;
    },
    setListingGeneration: noop,
    listingFromCache: () => fromCache,
    setListingFromCache: (v: boolean) => { fromCache = v; },
    loading: () => isLoading,
    setLoading: (v: boolean) => { isLoading = v; },
    downloadBusy: () => false,
    setDownloadBusy: noop,
    setScanning: noop,
    setPending: noop,
    setSelectedHrefs: noop,
    setListingError: noop,
    setDownloadError: noop,
    setDownloadWarning: noop,
    setDownloadNotice: noop,
    setCacheWarning: noop,
    refreshDisplayedCacheFlags: noop,
    formatOversizedCacheWarning: () => "",
    formatCacheBytes: () => "",
    setAttempt: noop,
    state: { screen: "webdav", bindSourceId: null },
    ipc: {
      getCachedWebdavDirectory: () => new Promise(() => undefined),
      listWebdavDirectory: () => new Promise((resolve) => { resolveLive = resolve; }),
    },
    davReadOptions: (e: DavDirectoryEntry) => ({ expectedSize: e.contentLength, expectedEtag: e.etag }),
    actions: {
      cacheBook: async (input: { fromCachedListing?: boolean }) => {
        capturedInputs.push(input);
        throw new Error("captured");
      },
    },
  };
  const fn = Function(...Object.keys(env), `${stripTypeScriptTypes(body)}; return { browse, download };`) as (
    ...args: unknown[]
  ) => { browse: (a: string, d: string) => Promise<void>; download: (e: DavDirectoryEntry, act: string) => Promise<void> };
  const api = fn(...Object.values(env));

  // Start same-directory refresh while both network and cache reads are still pending.
  const refreshPromise = api.browse("a", "");
  assert.equal(fromCache, true);
  await api.download(entry, "read");
  assert.equal(capturedInputs[0]?.fromCachedListing, true);

  // Once the live listing resolves, subsequent clicks are treated as live again.
  resolveLive({ href: "", entries: [entry], collectionGeneration: 1 });
  await refreshPromise;
  assert.equal(fromCache, false);
  await api.download(entry, "read");
  assert.equal(capturedInputs[1]?.fromCachedListing, false);
});
