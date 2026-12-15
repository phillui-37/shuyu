import { createEffect, createMemo, createSignal, createStore, flush, For, onCleanup, Show, useContext } from "solid-js";
import { SyncConflictDialog } from "../components/SyncConflictDialog";
import { ipc, type DavAccountPublic, type DavPreset, type SaveDavAccountInput } from "../ipc";
import type { ConflictChoice, SyncConflictRecord, SyncNowInput } from "../types";
import {
  buildNextcloudDavUrl,
  createOperationScope,
  NEXTCLOUD_URL_PLACEHOLDER,
  DEFAULT_SYNC_HREF,
  formatSyncConflict,
  parseIpcErrorCode,
  validateCustomDavUrl,
} from "../stage3-helpers";
import { AppStoreContext } from "../state/appStore";

function syncAccountFields(account?: DavAccountPublic): SaveDavAccountInput {
  return {
    accountId: account?.accountId ?? "",
    name: account?.name ?? "WebDAV 同步",
    purpose: "sync",
    preset: account?.preset ?? "nextcloud",
    baseUrl: account?.baseUrl ?? "",
    bookRootHref: "",
    syncHref: account?.syncHref || DEFAULT_SYNC_HREF,
    username: account?.username ?? "",
    secret: "",
    clearSecret: false,
  };
}

export function SyncScreen() {
  const [state, actions] = useContext(AppStoreContext);
  const [directory, setDirectory] = createSignal(state.syncDirectory);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");
  const [selected, setSelected] = createSignal<string | null>(null);
  const [comparisonMessage, setComparisonMessage] = createSignal("");
  const [creatingNew, setCreatingNew] = createSignal(false);
  const [form, setForm] = createStore(syncAccountFields());
  const [configBusy, setConfigBusy] = createSignal(false);
  const [testingConnection, setTestingConnection] = createSignal(false);
  const [configMessage, setConfigMessage] = createSignal("");
  const [configError, setConfigError] = createSignal("");
  const configOperation = createOperationScope();
  const connectionTest = createOperationScope();
  onCleanup(() => {
    configOperation.dispose();
    connectionTest.dispose();
  });

  const conflict = createMemo(() => state.syncState?.conflicts.find((item) => item.conflictId === selected()));
  const activeSyncAccount = createMemo(() => state.syncAccounts.find((item) => item.accountId === state.syncAccountId));
  const selectedSyncAccount = createMemo(() => creatingNew()
    ? undefined
    : activeSyncAccount() ?? state.syncAccounts[0]);

  const syncPreview = createMemo(() => {
    try {
      const base = form.preset === "nextcloud"
        ? buildNextcloudDavUrl(form.baseUrl.trim(), form.username)
        : (() => {
            const url = validateCustomDavUrl(form.baseUrl.trim(), Boolean(form.username || form.secret));
            if (!url.pathname.endsWith("/")) url.pathname += "/";
            return url.href;
          })();
      const path = (form.syncHref.trim() || DEFAULT_SYNC_HREF).replace(/^\/+/u, "");
      if (!path || path.endsWith("/") || /[?#\\]/u.test(path)) return "";
      const baseUrl = new URL(base);
      const resolved = new URL(path, baseUrl);
      if (resolved.origin !== baseUrl.origin || !resolved.pathname.startsWith(baseUrl.pathname)) return "";
      return resolved.href;
    } catch {
      return "";
    }
  });

  createEffect(
    () => ({ account: selectedSyncAccount(), creating: creatingNew() }),
    (selection) => {
      connectionTest.begin();
      setTestingConnection(false);
      setConfigMessage("");
      setConfigError("");
      setForm((draft) => { Object.assign(draft, syncAccountFields(selection.account)); });
    },
  );

  function settings(backend: SyncNowInput["backend"], accountId: string, path = state.syncDirectory) {
    setSelected(null);
    setError("");
    setNotice("");
    actions.setSyncSettings(backend, accountId, path);
  }

  function changePreset(preset: DavPreset) {
    setForm((draft) => {
      if (draft.preset === preset) return;
      draft.preset = preset;
    });
  }

  function copyFromBookAccount() {
    const book = state.bookAccounts[0];
    if (!book) return;
    setForm((draft) => {
      draft.preset = book.preset;
      draft.baseUrl = book.baseUrl;
      draft.username = book.username;
      draft.secret = "";
      draft.clearSecret = false;
    });
    setConfigError("");
    setConfigMessage("已帶入書庫的伺服器與使用者名稱（不會共用帳戶或密碼），請填入密碼並確認同步路徑後儲存。");
  }

  async function saveSyncConfig(event: SubmitEvent) {
    event.preventDefault();
    const isCurrent = configOperation.begin();
    setConfigBusy(true);
    setConfigError("");
    setConfigMessage("");
    try {
      const baseUrl = form.baseUrl.trim();
      if (form.preset === "nextcloud") buildNextcloudDavUrl(baseUrl, form.username);
      else validateCustomDavUrl(baseUrl, Boolean(form.username || form.secret));
      const syncHref = form.syncHref.trim() || DEFAULT_SYNC_HREF;
      if (!syncHref.replace(/^\/+/u, "") || syncHref.endsWith("/")) {
        throw new Error("[invalidDavPath] 請輸入有效的進度同步檔案路徑（不可為資料夾）。");
      }
      const saved = await ipc.saveWebdavConfig({
        ...form,
        purpose: "sync",
        baseUrl,
        name: form.name.trim() || "WebDAV 同步",
        accountId: form.accountId || crypto.randomUUID(),
        bookRootHref: "",
        syncHref,
      });
      if (!isCurrent()) return;
      await actions.reloadDavAccounts();
      if (!isCurrent()) return;
      setCreatingNew(false);
      settings("webdav", saved.accountId);
      setForm((draft) => { Object.assign(draft, syncAccountFields(saved)); });
      flush();
      setConfigMessage("已儲存 WebDAV 同步設定。");
    } catch (err) {
      if (isCurrent()) setConfigError(String(err));
    } finally {
      if (isCurrent()) setConfigBusy(false);
    }
  }

  async function testSyncConnection() {
    const accountId = selectedSyncAccount()?.accountId;
    if (!accountId) return;
    const stillHere = connectionTest.begin(() => selectedSyncAccount()?.accountId === accountId);
    setTestingConnection(true);
    setConfigError("");
    setConfigMessage("");
    try {
      const result = await ipc.testWebdavConnection(accountId);
      if (!stillHere()) return;
      setConfigMessage(`連線成功（HTTP ${result.status}）。`);
    } catch (err) {
      if (stillHere()) setConfigError(String(err));
    } finally {
      if (stillHere()) setTestingConnection(false);
    }
  }

  async function run(operation: "sync" | "offline" | "schema-version" | "upgrade-v2", value?: boolean | number) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      if (operation === "offline") {
        await actions.toggleSyncOffline(value === true);
      } else if (operation === "schema-version") {
        const version = value === 1 ? 1 : 2;
        await actions.setSyncSchemaVersion(version);
        setNotice(
          version === 2
            ? "已切換為同步格式 v2（含全域閱讀設定與逐書翻頁方向）。"
            : "已切換為 v1 相容模式（僅同步書目與進度，相容舊版裝置）。",
        );
      } else if (operation === "upgrade-v2") {
        const migration = await actions.upgradeSyncSchemaV2();
        if (migration.outcome.conflicts.length) {
          setNotice("已升級至 v2，但偵測到衝突，請於下方比較並解決。");
        } else if (migration.backupPath) {
          setNotice(`已備份 v1 快照並完成升級至 v2（備份：${migration.backupPath}）。`);
        } else {
          setNotice("已完成升級遷移至同步格式 v2。");
        }
      } else {
        await actions.syncNow();
        setNotice(state.syncState?.conflicts.length ? "有變更需要比較與解決。" : "同步完成。");
      }
    } catch (err) {
      setError(parseIpcErrorCode(err) === "OFFLINE" ? "目前為離線模式。關閉後即可重試同步。" : String(err));
    } finally {
      setBusy(false);
    }
  }

  async function resolve(current: SyncConflictRecord, choice: ConflictChoice) {
    setBusy(true);
    setComparisonMessage("");
    try {
      if (await actions.resolveConflict(current.conflictId, current.revision, choice)) {
        setComparisonMessage(conflict()
          ? "衝突內容已變更，已重新載入比較。請再次確認要採用的版本。"
          : "這筆衝突已變更或已解決。請回到衝突列表查看最新狀態。");
      } else {
        setSelected(null);
        setNotice("已採用所選版本。");
      }
    } catch (err) {
      setComparisonMessage(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div class="stack stage3">
      <h1 class="serif">同步</h1>
      <section class="panel" aria-label="進度同步設定">
        <div class="stage3-fields">
          <label>同步方式
            <select value={state.syncBackend} disabled={busy() || configBusy()}
              onChange={(event) => settings(event.currentTarget.value as SyncNowInput["backend"], state.syncAccountId)}>
              <option value="webdav">WebDAV 進度同步</option>
              <option value="directory">本機資料夾（測試／共享目錄）</option>
            </select>
          </label>
          <Show when={state.syncBackend === "webdav"} fallback={
            <form class="stage3-directory" onSubmit={(event) => {
              event.preventDefault();
              settings("directory", state.syncAccountId, directory().trim());
            }}>
              <label>本機資料夾
                <input value={directory()} disabled={busy()} onInput={(event) => setDirectory(event.currentTarget.value)} placeholder="預設：資料目錄下的 sync-test-dir" />
              </label>
              <button type="submit" class="btn" disabled={busy() || directory().trim() === state.syncDirectory}>套用路徑</button>
            </form>
          }>
            <label>同步用 WebDAV 設定
              <select value={state.syncAccountId} disabled={busy() || configBusy() || !state.syncAccounts.length}
                onChange={(event) => {
                  setCreatingNew(false);
                  settings("webdav", event.currentTarget.value);
                }}>
                <Show when={!state.syncAccounts.length}><option value="">尚未設定同步帳戶（請於下方新增）</option></Show>
                <For each={state.syncAccounts}>{(account) => <option value={account.accountId}>{account.name}</option>}</For>
              </select>
            </label>
          </Show>
        </div>
        <div class="row-actions">
          <label class="stage3-check">
            <input type="checkbox" checked={state.syncState?.offline ?? false} disabled={busy() || !state.syncState}
              onChange={(event) => void run("offline", event.currentTarget.checked)} />
            離線模式
          </label>
          <button type="button" class="btn primary" disabled={busy() || configBusy() || (state.syncBackend === "webdav" && !activeSyncAccount())
            || (state.syncBackend === "directory" && directory().trim() !== state.syncDirectory)}
            onClick={() => void run("sync")}>立即同步</button>
        </div>
        <Show when={error()}><p class="alert" role="alert">{error()}</p></Show>
        <Show when={busy() || notice()}><p role="status">{busy() ? "正在處理同步…" : notice()}</p></Show>
      </section>

      <Show when={state.syncState}>
        {(summary) => (
          <section class="panel" aria-label="同步格式與升級遷移">
            <h2 class="serif">同步格式與升級遷移</h2>
            <div class="stage3-fields">
              <label>
                同步格式版本
                <select
                  id="sel-sync-schema-version"
                  value={String(summary().schemaVersion ?? 2)}
                  disabled={busy() || configBusy()}
                  onChange={(event) => void run("schema-version", Number(event.currentTarget.value))}
                >
                  <option value="2">v2（標準：進度 + 全域閱讀設定 LWW + 逐書翻頁方向）</option>
                  <option value="1">v1（舊版相容：僅同步書目與進度，不寫入設定欄位）</option>
                </select>
              </label>
            </div>
            <p class="meta">
              目前遠端基準版本：
              <code>
                {summary().baselineSchemaVersion ? `v${summary().baselineSchemaVersion}` : "尚未同步"}
              </code>
              {" · "}全域閱讀設定衝突採最後修改時間（LWW）自動合併。
            </p>
            <Show when={summary().needsV2Migration}>
              <div class="row-actions">
                <button
                  type="button"
                  class="btn primary"
                  id="btn-upgrade-sync-v2"
                  disabled={
                    busy() ||
                    configBusy() ||
                    summary().offline ||
                    (state.syncBackend === "webdav" && !activeSyncAccount()) ||
                    (state.syncBackend === "directory" && directory().trim() !== state.syncDirectory)
                  }
                  onClick={() => void run("upgrade-v2")}
                >
                  備份 v1 並升級遷移至 v2
                </button>
              </div>
            </Show>
            <Show when={summary().lastBackupPath}>
              {(backupPath) => (
                <p class="meta">
                  最近 v1 備份：<code>{backupPath()}</code>
                </p>
              )}
            </Show>
          </section>
        )}
      </Show>

      <Show when={state.syncBackend === "webdav"}>
        <section class="panel" aria-label="WebDAV 同步設定">
          <div class="heading">
            <h2 class="serif">{creatingNew() ? "新增 WebDAV 同步設定" : "WebDAV 同步設定"}</h2>
            <div class="row-actions stage3-head-actions">
              <Show when={state.bookAccounts.length}>
                <button type="button" class="btn quiet" disabled={configBusy() || busy()} onClick={copyFromBookAccount}>帶入書庫伺服器</button>
              </Show>
              <Show when={state.syncAccounts.length}>
                <Show when={!creatingNew()} fallback={
                  <button type="button" class="btn quiet" disabled={configBusy() || busy()} onClick={() => setCreatingNew(false)}>返回編輯已存設定</button>
                }>
                  <button type="button" class="btn quiet" disabled={configBusy() || busy()} onClick={() => setCreatingNew(true)}>新增同步設定</button>
                </Show>
              </Show>
            </div>
          </div>
          <p class="meta">獨立於「WebDAV 書庫」設定，可指向不同伺服器、帳號與同步檔案路徑。</p>
          <form onSubmit={(event) => void saveSyncConfig(event)}>
            <fieldset disabled={configBusy() || testingConnection() || busy()}>
              <div class="stage3-fields">
                <label>預設
                  <select value={form.preset} onChange={(event) => changePreset(event.currentTarget.value as DavPreset)}>
                    <option value="nextcloud">Nextcloud</option>
                    <option value="custom">自訂 WebDAV</option>
                  </select>
                </label>
                <label>設定名稱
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
                <label>進度同步路徑
                  <input value={form.syncHref} placeholder={DEFAULT_SYNC_HREF} required
                    onInput={(event) => setForm((draft) => { draft.syncHref = event.currentTarget.value; })} />
                </label>
                <label>密碼
                  <input type="password" autocomplete="off" value={form.secret ?? ""} disabled={form.clearSecret}
                    placeholder={selectedSyncAccount()?.hasCredential ? "已儲存密碼，留空保留" : ""}
                    onInput={(event) => setForm((draft) => { draft.secret = event.currentTarget.value; })} />
                </label>
                <Show when={selectedSyncAccount()?.hasCredential}>
                  <label class="stage3-check">
                    <input type="checkbox" checked={form.clearSecret ?? false} onChange={(event) => setForm((draft) => { draft.clearSecret = event.currentTarget.checked; })} />
                    清除已存密碼
                  </label>
                </Show>
              </div>
              <Show when={syncPreview()}><p class="meta">同步目標網址　<code>{syncPreview()}</code></p></Show>
              <div class="row-actions">
                <button type="submit" class="btn primary">儲存同步設定</button>
                <button type="button" class="btn" disabled={!selectedSyncAccount()} onClick={() => void testSyncConnection()}>測試已儲存的連線</button>
              </div>
            </fieldset>
          </form>
          <Show when={configMessage()}><p role="status">{configMessage()}</p></Show>
          <Show when={configError()}><p class="alert" role="alert">{configError()}</p></Show>
        </section>
      </Show>

      <Show when={state.syncState}>
        {(summary) => (
          <section aria-label="同步狀態">
            <dl class="sync-summary">
              <div><dt>待同步變更</dt><dd>{summary().pendingChangesCount}</dd></div>
              <div><dt>上次同步時間</dt><dd>{summary().lastSyncedAt ? new Date(summary().lastSyncedAt!).toLocaleString() : "尚未同步"}</dd></div>
              <div><dt>衝突</dt><dd>{summary().conflicts.length}</dd></div>
            </dl>
            <Show when={summary().conflicts.length}>
              <h2 class="serif">待解決衝突</h2>
              <ul class="dav-files">
                <For each={summary().conflicts}>
                  {(item) => (
                    <li class="dav-file">
                      <div><strong>{item.label}</strong><div class="meta">{formatSyncConflict(item).field}</div></div>
                      <button type="button" class="btn" disabled={busy()} onClick={() => {
                        setComparisonMessage("");
                        setSelected(item.conflictId);
                      }}>比較並解決</button>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </section>
        )}
      </Show>
      <SyncConflictDialog
        open={selected() !== null}
        conflict={conflict()}
        busy={busy()}
        message={comparisonMessage()}
        onClose={() => setSelected(null)}
        onChoose={(item, choice) => void resolve(item, choice)}
      />
    </div>
  );
}
