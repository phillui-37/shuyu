import { FeedbackPanel } from "./FeedbackPanel";
import { spreadLabel } from "../stage4-helpers";
import {
  DEFAULT_SYNC_HREF,
  MANUAL_CHECKS_FILENAME,
  MANUAL_CHECKS_SUBDIR,
  manualChecksWebdavHref,
  parseIpcErrorCode,
} from "../stage3-helpers";
import { createEffect, createMemo, createSignal, For, Show, useContext } from "solid-js";
import type { CheckStatus, Stage1Capability } from "../ipc";
import {
  buildStage1JsonReport,
  buildStage1MarkdownReport,
  CAPABILITY_LABELS,
  CHECK_STATUS_META,
  findCheck,
  normalizeStage1Platform,
  PLATFORM_LABELS,
  STAGE1_CAPABILITIES,
  STAGE1_PLATFORMS,
  STAGE1_PROVIDERS,
} from "../presets";
import { AppStoreContext } from "../state/appStore";

const CHECK_STATUSES: CheckStatus[] = ["untested", "pass", "partial", "fail"];

function DetailCheckRow(props: {
  platform: string;
  provider: string;
  capability: Stage1Capability;
}) {
  const [state, actions] = useContext(AppStoreContext);

  const record = createMemo(() =>
    findCheck(state.boot.stage1Checks, props.platform, props.provider, props.capability),
  );
  const [status, setStatus] = createSignal<CheckStatus>("untested");
  const [notes, setNotes] = createSignal("");

  createEffect(
    () => ({
      st: record()?.status ?? ("untested" as CheckStatus),
      nt: record()?.notes ?? "",
    }),
    ({ st, nt }) => {
      setStatus(st);
      setNotes(nt);
    },
  );

  async function handleSave() {
    try {
      await actions.saveStage1Check(
        props.platform,
        props.provider,
        props.capability,
        status(),
        notes().trim(),
      );
      actions.setNotice(
        `✓ 已儲存 ${props.provider} · ${CAPABILITY_LABELS[props.capability].short} 驗收記錄`,
      );
    } catch (err) {
      alert(`儲存失敗：${err instanceof Error ? err.message : String(err)}`);
    }
  }

  return (
    <tr data-row={`${props.provider}-${props.capability}`}>
      <td>
        <code>{props.provider}</code>
      </td>
      <td>
        <strong>{CAPABILITY_LABELS[props.capability].zh}</strong>
      </td>
      <td>
        <select
          class="sel-cap-status"
          value={status()}
          onChange={(e) => setStatus(e.currentTarget.value as CheckStatus)}
        >
          <For each={CHECK_STATUSES}>
            {(opt) => <option value={opt}>{CHECK_STATUS_META[opt].label}</option>}
          </For>
        </select>
      </td>
      <td>
        <input
          type="text"
          class="input-cap-notes"
          placeholder="輸入測試觀察..."
          value={notes()}
          onInput={(e) => setNotes(e.currentTarget.value)}
        />
      </td>
      <td class="obs">
        {record()?.observedAt ? new Date(record()!.observedAt!).toLocaleTimeString() : "—"}
      </td>
      <td>
        <button
          type="button"
          class="btn quiet btn-save-cap"
          onClick={() => void handleSave()}
        >
          儲存
        </button>
      </td>
    </tr>
  );
}

export function Stage1ChecksScreen() {
  const [feedback, setFeedback] = createSignal(false);
  return (
    <>
      <nav class="row-actions debug-subnav" aria-label="除錯">
        <button type="button" class="btn" aria-pressed={feedback() ? "false" : "true"} onClick={() => setFeedback(false)}>Stage 1 驗收矩陣</button>
        <button type="button" class="btn" aria-pressed={feedback() ? "true" : "false"} onClick={() => setFeedback(true)}>回饋</button>
      </nav>
      <div hidden={feedback()}>
        <ChecksPanel />
      </div>
      <div hidden={!feedback()}>
        <FeedbackPanel />
      </div>
    </>
  );
}

function ChecksPanel() {
  const [state, actions] = useContext(AppStoreContext);
  const [syncBusy, setSyncBusy] = createSignal(false);
  const [syncError, setSyncError] = createSignal("");
  const [syncStatus, setSyncStatus] = createSignal("");
  const currentPlatform = createMemo(() => normalizeStage1Platform(state.boot.platform));
  const activeSyncAccount = createMemo(() =>
    state.syncAccounts.find((item) => item.accountId === state.syncAccountId),
  );
  const remoteTargetPath = createMemo(() => {
    if (state.syncBackend === "directory") {
      const base = state.syncDirectory.trim() || "資料目錄/sync-test-dir";
      return `${base.replace(/\/+$/u, "")}/${MANUAL_CHECKS_SUBDIR}/${MANUAL_CHECKS_FILENAME}`;
    }
    const account = activeSyncAccount();
    if (!account) return "";
    try {
      return manualChecksWebdavHref(account.syncHref || DEFAULT_SYNC_HREF);
    } catch {
      return "";
    }
  });
  const canSyncChecks = createMemo(() =>
    state.syncBackend === "directory" || Boolean(activeSyncAccount() && remoteTargetPath()),
  );

  const matrixRows = STAGE1_PLATFORMS.flatMap((platform) =>
    STAGE1_PROVIDERS.map((provider) => ({ platform, provider })),
  );
  const detailRows = STAGE1_PROVIDERS.flatMap((provider) =>
    STAGE1_CAPABILITIES.map((capability) => ({ provider, capability })),
  );

  async function handleSyncChecks() {
    setSyncBusy(true);
    setSyncError("");
    setSyncStatus("");
    try {
      const outcome = await actions.syncManualChecks();
      const summary = outcome.uploaded
        ? "已合併並上傳驗收記錄。"
        : outcome.revision
          ? "遠端驗收記錄已是最新，已更新本機資料。"
          : "目前尚無本機或遠端驗收記錄。";
      setSyncStatus(summary);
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

  async function handleCopyMarkdown() {
    const md = buildStage1MarkdownReport(state.boot);
    try {
      await navigator.clipboard.writeText(md);
      actions.setNotice("✓ Markdown 驗收報告已複製到剪貼簿！");
    } catch {
      const blob = new Blob([md], { type: "text/markdown;charset=utf-8" });
      const a = document.createElement("a");
      a.href = URL.createObjectURL(blob);
      a.download = `stage1-report-${Date.now()}.md`;
      a.click();
      actions.setNotice("✓ 已下載 Markdown 驗收報告！");
    }
  }

  function handleDownloadJson() {
    const json = buildStage1JsonReport(state.boot);
    const blob = new Blob([json], { type: "application/json;charset=utf-8" });
    const a = document.createElement("a");
    a.href = URL.createObjectURL(blob);
    a.download = `stage1-report-${Date.now()}.json`;
    a.click();
    actions.setNotice("✓ 已下載 JSON 驗收報告！");
  }

  return (
    <>
      <div class="heading">
        <h1 class="serif">Stage 1 WebView 驗收矩陣</h1>
        <div class="row-actions">
          <button
            type="button"
            class="btn"
            id="btn-copy-report-md"
            onClick={() => void handleCopyMarkdown()}
          >
            複製 Markdown 報告
          </button>
          <button
            type="button"
            class="btn"
            id="btn-download-report-json"
            onClick={handleDownloadJson}
          >
            下載 JSON 報告
          </button>
        </div>
      </div>

      <div class="stack">
        <section class="panel" aria-label="驗收記錄 WebDAV 同步">
          <div class="heading">
            <h2>驗收記錄同步（Dev Stage）</h2>
            <div class="row-actions">
              <button
                type="button"
                class="btn primary"
                id="btn-sync-manual-checks"
                disabled={syncBusy() || !canSyncChecks()}
                onClick={() => void handleSyncChecks()}
              >
                {syncBusy() ? "同步中…" : "同步驗收記錄"}
              </button>
              <Show when={!canSyncChecks()}>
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
            when={canSyncChecks()}
            fallback={
              <p class="meta">
                尚未設定 WebDAV 同步帳戶。請先於「同步」頁完成設定，即可將各裝置的驗收結果合併至獨立子目錄（不影響進度檔）。
              </p>
            }
          >
            <p class="meta">
              目標（{state.syncBackend === "webdav" ? `WebDAV · ${activeSyncAccount()?.name}` : "本機資料夾"}）：
              <code>{remoteTargetPath()}</code>（獨立檔案，除錯版會隨主同步及每次變更自動同步，不影響 <code>progress-v1.json</code>）
            </p>
          </Show>
          <Show when={state.manualChecksLastSync}>
            {(last) => (
              <p class="meta">
                上次同步：{new Date(last().syncedAt).toLocaleString()} ·{" "}
                {last().uploaded ? "已上傳合併結果" : last().revision ? "與遠端一致" : "無記錄"}
              </p>
            )}
          </Show>
          <Show when={syncStatus()}><p role="status">{syncStatus()}</p></Show>
          <Show when={syncError()}><p class="alert" role="alert">{syncError()}</p></Show>
        </section>

        <div class="legend">
          <span>圖例：</span>
          <span class="st-pass">✓ 通過 (pass)</span>
          <span class="st-partial">△ 部分／手動備援 (partial)</span>
          <span class="st-fail">✕ 失敗 (fail)</span>
          <span class="st-untested">— 未測試 (untested)</span>
        </div>

        <div class="matrix-wrap">
          <table class="matrix">
            <thead>
              <tr>
                <th>平台</th>
                <th>提供方</th>
                <For each={STAGE1_CAPABILITIES}>
                  {(cap) => <th>{CAPABILITY_LABELS[cap].short}</th>}
                </For>
              </tr>
            </thead>
            <tbody>
              <For each={matrixRows}>
                {(row) => {
                  const isCurr = createMemo(() => row.platform === currentPlatform());
                  return (
                    <tr class={{ current: isCurr() }}>
                      <td>
                        <strong>{PLATFORM_LABELS[row.platform]}</strong>{" "}
                        <Show when={isCurr()}>
                          <span class="badge accent">當前</span>
                        </Show>
                      </td>
                      <td>
                        <code>{row.provider}</code>
                      </td>
                      <For each={STAGE1_CAPABILITIES}>
                        {(cap) => {
                          const rec = createMemo(() =>
                            findCheck(state.boot.stage1Checks, row.platform, row.provider, cap),
                          );
                          const st = createMemo(() => rec()?.status ?? "untested");
                          return (
                            <td class="cell">
                              <span
                                class={["glyph", `st-${st()}`]}
                                title={rec()?.notes || st()}
                              >
                                {CHECK_STATUS_META[st()].glyph}
                              </span>
                            </td>
                          );
                        }}
                      </For>
                    </tr>
                  );
                }}
              </For>
            </tbody>
          </table>
        </div>

        <section class="panel">
          <h2>站點版面與輔助定位驗收</h2>
          <Show when={state.boot.spreadAcceptances.length} fallback={<p class="meta">暫無版面驗收記錄。</p>}>
            <ul>
              <For each={state.boot.spreadAcceptances}>
                {(entry) => <li>{entry.providerId} · {entry.platform} · {spreadLabel(entry.mode)} · {entry.accepted ? "已接受" : "未接受"}</li>}
              </For>
            </ul>
          </Show>
        </section>

        <div class="heading">
          <h2>當前平台實測登錄 ({PLATFORM_LABELS[currentPlatform()]})</h2>
        </div>

        <div class="matrix-wrap">
          <table class="detail">
            <thead>
              <tr>
                <th>提供方</th>
                <th>能力項目</th>
                <th>驗收狀態</th>
                <th>備註 / 觀測細節</th>
                <th>記錄時間</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <For each={detailRows}>
                {(row) => (
                  <DetailCheckRow
                    platform={currentPlatform()}
                    provider={row.provider}
                    capability={row.capability}
                  />
                )}
              </For>
            </tbody>
          </table>
        </div>
      </div>
    </>
  );
}
