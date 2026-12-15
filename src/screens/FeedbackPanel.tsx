import { createSignal, For, onCleanup, Show } from "solid-js";
import { addFeedback, copyFeedback, isFeedbackKey, loadFeedback, removeFeedback } from "../feedback";

export function FeedbackPanel() {
  const [draft, setDraft] = createSignal("");
  const [message, setMessage] = createSignal("");
  const [manualCopy, setManualCopy] = createSignal<string | null>(null);
  let initial: ReturnType<typeof loadFeedback>;
  try {
    initial = loadFeedback(localStorage);
  } catch (error) {
    return <p role="alert">無法讀取問題清單：{String(error)}</p>;
  }
  const [entries, setEntries] = createSignal(initial);

  function refresh() {
    setManualCopy(null);
    try {
      setEntries(loadFeedback(localStorage));
    } catch (error) {
      setMessage(`無法讀取問題清單：${String(error)}`);
    }
  }

  function onStorage(event: StorageEvent) {
    if (event.storageArea === localStorage && isFeedbackKey(event.key)) refresh();
  }
  window.addEventListener("storage", onStorage);
  onCleanup(() => window.removeEventListener("storage", onStorage));

  function save(change: () => void) {
    try {
      change();
      setMessage("");
      refresh();
      return true;
    } catch (error) {
      setMessage(`儲存失敗：${String(error)}`);
      return false;
    }
  }

  async function copyAll() {
    try {
      const fallback = await copyFeedback(loadFeedback(localStorage), navigator.clipboard);
      setManualCopy(fallback);
      setMessage(fallback === null ? "已複製全部問題" : "");
    } catch (error) {
      setMessage(`複製失敗：${String(error)}`);
    }
  }

  return (
    <section class="panel">
      <h2>問題回饋</h2>
      <form onSubmit={(event) => {
        event.preventDefault();
        const text = draft().trim();
        if (text && save(() => addFeedback(localStorage, text))) setDraft("");
      }}>
        <label>問題描述<textarea value={draft()} onInput={(event) => setDraft(event.currentTarget.value)} /></label>
        <button class="btn" type="submit" disabled={!draft().trim()}>加入清單</button>
      </form>
      <ol>
        <For each={entries()}>
          {(entry, index) => <li>
            <span style={{ "white-space": "pre-wrap", "overflow-wrap": "anywhere" }}>{entry.text}</span>
            <button class="btn quiet" type="button" aria-label={`移除第 ${index() + 1} 項問題`}
              onClick={() => save(() => removeFeedback(localStorage, entry.id))}>移除</button>
          </li>}
        </For>
      </ol>
      <button class="btn" disabled={!entries().length} onClick={() => void copyAll()}>複製全部問題</button>
      <Show when={message()}><p role="status">{message()}</p></Show>
      <Show when={manualCopy()}>
        <label>無法自動複製，請點選下方文字全選後手動複製
          <textarea readonly value={manualCopy() ?? ""} onClick={(event) => event.currentTarget.select()} />
        </label>
      </Show>
    </section>
  );
}
