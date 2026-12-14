import type { CacheWebDavBookInput, RecoveryPreview } from "../types";
import {
  downscaleCoverDataUrl,
  ensurePdfCoverThumbnailForSource,
  workCoverSrc,
} from "../coverThumbnail";
import { createEffect, createMemo, createSignal, createStore, flush, For, onCleanup, Show, useContext } from "solid-js";
import { BookCacheProgress } from "../components/BookCacheProgress";
import { ipc, type DavAccountPublic, type DavDirectoryEntry, type DavPreset, type SaveDavAccountInput } from "../ipc";
import { applyDavCacheResult, buildNextcloudDavUrl, confirmRecovery, createOperationScope, davReadOptions, NEXTCLOUD_URL_PLACEHOLDER, OFFLINE_BOOK_NOTICE, validateCustomDavUrl } from "../stage3-helpers";
import { AppStoreContext } from "../state/appStore";
import { buildImportedSourceMap, filterSortDavEntries, isSupportedBookEntry, normalizeDavDirHref, normalizeDavHref, selectableHrefs, shouldCancelLongPress, toggleHrefSelection, type DavFormatFilter, type DavLocalFilter, type DavSort } from "../webdav-helpers";

function accountFields(account?: DavAccountPublic): SaveDavAccountInput {
  return {
    accountId: account?.accountId ?? "",
    name: account?.name ?? "WebDAV 書庫",
    purpose: "books",
    preset: account?.preset ?? "nextcloud",
    baseUrl: account?.baseUrl ?? "",
    bookRootHref: account?.bookRootHref ?? "/",
    syncHref: "",
    username: account?.username ?? "",
    secret: "",
    clearSecret: false,
  };
}

const OLD_CACHE_NOTICE = "已保留可閱讀的舊快取。";
const BOOK_EXTENSION = /\.(epub|pdf|txt)$/iu;
function pathLabel(segment: string) {
  try { return decodeURIComponent(segment); } catch { return segment; }
}

export function WebDavScreen() {
  const [state, actions] = useContext(AppStoreContext);
  const binding = createMemo(() => state.boot.works
    .flatMap((work) => work.editions.flatMap((edition) => edition.sources))
    .find((source) => source.sourceId === state.bindSourceId));
  const [selected, setSelected] = createSignal<string | null>(null);
  const selectedAccount = createMemo(() => selected() === "" ? undefined
    : state.bookAccounts.find((item) => item.accountId === (selected() ?? binding()?.davAccountId))
      ?? state.bookAccounts[0]);
  const [form, setForm] = createStore(accountFields());
  const [href, setHref] = createSignal("");
  const [entries, setEntries] = createSignal<DavDirectoryEntry[]>([]);
  const [listingGeneration, setListingGeneration] = createSignal<number | null>(null);
  const [listingFromCache, setListingFromCache] = createSignal(false);
  const [search, setSearch] = createSignal("");
  const [formatFilter, setFormatFilter] = createSignal<DavFormatFilter>("all");
  const [localFilter, setLocalFilter] = createSignal<DavLocalFilter>("all");
  const [sort, setSort] = createSignal<DavSort>("name-asc");
  const [multiSelect, setMultiSelect] = createSignal(false);
  const [selectedHrefs, setSelectedHrefs] = createSignal<string[]>([]);
  const [scanning, setScanning] = createSignal(false);
  const [scanPath, setScanPath] = createSignal("");
  let holdTimer: ReturnType<typeof setTimeout> | undefined;
  let suppressTimer: ReturnType<typeof setTimeout> | undefined;
  let holdOrigin: { x: number; y: number } | undefined;
  let longPressActive = false;
  let suppressClick = false;
  let browsedAccountId = "";
  const [loading, setLoading] = createSignal(false);
  const [accountBusy, setAccountBusy] = createSignal(false);
  const [testingConnection, setTestingConnection] = createSignal(false);
  const [accountMessage, setAccountMessage] = createSignal("");
  const [accountError, setAccountError] = createSignal("");
  const [listingError, setListingError] = createSignal("");
  const [downloadError, setDownloadError] = createSignal("");
  const [downloadNotice, setDownloadNotice] = createSignal("");
  const [downloadBusy, setDownloadBusy] = createSignal(false);
  type Attempt = { entry: DavDirectoryEntry; action: "import" | "refresh" | "read"; sourceId?: string | null };
  type DavRequest = Omit<CacheWebDavBookInput, "requestId">;
  type PendingRecovery = { input: DavRequest; preview: RecoveryPreview };
  const [attempt, setAttempt] = createSignal<Attempt | null>(null);
  const [pending, setPending] = createSignal<PendingRecovery | null>(null);
  const preview = createMemo(() => {
    try {
      if (form.preset === "nextcloud") return buildNextcloudDavUrl(form.baseUrl.trim(), form.username);
      const url = validateCustomDavUrl(form.baseUrl.trim(), Boolean(form.username || form.secret));
      if (!url.pathname.endsWith("/")) url.pathname += "/";
      return url.href;
    } catch {
      return "";
    }
  });
  const crumbs = createMemo(() => {
    const segments = href().split("/").filter(Boolean);
    return segments.map((segment, index) => ({
      label: pathLabel(segment),
      href: segments.slice(0, index + 1).join("/") + "/",
    }));
  });
  const browsing = createOperationScope();
  const accountOperation = createOperationScope();
  const connectionTest = createOperationScope();
  const downloads = createOperationScope();
  const batchOperation = createOperationScope();
  onCleanup(() => {
    clearTimeout(holdTimer);
    clearTimeout(suppressTimer);
    browsing.dispose();
    accountOperation.dispose();
    connectionTest.dispose();
    downloads.dispose();
    batchOperation.dispose();
  });

  async function browse(accountId: string, directory: string) {
    const isCurrent = browsing.begin(() => selectedAccount()?.accountId === accountId);
    const sameDirectory = browsedAccountId === accountId && normalizeDavDirHref(href()) === normalizeDavDirHref(directory);
    browsedAccountId = accountId;
    setPending(null);
    setSelectedHrefs([]);
    if (!sameDirectory) {
      downloads.begin();
      setDownloadBusy(false);
      batchOperation.begin();
      setScanning(false);
      setHref(directory);
      setEntries([]);
      setListingGeneration(null);
      setListingFromCache(false);
    } else if (entries().length > 0) {
      setListingFromCache(true);
    }
    setLoading(true);
    setListingError("");
    let liveLoaded = false;
    let cachedLoaded = false;
    void ipc.getCachedWebdavDirectory(accountId, directory).then((listing) => {
      if (isCurrent() && listing && !liveLoaded) {
        cachedLoaded = true;
        setHref(listing.href);
        setListingGeneration(listing.collectionGeneration ?? null);
        setListingFromCache(true);
        setEntries(listing.entries.filter(isSupportedBookEntry));
      }
    }).catch(() => undefined);
    try {
      const listing = await ipc.listWebdavDirectory(accountId, directory);
      if (!isCurrent()) return;
      liveLoaded = true;
      setHref(listing.href);
      setListingGeneration(listing.collectionGeneration ?? null);
      setListingFromCache(false);
      setEntries(listing.entries.filter(isSupportedBookEntry));
    } catch (error) {
      if (isCurrent()) {
        if (cachedLoaded || (sameDirectory && entries().length > 0)) {
          setListingFromCache(true);
          setListingError(`背景更新失敗，繼續顯示裝置上的清單：${String(error)}`);
        } else {
          setListingError(String(error));
        }
      }
    } finally {
      if (isCurrent()) setLoading(false);
    }
  }

  createEffect(
    () => ({ account: selectedAccount(), selected: selected() }),
    (selection) => {
      connectionTest.begin();
      setTestingConnection(false);
      setAccountMessage("");
      setAccountError("");
      setForm((draft) => { Object.assign(draft, accountFields(selection.account)); });
      setHref("");
      setEntries([]);
      setListingGeneration(null);
      setListingFromCache(false);
      setLoading(false);
      setListingError("");
      setDownloadError("");
      setDownloadNotice("");
      setAttempt(null);
      browsedAccountId = "";
      browsing.begin();
      downloads.begin();
      batchOperation.begin();
      setScanning(false);
      setMultiSelect(false);
      setSelectedHrefs([]);
      setDownloadBusy(false);
      setPending(null);
      if (selection.account) void browse(selection.account.accountId, "");
    },
  );

  function changePreset(preset: DavPreset) {
    setForm((draft) => {
      if (draft.preset === preset) return;
      draft.preset = preset;
    });
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    const isCurrent = accountOperation.begin();
    setAccountBusy(true);
    setAccountError("");
    setAccountMessage("");
    try {
      const baseUrl = form.baseUrl.trim();
      if (form.preset === "nextcloud") buildNextcloudDavUrl(baseUrl, form.username);
      else validateCustomDavUrl(baseUrl, Boolean(form.username || form.secret));
      const saved = await ipc.saveWebdavConfig({
        ...form, purpose: "books", baseUrl, name: form.name.trim() || "WebDAV 書庫",
        accountId: form.accountId || crypto.randomUUID(),
        bookRootHref: form.bookRootHref.trim(), syncHref: "",
      });
      if (!isCurrent()) return;
      await actions.reloadDavAccounts();
      await actions.reloadState();
      if (!isCurrent()) return;
      setSelected(saved.accountId);
      setForm((draft) => { Object.assign(draft, accountFields(saved)); });
      flush();
      setAccountMessage("已儲存 WebDAV 書庫設定。");
    } catch (error) {
      if (isCurrent()) setAccountError(String(error));
    } finally {
      if (isCurrent()) setAccountBusy(false);
    }
  }

  async function testConnection() {
    const accountId = selectedAccount()?.accountId;
    if (!accountId) return;
    const stillHere = connectionTest.begin(() => selectedAccount()?.accountId === accountId);
    setTestingConnection(true);
    setAccountError("");
    setAccountMessage("");
    try {
      const result = await ipc.testWebdavConnection(accountId);
      if (!stillHere()) return;
      setAccountMessage(`連線成功（HTTP ${result.status}）。`);
    } catch (error) {
      if (stillHere()) setAccountError(String(error));
    } finally {
      if (stillHere()) setTestingConnection(false);
    }
  }

  async function download(entry: DavDirectoryEntry, action: Attempt["action"], recovery?: PendingRecovery, sourceOverride?: string) {
    const account = selectedAccount();
    if (!account || (loading() && !entries().length) || downloadBusy()) return;
    const bindModeSourceId = state.bindSourceId;
    const targetSourceId = recovery?.input.sourceId ?? bindModeSourceId ?? sourceOverride ?? null;
    const isCurrent = downloads.begin();
    const stillHere = () => isCurrent() && state.screen === "webdav" && state.bindSourceId === bindModeSourceId;
    if (!recovery) setPending(null);
    setAttempt({ entry, action, sourceId: targetSourceId });
    setDownloadBusy(true);
    setDownloadError("");
    setDownloadNotice("");
    try {
      const base: DavRequest = {
        accountId: account.accountId, href: entry.href, sourceId: targetSourceId,
        fromCachedListing: listingFromCache() || loading(),
        ...davReadOptions(entry, action === "refresh"),
      };
      const input = recovery?.input ?? base;
      const response = await actions.cacheBook({ ...input, ...(recovery ? confirmRecovery(recovery.preview) : {}) });
      if (response.works) actions.updateWorks(response.works);
      if (!stillHere()) return;

      const recordCache = (result: typeof response) => {
        const local = result.cached.entry;
        setEntries((values) => values.map((item) => item.href === entry.href
          ? applyDavCacheResult(item, local) : item));
        if (local.stale) setDownloadNotice(action === "read" ? OFFLINE_BOOK_NOTICE : OLD_CACHE_NOTICE);
        return local;
      };
      const local = recordCache(response);
      if (input.sourceId) {
        if (response.confirmationRequired) {
          setPending({ input, preview: response });
          return;
        }
        setPending(null);
        if (local.stale) actions.setNotice(OFFLINE_BOOK_NOTICE);
        await actions.openBoundBook(input.sourceId, response);
        return;
      }
      if (action === "refresh") {
        setDownloadNotice(local.stale ? "更新失敗，已保留可閱讀的舊快取。" : "書檔快取已更新。");
        return;
      }
      if (action === "read") {
        const exact = response.candidates.filter((candidate) => candidate.kind === "exact-source-hash" && candidate.sourceId);
        if (exact.length === 1 && exact[0].sourceId) {
          const match = state.boot.works.flatMap((work) => work.editions.flatMap((edition) => edition.sources))
            .find((source) => source.sourceId === exact[0].sourceId);
          if (match && !match.contentMissing && match.url === local.path) {
            if (local.stale) actions.setNotice(OFFLINE_BOOK_NOTICE);
            await actions.openLocalReaderForSource(match);
            return;
          }
          if (match) {
            const linkInput = { ...base, sourceId: match.sourceId };
            const linked = await actions.cacheBook(linkInput);
            if (linked.works) actions.updateWorks(linked.works);
            if (!stillHere()) return;
            const linkedCache = recordCache(linked);
            if (linked.confirmationRequired) {
              setPending({ input: linkInput, preview: linked });
              return;
            }
            if (linkedCache.stale) actions.setNotice(OFFLINE_BOOK_NOTICE);
            await actions.openBoundBook(match.sourceId, linked);
            return;
          }
        }
        if (!response.candidates.length) {
          const book = response.inspection;
          const title = book.title || entry.displayName.replace(BOOK_EXTENSION, "");
          const compactCover = await downscaleCoverDataUrl(book.coverDataUrl);
          const works = await ipc.upsertSourceAndPosition({
            providerId: book.providerId, title, author: book.author ?? "", url: local.path,
            identityKey: book.identityKey || `${book.providerId}:sha256:${book.fileHash.slice(0, 24)}`,
            language: book.language, fileHash: book.fileHash, fileSize: book.fileSize,
            editionLabel: book.editionLabel, detectedDirection: book.detectedDirection,
            directionPref: book.detectedDirection ? "auto" : "vertical-rl",
            seriesName: book.seriesName, volumeNumber: book.volumeNumber, coverDataUrl: compactCover,
            relation: "separate",
          }, { accountId: local.accountId, href: local.href });
          if (!stillHere()) return;
          const pair = works.flatMap((work) => work.editions.flatMap((edition) => edition.sources.map((item) => ({ work, item }))))
            .find(({ item }) => item.url === local.path && item.davHref === local.href);
          if (book.format === "pdf" && pair && !workCoverSrc(pair.work)) {
            void ensurePdfCoverThumbnailForSource(pair.item.sourceId, pair.work.workId, actions.updateWorks);
          }
          if (local.stale) actions.setNotice(OFFLINE_BOOK_NOTICE);
          await actions.completeLocalImport(works, pair?.item ?? null, title);
          return;
        }
      }
      if (action === "read" && local.stale) actions.setNotice(OFFLINE_BOOK_NOTICE);
      actions.inspectCachedBook(response);
    } catch (error) {
      if (stillHere()) setDownloadError(String(error));
    } finally {
      if (isCurrent()) setDownloadBusy(false);
    }
  }

  const visibleEntries = createMemo(() => entries().filter((entry) =>
    entry.isCollection || !binding() || [entry.displayName, pathLabel(entry.href)].some((name) =>
      name.toLowerCase().endsWith("." + binding()?.providerId.slice("local-".length))),
  ));
  const importedByHref = createMemo(() =>
    buildImportedSourceMap(selectedAccount()?.accountId ?? "", state.boot.works),
  );
  const controlledEntries = createMemo(() => {
    const accountId = selectedAccount()?.accountId ?? "";
    return filterSortDavEntries(visibleEntries(), search(), formatFilter(), localFilter(), sort(), accountId, state.boot.works, importedByHref());
  });
  function activateEntry(entry: DavDirectoryEntry) {
    if (suppressClick) { suppressClick = false; return; }
    if (multiSelect()) {
      if (!entry.isCollection) setSelectedHrefs((items) => toggleHrefSelection(items, entry.href));
      return;
    }
    if (entry.isCollection) {
      if (downloadBusy()) return;
      void browse(selectedAccount()!.accountId, entry.href);
    } else {
      void download(entry, "read", undefined, binding() ? undefined
        : importedByHref().get(normalizeDavHref(entry.href))?.sourceId);
    }
  }
  function startHold(event: PointerEvent, entry: DavDirectoryEntry) {
    if (event.target instanceof Element && event.target.closest("button, input")) return;
    holdOrigin = { x: event.clientX, y: event.clientY };
    longPressActive = false;
    clearTimeout(holdTimer);
    clearTimeout(suppressTimer);
    holdTimer = setTimeout(() => {
      longPressActive = true;
      suppressClick = true;
      setMultiSelect(true);
      if (!entry.isCollection) setSelectedHrefs((items) => items.includes(entry.href) ? items : [...items, entry.href]);
    }, 450);
  }
  function moveHold(event: PointerEvent) {
    if (holdOrigin && shouldCancelLongPress(holdOrigin, { x: event.clientX, y: event.clientY })) clearTimeout(holdTimer);
  }
  function endHold() {
    clearTimeout(holdTimer);
    holdOrigin = undefined;
    if (longPressActive) {
      longPressActive = false;
      clearTimeout(suppressTimer);
      suppressTimer = setTimeout(() => { suppressClick = false; }, 400);
    }
  }
  async function batchImport(entriesToImport?: DavDirectoryEntry[]) {
    const accountId = selectedAccount()?.accountId;
    if (!accountId || scanning()) return;
    const originDir = normalizeDavDirHref(href());
    const isCurrent = batchOperation.begin(() => selectedAccount()?.accountId === accountId && normalizeDavDirHref(href()) === originDir);
    setScanning(true);
    setListingError("");
    try {
      const entriesArg = entriesToImport?.map((entry) => ({ href: entry.href, displayName: entry.displayName, contentLength: entry.contentLength, etag: entry.etag }));
      const expectedGen = entriesToImport ? listingGeneration() : null;
      const result = await ipc.batchImportWebdavRecords(accountId, entriesToImport ? null : normalizeDavHref(scanPath() || href()), entriesArg, expectedGen);
      actions.updateWorks(result.works);
      if (!isCurrent()) return;
      setAccountMessage(`掃描 ${result.scannedCount} 項，匯入 ${result.importedCount} 本，略過 ${result.skippedCount} 本。`);
      if (result.failed.length) setListingError(result.failed.map((item) => `${item.href}: ${item.error}`).join("\n"));
      setMultiSelect(false);
      setSelectedHrefs([]);
    } catch (error) {
      if (isCurrent()) setListingError(String(error));
    } finally {
      if (isCurrent()) setScanning(false);
    }
  }

  return (
    <div class="stack stage3">
      <h1 class="serif">WebDAV 書庫</h1>
      <Show when={binding()}>
        {(source) => (
          <div class="panel row-actions">
            <span>選擇書檔以連結《{source().title}》，原有閱讀位置會保留。</span>
            <button type="button" class="btn quiet" onClick={() => actions.browseForSource(null)}>取消連結</button>
          </div>
        )}
      </Show>
      <Show when={pending()}>
        {(recovery) => (
          <div class="panel">
            <p class="alert" role="alert"><strong>{attempt()?.entry.displayName}</strong>{" "}此書檔與原有來源或上次預覽不同。連結會保留原有閱讀錨點，還原精準度可能降低。</p>
            <div class="row-actions">
              <button type="button" class="btn primary" disabled={downloadBusy()} onClick={() => {
                const current = attempt();
                if (current) void download(current.entry, current.action, recovery());
              }}>確認連結並繼續</button>
              <button type="button" class="btn quiet" disabled={downloadBusy()} onClick={() => setPending(null)}>取消</button>
            </div>
          </div>
        )}
      </Show>
      <section class="panel" aria-label="WebDAV 書庫帳戶">
        <div class="heading">
          <h2 class="serif">書庫帳戶設定</h2>
          <Show when={state.bookAccounts.length}>
            <button type="button" class="btn quiet" disabled={accountBusy() || downloadBusy()} onClick={() => setSelected("")}>新增書庫</button>
          </Show>
        </div>
        <p class="meta">僅用於瀏覽與下載書檔，與「同步」頁面的進度／設定同步完全分開。</p>
        <Show when={state.bookAccounts.length}>
          <label class="stage3-field">
            書庫帳戶
            <select value={selectedAccount()?.accountId ?? ""} disabled={accountBusy() || downloadBusy()} onChange={(event) => setSelected(event.currentTarget.value)}>
              <option value="">新書庫帳戶</option>
              <For each={state.bookAccounts}>{(item) => <option value={item.accountId}>{item.name}</option>}</For>
            </select>
          </label>
        </Show>
        <form onSubmit={(event) => void save(event)}>
          <fieldset disabled={accountBusy() || testingConnection() || downloadBusy()}>
            <div class="stage3-fields">
              <label>預設
                <select value={form.preset} onChange={(event) => changePreset(event.currentTarget.value as DavPreset)}>
                  <option value="nextcloud">Nextcloud</option>
                  <option value="custom">自訂 WebDAV</option>
                </select>
              </label>
              <label>書庫名稱
                <input value={form.name} onInput={(event) => setForm((draft) => { draft.name = event.currentTarget.value; })} />
              </label>
              <label>伺服器網址
                <input type="url" value={form.baseUrl} placeholder={form.preset === "nextcloud" ? NEXTCLOUD_URL_PLACEHOLDER : "https://host/dav/"} required
                  onInput={(event) => setForm((draft) => { draft.baseUrl = event.currentTarget.value; })} />
              </label>
              <label>使用者名稱
                <input autocomplete="username" value={form.username} required={form.preset === "nextcloud"}
                  onInput={(event) => setForm((draft) => { draft.username = event.currentTarget.value; })} />
              </label>
              <label>書庫根路徑
                <input value={form.bookRootHref} onInput={(event) => setForm((draft) => { draft.bookRootHref = event.currentTarget.value; })} />
              </label>
              <label>密碼
                <input type="password" autocomplete="off" value={form.secret ?? ""} disabled={form.clearSecret}
                  placeholder={selectedAccount()?.hasCredential ? "已儲存密碼，留空保留" : ""}
                  onInput={(event) => setForm((draft) => { draft.secret = event.currentTarget.value; })} />
              </label>
              <Show when={selectedAccount()?.hasCredential}>
                <label class="stage3-check">
                  <input type="checkbox" checked={form.clearSecret ?? false} onChange={(event) => setForm((draft) => { draft.clearSecret = event.currentTarget.checked; })} />
                  清除已存密碼
                </label>
              </Show>
            </div>
            <Show when={preview()}><p class="meta">書庫 DAV 網址　<code>{preview()}</code></p></Show>
            <div class="row-actions">
              <button type="submit" class="btn primary">儲存書庫設定</button>
              <button type="button" class="btn" disabled={!selectedAccount()} onClick={() => void testConnection()}>測試已儲存的連線</button>
            </div>
          </fieldset>
        </form>
        <Show when={accountMessage()}><p role="status">{accountMessage()}</p></Show>
        <Show when={accountError()}><p class="alert" role="alert">{accountError()}</p></Show>
      </section>

      <Show when={selectedAccount()}>
        {(account) => (
          <section aria-label="遠端書檔">
            <div class="heading">
              <h2 class="serif">遠端書檔</h2>
              <div class="row-actions">
                <button type="button" class="btn quiet" aria-pressed={multiSelect() ? "true" : "false"} onClick={() => { setMultiSelect(!multiSelect()); setSelectedHrefs([]); }}>多選</button>
                <button type="button" class="btn" disabled={loading() || downloadBusy()} onClick={() => void browse(account().accountId, href())}>重新整理</button>
              </div>
            </div>
            <nav class="dav-crumbs" aria-label="書庫路徑">
              <button type="button" class="btn quiet" disabled={downloadBusy()} aria-current={href() ? undefined : "location"}
                onClick={() => void browse(account().accountId, "")}>書庫根目錄</button>
              <For each={crumbs()}>
                {(crumb) => (
                  <>
                    <span aria-hidden="true">/</span>
                    <button type="button" class="btn quiet" disabled={downloadBusy()} aria-current={crumb.href === href() ? "location" : undefined}
                      onClick={() => void browse(account().accountId, crumb.href)}>{crumb.label}</button>
                  </>
                )}
              </For>
            </nav>
            <Show when={loading()}><p class="meta" role="status">{entries().length ? "背景更新中…" : "正在讀取遠端書庫…"}</p></Show>
            <Show when={listingError()}><p class="alert" role="alert">{listingError()}</p></Show>
            <div class="dav-controls">
              <input aria-label="搜尋目前資料夾" placeholder="搜尋名稱或路徑" value={search()} onInput={(event) => setSearch(event.currentTarget.value)} />
              <select aria-label="格式篩選" value={formatFilter()} onChange={(event) => setFormatFilter(event.currentTarget.value as DavFormatFilter)}>
                <option value="all">所有格式</option><option value="folders">資料夾</option><option value="epub">EPUB</option><option value="pdf">PDF</option><option value="txt">TXT</option>
              </select>
              <select aria-label="本機狀態篩選" value={localFilter()} onChange={(event) => setLocalFilter(event.currentTarget.value as DavLocalFilter)}>
                <option value="all">所有狀態</option><option value="cached">已快取</option><option value="uncached">未快取</option><option value="imported">已入庫</option><option value="not-imported">未入庫</option>
              </select>
              <select aria-label="排序" value={sort()} onChange={(event) => setSort(event.currentTarget.value as DavSort)}>
                <option value="name-asc">名稱 A-Z</option><option value="name-desc">名稱 Z-A</option><option value="modified-newest">最近修改</option><option value="modified-oldest">最早修改</option><option value="size-largest">檔案最大</option><option value="size-smallest">檔案最小</option>
              </select>
            </div>
            <div class="row-actions dav-scan">
              <input aria-label="掃描資料夾路徑" placeholder="目前資料夾（或輸入相對路徑）" value={scanPath()} onInput={(event) => setScanPath(event.currentTarget.value)} />
              <button type="button" class="btn quiet" disabled={scanning()} onClick={() => void batchImport()}>{scanning() ? "掃描中…" : "掃描資料夾匯入"}</button>
            </div>
            <Show when={multiSelect()}>
              <div class="dav-selection" role="toolbar" aria-label="批次選取操作">
                <span>已選 {selectedHrefs().length} 項</span>
                <button type="button" class="btn quiet" onClick={() => setSelectedHrefs(selectableHrefs(controlledEntries()))}>全選目前列表</button>
                <button type="button" class="btn quiet" onClick={() => setSelectedHrefs([])}>取消全選</button>
                <button type="button" class="btn primary" disabled={!selectedHrefs().length || scanning()} onClick={() => void batchImport(entries().filter((entry) => !entry.isCollection && selectedHrefs().includes(entry.href)))}>批次匯入書庫紀錄</button>
                <button type="button" class="btn quiet" onClick={() => { setMultiSelect(false); setSelectedHrefs([]); }}>完成</button>
              </div>
            </Show>
            <Show when={!loading() && !controlledEntries().length}><p class="meta">沒有符合條件的書檔。</p></Show>
            <ul class="dav-files">
              <For each={controlledEntries()}>
                {(entry) => (
                  <li class="dav-file" role="button" tabindex="0" aria-pressed={multiSelect() ? (selectedHrefs().includes(entry.href) ? "true" : "false") : undefined} onClick={() => activateEntry(entry)}
                    onKeyDown={(event) => { if (event.target === event.currentTarget && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); activateEntry(entry); } }}
                    onPointerDown={(event) => startHold(event, entry)} onPointerMove={moveHold}
                    onPointerUp={endHold} onPointerCancel={endHold}>
                    <Show when={!entry.isCollection}>
                      <input aria-label={`選擇 ${entry.displayName}`} type="checkbox" checked={selectedHrefs().includes(entry.href)} style={{ display: multiSelect() ? "block" : "none" }}
                        onClick={(event) => event.stopPropagation()} onChange={() => setSelectedHrefs((items) => toggleHrefSelection(items, entry.href))} />
                    </Show>
                    <Show when={entry.isCollection} fallback={
                      <>
                        <div>
                          <strong>{entry.displayName}</strong>
                          <div class="dav-file-meta meta">
                            <span class={["badge", entry.stale && "accent"]}>{entry.stale ? "過期（離線可讀）" : entry.cached ? "已快取" : "未快取"}</span>
                            <Show when={importedByHref().has(normalizeDavHref(entry.href))}><span class="badge">已入庫</span></Show>
                            <span>{entry.contentLength == null ? "大小未知" : `${entry.contentLength.toLocaleString()} B`}</span>
                            <Show when={entry.etag}><code>ETag {entry.etag}</code></Show>
                          </div>
                        </div>
                        <div class="row-actions">
                          <Show when={!binding()} fallback={
                            <button type="button" class="btn primary" disabled={(loading() && !entries().length) || downloadBusy()} onClick={(event) => { event.stopPropagation(); void download(entry, "read"); }}>連結並續讀</button>
                          }>
                            <button type="button" class="btn" disabled={(loading() && !entries().length) || downloadBusy()} onClick={(event) => { event.stopPropagation(); void download(entry, "import", undefined, importedByHref().get(normalizeDavHref(entry.href))?.sourceId); }}>快取並匯入</button>
                            <Show when={entry.cached}>
                              <button type="button" class="btn quiet" disabled={(loading() && !entries().length) || downloadBusy()} onClick={(event) => { event.stopPropagation(); void download(entry, "refresh"); }}>更新快取</button>
                            </Show>
                            <button type="button" class="btn quiet" disabled={(loading() && !entries().length) || downloadBusy()} onClick={(event) => { event.stopPropagation(); void download(entry, "read", undefined, importedByHref().get(normalizeDavHref(entry.href))?.sourceId); }}>直接閱讀</button>
                          </Show>
                        </div>
                        <Show when={attempt()?.entry.href === entry.href && state.cacheProgress?.accountId === account().accountId}>
                          <div class="dav-transfer">
                            <BookCacheProgress progress={state.cacheProgress} />
                            <Show when={downloadNotice()}><p role="status">{downloadNotice()}</p></Show>
                            <Show when={downloadError()}><p class="alert" role="alert">{downloadError()}</p></Show>
                            <Show when={downloadError() || state.cacheProgress?.state === "stale"}>
                              <button type="button" class="btn" disabled={(loading() && !entries().length) || downloadBusy()} onClick={(event) => { event.stopPropagation(); void download(entry, attempt()?.action ?? "import", undefined, attempt()?.sourceId ?? undefined); }}>重試</button>
                            </Show>
                          </div>
                        </Show>
                      </>
                    }><strong>{entry.displayName}　／</strong></Show>
                  </li>
                )}
              </For>
            </ul>
          </section>
        )}
      </Show>
    </div>
  );
}
