import { createEffect, createMemo, createSignal, Show, useContext } from "solid-js";
import { ipc } from "../ipc";
import { parseShelfTags } from "../shelfTags";
import { AppStoreContext } from "../state/appStore";
import { ModalDialog } from "./ModalDialog";

export function ShelfTagsDialog() {
  const [state, actions] = useContext(AppStoreContext);
  const target = createMemo(() => state.dialog.kind === "shelf-tags" ? state.dialog : null);
  const heading = createMemo(() => target()?.scope === "volume" ? "單冊標籤" : "系列標籤");
  let input: HTMLInputElement;
  const [saving, setSaving] = createSignal(false);
  const [error, setError] = createSignal("");

  createEffect(target, () => { setError(""); });

  async function save(event: SubmitEvent) {
    event.preventDefault();
    const current = target();
    if (!current || saving()) return;
    setError("");
    setSaving(true);
    try {
      const works = await ipc.setShelfTags(current.workId, current.scope, parseShelfTags(input.value), current.tags);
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
                <p class="meta">《{current().title}》{current().scope === "volume" ? "本冊" : "全系列"} · 僅限本機</p>
              </div>
            </header>
            <form id="form-shelf-tags" class="overlay-body" onSubmit={(event) => void save(event)}>
              <label>
                標籤
                <input
                  name="tags"
                  type="text"
                  disabled={saving()}
                  ref={(el) => {
                    input = el;
                    el.value = current().tags.join("、");
                  }}
                />
                <small>用逗號或頓號分隔多個標籤。留空並儲存即可移除全部。</small>
              </label>
              <Show when={error()}><p class="alert" role="alert">{error()}</p></Show>
            </form>
            <footer class="overlay-foot">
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
