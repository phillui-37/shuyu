import { createSignal, For, Show } from "solid-js";
import { formatFeedback, loadFeedback, saveFeedback } from "../feedback";

export function FeedbackPanel() {
  const [draft, setDraft] = createSignal("");
  const [message, setMessage] = createSignal("");
  let initial: string[];
  try {
    initial = loadFeedback(localStorage);
  } catch (error) {
    return <p role="alert">無法讀取問題清單：{String(error)}</p>;
  }
  const [entries, setEntries] = createSignal(initial);

  function save(next: string[]) {
    try {
      saveFeedback(localStorage, next);
      setEntries(next);
      setMessage("");
      return true;
    } catch (error) {
      setMessage(`儲存失敗：${String(error)}`);
      return false;
    }
  }

  async function copyAll() {
    try {
      await navigator.clipboard.writeText(formatFeedback(entries()));
      setMessage("已複製全部問題");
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
        if (text && save([...entries(), text])) setDraft("");
      }}>
        <label>問題描述<textarea value={draft()} onInput={(event) => setDraft(event.currentTarget.value)} /></label>
        <button class="btn" type="submit" disabled={!draft().trim()}>加入清單</button>
      </form>
      <ol>
        <For each={entries()}>
          {(text, index) => <li>
            <span style={{ "white-space": "pre-wrap", "overflow-wrap": "anywhere" }}>{text}</span>
            <button class="btn quiet" type="button" aria-label={`移除第 ${index() + 1} 項問題`}
              onClick={() => save(entries().filter((_, i) => i !== index()))}>移除</button>
          </li>}
        </For>
      </ol>
      <button class="btn" disabled={!entries().length} onClick={() => void copyAll()}>複製全部問題</button>
      <Show when={message()}><p role="status">{message()}</p></Show>
    </section>
  );
}
