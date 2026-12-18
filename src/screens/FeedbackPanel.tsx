import { createMemo, createSignal, For, onSettled, Show, useContext } from "solid-js";
import {
  clearFeedback,
  copyFeedback,
  loadFeedback,
  loadFeedbackDraft,
  resetCorruptFeedback,
  saveFeedbackDraft,
} from "../feedback";
import {
  DEBUG_FEEDBACK_FILENAME,
  debugFeedbackWebdavHref,
  DEFAULT_SYNC_HREF,
  MANUAL_CHECKS_SUBDIR,
  parseIpcErrorCode,
} from "../stage3-helpers";
import { AppStoreContext } from "../state/appStore";

function safeSessionStorage(): Storage | undefined {
  try {
    return window.sessionStorage;
  } catch {
    return undefined;
  }
}

function safeLocalStorage(): Storage | undefined {
  try {
    return window.localStorage;
  } catch {
    return undefined;
  }
}

export function FeedbackPanel() {
  const [state, actions] = useContext(AppStoreContext);
  const session = safeSessionStorage();
  const [draft, setDraft] = createSignal(loadFeedbackDraft(session));
  const [message, setMessage] = createSignal("");
  const [readError, setReadError] = createSignal("");
  const [confirmClear, setConfirmClear] = createSignal(false);
  const [manualCopy, setManualCopy] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [syncBusy, setSyncBusy] = createSignal(false);
  const [syncError, setSyncError] = createSignal("");

  const entries = createMemo(() => state.boot.debugFeedback ?? []);
  const activeSyncAccount = createMemo(() =>
    state.syncAccounts.find((item) => item.accountId === state.syncAccountId),
  );
  const remoteTargetPath = createMemo(() => {
    if (state.syncBackend === "directory") {
      const base = state.syncDirectory.trim() || "資料目錄/sync-test-dir";
      return `${base.replace(/\/+$/u, "")}/${MANUAL_CHECKS_SUBDIR}/${DEBUG_FEEDBACK_FILENAME}`;
    }
    const account = activeSyncAccount();
    if (!account) return "";
    try {
      return debugFeedbackWebdavHref(account.syncHref || DEFAULT_SYNC_HREF);
    } catch {
      return "";
    }
  });
  const canSyncFeedback = createMemo(() =>
    state.syncBackend === "directory" || Boolean(activeSyncAccount() && remoteTargetPath()),
  );

  function updateDraft(next: string) {
    setDraft(next);
    saveFeedbackDraft(session, next);
  }

  let migratedLegacy = false;
  onSettled(() => {
    if (migratedLegacy) return;
    migratedLegacy = true;
    const local = safeLocalStorage();
    if (!local) return;
    try {
      const legacyEntries = loadFeedback(local);
      setReadError("");
      if (legacyEntries.length > 0) {
        void (async () => {
          for (const entry of legacyEntries) {
            await actions.addDebugFeedback(entry.text, entry.id);
          }
          clearFeedback(local, legacyEntries.map((entry) => entry.id));
        })().catch((error) => {
          setMessage(`匯入舊本機清單失敗：${String(error)}`);
        });
      }
    } catch (error) {
      setReadError(`無法讀取舊本機問題清單：${String(error)}`);
    }
  });

  async function runMutation(change: () => Promise<unknown>, successMessage = "") {
    setBusy(true);
    setManualCopy(null);
    setConfirmClear(false);
    try {
      await change();
      setMessage(successMessage);
      return true;
    } catch (error) {
      setMessage(`儲存失敗：${String(error)}`);
      return false;
    } finally {
      setBusy(false);
    }
  }

  async function handleSyncFeedback() {
    setSyncBusy(true);
    setSyncError("");
    try {
      const outcome = await actions.syncDebugFeedback();
      const summary = outcome.uploaded
        ? "已合併並上傳問題回饋。"
        : outcome.revision
          ? "遠端問題回饋已是最新，已更新本機資料。"
          : "目前尚無本機或遠端問題回饋。";
      setMessage(summary);
      actions.setNotice(`✓ ${summary}`);
    } catch (err) {
      setSyncError(
        parseIpcErrorCode(err) === "OFFLINE"
          ? "目前為離線模式。請於「同步」頁關閉離線模式後再試。"
          : String(err),
      );
    } finally {
      setSyncBusy(false);
    }
  }

  async function copyAll() {
    try {
      const latest = entries();
      if (!latest.length) return;
      const fallback = await copyFeedback(latest, navigator.clipboard);
      setManualCopy(fallback);
      setMessage(fallback === null ? "已複製全部問題" : "");
    } catch (error) {
      setMessage(`複製失敗：${String(error)}`);
    }
  }

  function clearAll() {
    const ids = entries().map((entry) => entry.id);
    if (!ids.length) return;
    void runMutation(() => actions.clearDebugFeedback(ids), "已清空問題清單");
  }

  function resetCorrupt() {
    const local = safeLocalStorage();
    if (!local) return;
    try {
      resetCorruptFeedback(local);
      setReadError("");
      setMessage("已重設舊本機問題清單");
    } catch (error) {
      setMessage(`重設失敗：${String(error)}`);
    }
  }

  return (
    <div class="stack">
      <section class="panel" aria-label="問題回饋 WebDAV 同步">
        <div class="heading">
          <h2>問題回饋自動同步（Debug）</h2>
          <div class="row-actions">
            <button
              type="button"
              class="btn primary"
              id="btn-sync-debug-feedback"
              disabled={syncBusy() || !canSyncFeedback()}
              onClick={() => void handleSyncFeedback()}
            >
              {syncBusy() ? "同步中…" : "立即同步回饋"}
            </button>
            <Show when={!canSyncFeedback()}>
              <button
                type="button"
                class="btn quiet"
                onClick={() => void actions.switchScreen("sync")}
              >
                前往同步設定
              </button>
            </Show>
          </div>
        </div>
        <Show
          when={canSyncFeedback()}
          fallback={
            <p class="meta">
              尚未設定 WebDAV 同步帳戶。請先於「同步」頁完成設定，除錯版會自動將問題回饋同步至獨立檔案（不影響進度檔）。
            </p>
          }
        >
          <p class="meta">
            目標（{state.syncBackend === "webdav" ? `WebDAV · ${activeSyncAccount()?.name}` : "本機資料夾"}）：
            <code>{remoteTargetPath()}</code>（獨立檔案，隨主同步及每次變更自動同步）
          </p>
        </Show>
        <Show when={state.feedbackLastSync}>
          {(last) => (
            <p class="meta">
              上次同步：{new Date(last().syncedAt).toLocaleString()} ·{" "}
              {last().uploaded ? "已上傳合併結果" : last().revision ? "與遠端一致" : "無記錄"}
            </p>
          )}
        </Show>
        <Show when={syncError()}><p class="alert" role="alert">{syncError()}</p></Show>
      </section>

      <section class="panel feedback-panel">
        <div class="feedback-head">
          <h2>問題回饋</h2>
          <small class="meta">{entries().length} 項待處理</small>
        </div>
        <Show when={readError()}>
          {(err) => (
            <div class="feedback-error">
              <p class="alert" role="alert">{err()}</p>
              <button class="btn" type="button" onClick={resetCorrupt}>重設舊本機問題清單</button>
            </div>
          )}
        </Show>
        <form class="feedback-form" onSubmit={(event) => {
          event.preventDefault();
          const text = draft().trim();
          if (!text || busy()) return;
          void runMutation(() => actions.addDebugFeedback(text)).then((ok) => {
            if (ok) updateDraft("");
          });
        }}>
          <label>
            問題描述
            <textarea
              class="feedback-input"
              rows={3}
              placeholder="隨時記下待處理的問題或觀察，會自動同步到 WebDAV，亦可一次複製整批處理…"
              value={draft()}
              onInput={(event) => updateDraft(event.currentTarget.value)}
            />
          </label>
          <div class="row-actions">
            <button class="btn primary" type="submit" disabled={busy() || !draft().trim()}>加入清單</button>
          </div>
        </form>
        <Show when={entries().length > 0} fallback={<p class="meta">目前尚無記錄，想到問題可先記喺度。</p>}>
          <ol class="feedback-list">
            <For each={entries()}>
              {(entry, index) => (
                <li class="feedback-item">
                  <div class="feedback-item-row">
                    <span class="feedback-item-text">{entry.text}</span>
                    <button
                      class="btn quiet"
                      type="button"
                      disabled={busy()}
                      aria-label={`移除第 ${index() + 1} 項問題`}
                      onClick={() => void runMutation(() => actions.removeDebugFeedback(entry.id))}
                    >
                      移除
                    </button>
                  </div>
                </li>
              )}
            </For>
          </ol>
        </Show>
        <div class="row-actions">
          <button class="btn" type="button" disabled={!entries().length} onClick={() => void copyAll()}>
            複製全部問題
          </button>
          <Show
            when={confirmClear()}
            fallback={
              <button
                class="btn quiet"
                type="button"
                disabled={busy() || !entries().length}
                onClick={() => setConfirmClear(true)}
              >
                清空全部
              </button>
            }
          >
            <button class="btn primary" type="button" disabled={busy()} onClick={clearAll}>
              確認清空全部（{entries().length} 項）
            </button>
            <button class="btn quiet" type="button" onClick={() => setConfirmClear(false)}>
              取消
            </button>
          </Show>
        </div>
        <Show when={message()}><p role="status" class="meta">{message()}</p></Show>
        <Show when={manualCopy()}>
          <label>
            無法自動複製，請點選下方文字全選後手動複製
            <textarea
              class="feedback-copy-box"
              readonly
              rows={5}
              value={manualCopy() ?? ""}
              onClick={(event) => event.currentTarget.select()}
            />
          </label>
        </Show>
      </section>
    </div>
  );
}
