import { createSignal, For, onCleanup, Show } from "solid-js";
import {
  addFeedback,
  clearFeedback,
  copyFeedback,
  isFeedbackKey,
  loadFeedback,
  loadFeedbackDraft,
  removeFeedback,
  resetCorruptFeedback,
  saveFeedbackDraft,
  type FeedbackEntry,
} from "../feedback";

function safeSessionStorage(): Storage | undefined {
  try {
    return window.sessionStorage;
  } catch {
    return undefined;
  }
}

export function FeedbackPanel() {
  const session = safeSessionStorage();
  const [draft, setDraft] = createSignal(loadFeedbackDraft(session));
  const [message, setMessage] = createSignal("");
  const [readError, setReadError] = createSignal("");
  const [confirmClear, setConfirmClear] = createSignal(false);
  const [manualCopy, setManualCopy] = createSignal<string | null>(null);
  const [entries, setEntries] = createSignal<FeedbackEntry[]>([]);

  function updateDraft(next: string) {
    setDraft(next);
    saveFeedbackDraft(session, next);
  }

  function refresh() {
    setManualCopy(null);
    setConfirmClear(false);
    try {
      setEntries(loadFeedback(localStorage));
      setReadError("");
    } catch (error) {
      setEntries([]);
      setReadError(`無法讀取問題清單：${String(error)}`);
    }
  }

  refresh();

  function onStorage(event: StorageEvent) {
    if (event.storageArea === localStorage && isFeedbackKey(event.key)) refresh();
  }
  window.addEventListener("storage", onStorage);
  onCleanup(() => window.removeEventListener("storage", onStorage));

  function save(change: () => void, successMessage = "") {
    try {
      change();
      setMessage(successMessage);
      refresh();
      return true;
    } catch (error) {
      setMessage(`儲存失敗：${String(error)}`);
      return false;
    }
  }

  async function copyAll() {
    try {
      const latest = loadFeedback(localStorage);
      setEntries(latest);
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
    save(() => clearFeedback(localStorage, ids), "已清空問題清單");
  }

  function resetCorrupt() {
    save(() => resetCorruptFeedback(localStorage), "已重設問題清單");
  }

  return (
    <section class="panel feedback-panel">
      <div class="feedback-head">
        <h2>問題回饋</h2>
        <small class="meta">{entries().length} 項待處理</small>
      </div>
      <Show when={readError()}>
        {(err) => (
          <div class="feedback-error">
            <p class="alert" role="alert">{err()}</p>
            <button class="btn" type="button" onClick={resetCorrupt}>重設問題清單</button>
          </div>
        )}
      </Show>
      <Show when={!readError()}>
        <form class="feedback-form" onSubmit={(event) => {
          event.preventDefault();
          const text = draft().trim();
          if (text && save(() => addFeedback(localStorage, text))) updateDraft("");
        }}>
          <label>
            問題描述
            <textarea
              class="feedback-input"
              rows={3}
              placeholder="隨時記下待處理的問題或觀察，之後可一次複製整批處理…"
              value={draft()}
              onInput={(event) => updateDraft(event.currentTarget.value)}
            />
          </label>
          <div class="row-actions">
            <button class="btn primary" type="submit" disabled={!draft().trim()}>加入清單</button>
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
                      aria-label={`移除第 ${index() + 1} 項問題`}
                      onClick={() => save(() => removeFeedback(localStorage, entry.id))}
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
                disabled={!entries().length}
                onClick={() => setConfirmClear(true)}
              >
                清空全部
              </button>
            }
          >
            <button class="btn primary" type="button" onClick={clearAll}>
              確認清空全部（{entries().length} 項）
            </button>
            <button class="btn quiet" type="button" onClick={() => setConfirmClear(false)}>
              取消
            </button>
          </Show>
        </div>
      </Show>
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
  );
}
