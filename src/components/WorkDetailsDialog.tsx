import { createEffect, createMemo, createSignal, For, Show, useContext } from "solid-js";
import { workCoverSrc } from "../coverThumbnail";
import type { WorkStatus } from "../ipc";
import {
  DIRECTION_LABELS,
  effectiveDirection,
  formatPositionSummary,
  LANGUAGE_LABELS,
  PROVIDER_LABELS,
  WORK_STATUS_LABELS,
} from "../presets";
import { AppStoreContext } from "../state/appStore";
import { ModalDialog } from "./ModalDialog";

const WORK_STATUSES: readonly WorkStatus[] = ["unread", "reading", "read"];

function formatBytes(bytes?: number | null): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  if (bytes >= 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${bytes} B`;
}

function formatTimestamp(iso?: string | null): string {
  if (!iso) return "";
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return iso;
  return date.toLocaleString();
}

export function WorkDetailsDialog() {
  const [state, actions] = useContext(AppStoreContext);

  const workId = createMemo(() =>
    state.dialog.kind === "work-details" ? state.dialog.workId : null,
  );
  const work = createMemo(() => {
    const id = workId();
    return id ? state.boot.works.find((item) => item.workId === id) ?? null : null;
  });

  const [title, setTitle] = createSignal("");
  const [author, setAuthor] = createSignal("");
  const [seriesName, setSeriesName] = createSignal("");
  const [volumeNumber, setVolumeNumber] = createSignal("");
  const [status, setStatus] = createSignal<WorkStatus>("unread");
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal("");

  createEffect(
    () => workId(),
    (id) => {
      setSaveError("");
      if (!id) return;
      const current = state.boot.works.find((item) => item.workId === id);
      if (!current) return;
      setTitle(current.title);
      setAuthor(current.author);
      setSeriesName(current.seriesName ?? "");
      setVolumeNumber(current.volumeNumber ?? "");
      setStatus(current.status);
    },
  );

  const totalSources = createMemo(() => {
    const current = work();
    if (!current) return 0;
    return current.editions.reduce((acc, edition) => acc + edition.sources.length, 0);
  });

  async function handleSubmit(event: SubmitEvent) {
    event.preventDefault();
    const current = work();
    if (!current || saving()) return;
    const cleanTitle = title().trim();
    if (!cleanTitle) {
      setSaveError("請輸入書名。");
      return;
    }
    const targetWorkId = current.workId;
    setSaveError("");
    setSaving(true);
    try {
      await actions.updateWorkDetails({
        workId: targetWorkId,
        title: cleanTitle,
        author: author(),
        seriesName: seriesName(),
        volumeNumber: volumeNumber(),
        status: status(),
      });
      if (state.dialog.kind === "work-details" && state.dialog.workId === targetWorkId) {
        actions.closeDialog();
      }
    } catch (err) {
      const message = `儲存作品詳情失敗：${err instanceof Error ? err.message : String(err)}`;
      if (state.dialog.kind === "work-details" && state.dialog.workId === targetWorkId) {
        setSaveError(message);
      } else {
        actions.setNotice(message);
      }
    } finally {
      setSaving(false);
    }
  }

  return (
    <ModalDialog
      open={work() !== null}
      onClose={actions.closeDialog}
      id="dlg-work-details"
      class="sheet"
      ariaLabel="作品詳情"
    >
      <Show when={work()}>
        {(current) => (
          <>
            <header class="overlay-head">
              <div>
                <h2 class="serif">作品詳情</h2>
                <small class="meta">{current().title}</small>
              </div>
              <button
                type="button"
                class="btn quiet"
                id="btn-close-work-details"
                disabled={saving()}
                onClick={actions.closeDialog}
              >
                ✕
              </button>
            </header>

            <form
              id="form-work-details"
              class="overlay-body"
              onSubmit={(event) => void handleSubmit(event)}
            >
              <div class="overlay-section">
                <div class="import-summary-row">
                  <Show when={workCoverSrc(current())}>
                    {(cover) => (
                      <img class="import-cover-preview" src={cover()} alt={current().title} decoding="async" />
                    )}
                  </Show>
                  <div class="import-summary-meta">
                    <div class="row-actions">
                      <span class="badge accent">{WORK_STATUS_LABELS[current().status]}</span>
                      <span class="badge">
                        {current().editions.length} 版本 / {totalSources()} 來源
                      </span>
                      <Show when={current().seriesName}>
                        {(series) => <span class="badge">系列：{series()}</span>}
                      </Show>
                      <Show when={current().volumeNumber}>
                        {(vol) => <span class="badge accent">第 {vol()} 冊</span>}
                      </Show>
                    </div>
                    <Show when={current().lastReadAt}>
                      {(ts) => <small class="meta">上次閱讀：{formatTimestamp(ts())}</small>}
                    </Show>
                  </div>
                </div>
              </div>

              <div class="overlay-section">
                <h3>書目資料</h3>
                <label>
                  書名
                  <input
                    id="work-details-title"
                    name="title"
                    type="text"
                    required
                    value={title()}
                    disabled={saving()}
                    onInput={(event) => setTitle(event.currentTarget.value)}
                  />
                </label>
                <label>
                  作者
                  <input
                    id="work-details-author"
                    name="author"
                    type="text"
                    placeholder="佚名"
                    value={author()}
                    disabled={saving()}
                    onInput={(event) => setAuthor(event.currentTarget.value)}
                  />
                </label>
                <div class="inline">
                  <label style={{ flex: "2" }}>
                    系列名稱
                    <input
                      id="work-details-series"
                      name="seriesName"
                      type="text"
                      placeholder="同系列將自動分組"
                      value={seriesName()}
                      disabled={saving()}
                      onInput={(event) => setSeriesName(event.currentTarget.value)}
                    />
                  </label>
                  <label style={{ flex: "1", "min-width": "96px" }}>
                    卷數／集數
                    <input
                      id="work-details-volume"
                      name="volumeNumber"
                      type="text"
                      placeholder="例如：3"
                      value={volumeNumber()}
                      disabled={saving()}
                      onInput={(event) => setVolumeNumber(event.currentTarget.value)}
                    />
                  </label>
                </div>
                <label>
                  閱讀狀態
                  <select
                    id="work-details-status"
                    name="status"
                    value={status()}
                    disabled={saving()}
                    onChange={(event) => setStatus(event.currentTarget.value as WorkStatus)}
                  >
                    <For each={WORK_STATUSES}>
                      {(item) => <option value={item}>{WORK_STATUS_LABELS[item]}</option>}
                    </For>
                  </select>
                </label>
                <Show when={saveError()}>
                  <p class="alert" role="alert">{saveError()}</p>
                </Show>
              </div>

              <div class="overlay-section">
                <h3>已匯入來源詳情</h3>
                <div class="stack">
                  <For each={current().editions}>
                    {(edition) => (
                      <For each={edition.sources}>
                        {(source) => {
                          const langLabel = createMemo(() => {
                            const code = source.language?.trim() || "";
                            if (!code) return "";
                            return LANGUAGE_LABELS[code]
                              ? `${LANGUAGE_LABELS[code]} (${code})`
                              : code;
                          });
                          const fileInfo = createMemo(() => {
                            const parts: string[] = [];
                            const size = formatBytes(source.fileSize);
                            if (size) parts.push(size);
                            if (source.fileHash) {
                              parts.push(`SHA-256 ${source.fileHash.slice(0, 12)}…`);
                            }
                            return parts.join(" · ");
                          });
                          const directionText = createMemo(() => {
                            const active = DIRECTION_LABELS[effectiveDirection(source)];
                            if (source.detectedDirection && source.directionPref === "auto") {
                              return `${active}（跟隨檔案）`;
                            }
                            return active;
                          });
                          return (
                            <section class="panel">
                              <div class="row-actions">
                                <span class="badge accent">
                                  {PROVIDER_LABELS[source.providerId] || source.providerId}
                                </span>
                                <span class="badge">{edition.label || "原版"}</span>
                                <Show when={source.contentMissing}>
                                  <span class="badge accent">尚無本機內容</span>
                                </Show>
                              </div>
                              <dl class="kv">
                                <dt>來源書名</dt>
                                <dd>{source.title}</dd>
                                <dt>來源作者</dt>
                                <dd>{source.author || "佚名"}</dd>
                                <Show when={langLabel()}>
                                  {(lang) => (
                                    <>
                                      <dt>語言</dt>
                                      <dd>{lang()}</dd>
                                    </>
                                  )}
                                </Show>
                                <dt>閱讀方向</dt>
                                <dd>{directionText()}</dd>
                                <Show when={source.identityKey}>
                                  {(key) => (
                                    <>
                                      <dt>識別鍵</dt>
                                      <dd><code>{key()}</code></dd>
                                    </>
                                  )}
                                </Show>
                                <dt>路徑／網址</dt>
                                <dd>
                                  {source.url ? (
                                    <code>{source.url}</code>
                                  ) : source.contentMissing ? (
                                    "尚無本機內容"
                                  ) : (
                                    "—"
                                  )}
                                </dd>
                                <Show when={source.davHref}>
                                  {(href) => (
                                    <>
                                      <dt>WebDAV</dt>
                                      <dd><code>{href()}</code></dd>
                                    </>
                                  )}
                                </Show>
                                <Show when={fileInfo()}>
                                  {(info) => (
                                    <>
                                      <dt>檔案資訊</dt>
                                      <dd>{info()}</dd>
                                    </>
                                  )}
                                </Show>
                                <dt>閱讀進度</dt>
                                <dd>
                                  {formatPositionSummary(source.position)}
                                  <Show when={source.position?.updatedAt}>
                                    {(ts) => ` · ${formatTimestamp(ts())}`}
                                  </Show>
                                </dd>
                              </dl>
                            </section>
                          );
                        }}
                      </For>
                    )}
                  </For>
                </div>
              </div>
            </form>

            <footer class="overlay-foot">
              <button
                type="button"
                class="btn"
                id="btn-cancel-work-details"
                disabled={saving()}
                onClick={actions.closeDialog}
              >
                關閉
              </button>
              <button
                type="submit"
                form="form-work-details"
                class="btn primary"
                id="btn-save-work-details"
                disabled={saving()}
              >
                {saving() ? "儲存中…" : "儲存"}
              </button>
            </footer>
          </>
        )}
      </Show>
    </ModalDialog>
  );
}
