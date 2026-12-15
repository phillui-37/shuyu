import { createEffect, createMemo, createSignal, For, Show, useContext } from "solid-js";
import { ipc } from "../ipc";
import { commitTagDraft, normalizeShelfTags, parseShelfTags, shelfTagOptions } from "../shelfTags";
import { AppStoreContext } from "../state/appStore";
import { ModalDialog } from "./ModalDialog";

export function ShelfTagsDialog() {
  const [state, actions] = useContext(AppStoreContext);
  const target = createMemo(() => (state.dialog.kind === "shelf-tags" ? state.dialog : null));
  const heading = createMemo(() => (target()?.scope === "volume" ? "單冊標籤" : "系列標籤"));
  const availableTags = createMemo(() => shelfTagOptions(state.boot.works));

  const [tags, setTags] = createSignal<string[]>([]);
  const [draft, setDraft] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");

  createEffect(target, (current) => {
    setError("");
    setDraft("");
    setTags(current ? normalizeShelfTags(current.tags) : []);
  });

  function handleDraftInput(value: string) {
    const result = commitTagDraft(tags(), value);
    if (result.committed) {
      setTags(result.tags);
    }
    setDraft(result.remainder);
  }

  function handleKeyDown(event: KeyboardEvent) {
    if (event.isComposing) return;
    if (event.key === "Enter" && draft().trim()) {
      event.preventDefault();
      setTags((prev) => normalizeShelfTags([...prev, ...parseShelfTags(draft())]));
      setDraft("");
    } else if (event.key === "Backspace" && !draft() && tags().length > 0) {
      setTags((prev) => prev.slice(0, -1));
    }
  }

  function toggleTag(tag: string) {
    setTags((prev) => (prev.includes(tag) ? prev.filter((item) => item !== tag) : [...prev, tag]));
  }

  function clearAllTags() {
    setTags([]);
    setDraft("");
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    const current = target();
    if (!current || saving()) return;
    const finalTags = normalizeShelfTags([...tags(), ...parseShelfTags(draft())]);
    setError("");
    setSaving(true);
    try {
      const works = await ipc.setShelfTags(current.workId, current.scope, finalTags);
      actions.updateWorks(works);
      if (target() === current) actions.closeDialog();
    } catch (err) {
      const message = `儲存標籤失敗：${err instanceof Error ? err.message : String(err)}`;
      if (target() === current) setError(message);
      else actions.setNotice(message);
    } finally {
      setSaving(false);
    }
  }

  return (
    <ModalDialog open={!!target()} onClose={actions.closeDialog} class="sheet" ariaLabel={heading()}>
      <Show when={target()}>
        {(current) => (
          <>
            <header class="overlay-head">
              <div>
                <h2>{heading()}</h2>
                <p class="meta">《{current().title}》{current().scope === "volume" ? "本冊" : "全系列"}</p>
              </div>
            </header>
            <form id="form-shelf-tags" class="overlay-body" onSubmit={(event) => void save(event)}>
              <div class="shelf-tag-editor">
                <div class="row-actions shelf-tags" aria-label="已選標籤">
                  <Show when={tags().length > 0} fallback={<small class="meta">尚未設定標籤</small>}>
                    <For each={tags()}>
                      {(tag) => (
                        <button
                          type="button"
                          class="shelf-tag"
                          disabled={saving()}
                          aria-label={`移除標籤「${tag}」`}
                          onClick={() => toggleTag(tag)}
                        >
                          {tag} <span aria-hidden="true">×</span>
                        </button>
                      )}
                    </For>
                  </Show>
                </div>
                <label>
                  新增標籤
                  <input
                    name="tags"
                    type="text"
                    placeholder="輸入標籤後按空白鍵即可建立…"
                    disabled={saving()}
                    value={draft()}
                    onInput={(event) => handleDraftInput(event.currentTarget.value)}
                    onKeyDown={handleKeyDown}
                  />
                  <small>標籤不可含空白，按空白鍵（或逗號／頓號）會自動建立新標籤並跨裝置同步。</small>
                </label>
                <Show when={availableTags().length > 0}>
                  <div class="shelf-tag-suggestions">
                    <small class="meta">現有標籤（點選切換）</small>
                    <div class="row-actions shelf-tags">
                      <For each={availableTags()}>
                        {(option) => (
                          <button
                            type="button"
                            class={tags().includes(option) ? "btn primary" : "btn"}
                            aria-pressed={tags().includes(option) ? "true" : "false"}
                            disabled={saving()}
                            onClick={() => toggleTag(option)}
                          >
                            {option}
                          </button>
                        )}
                      </For>
                    </div>
                  </div>
                </Show>
              </div>
              <Show when={error()}><p class="alert" role="alert">{error()}</p></Show>
            </form>
            <footer class="overlay-foot">
              <button
                type="button"
                class="btn quiet"
                disabled={saving() || (tags().length === 0 && !draft().trim())}
                onClick={clearAllTags}
              >
                清空全部
              </button>
              <button type="button" class="btn" disabled={saving()} onClick={actions.closeDialog}>取消</button>
              <button type="submit" form="form-shelf-tags" class="btn primary" disabled={saving()}>
                {saving() ? "儲存中…" : "儲存"}
              </button>
            </footer>
          </>
        )}
      </Show>
    </ModalDialog>
  );
}
