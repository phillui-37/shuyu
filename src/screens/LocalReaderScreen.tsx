import { createEffect, createMemo, createSignal, For, onSettled, Show, useContext } from "solid-js";
import { ModalDialog } from "../components/ModalDialog";
import { ipc, isTauri, type PageTurnDirection, type ReadingDirection, type WorkStatus } from "../ipc";
import { DIRECTION_LABELS, WORK_STATUS_LABELS } from "../presets";
import {
  LocalReaderEngine,
  type LocalReaderSnapshot,
  type SpreadPref,
} from "../reader/localReaderEngine";
import { resolveNextPageIndicator } from "../reader/readerGestures";
import { AppStoreContext } from "../state/appStore";

const WORK_STATUSES: WorkStatus[] = ["unread", "reading", "read"];

const INITIAL_SNAPSHOT: LocalReaderSnapshot = {
  phase: "loading",
  errorMessage: null,
  openResult: null,
  chapterLabel: "",
  pageIndicator: "1 / 1",
  localPageDesc: "",
  recoveryBanner: null,
  directionPref: "vertical-rl",
  effectiveDirection: "vertical-rl",
  pageTurnPref: "auto",
  effectivePageTurnDirection: "rtl",
  spreadPref: "auto",
  isPairedNow: false,
  fontSize: 19,
  fontFamily: "serif",
  pdfPage: 1,
  pdfNumPages: 1,
  tocItems: [],
  tocCountLabel: "0 節",
  activeTocIndex: 0,
  activeTocKey: "0",
  currentPosition: null,
  canTurnPrev: false,
  canTurnNext: false,
};

export function LocalReaderScreen() {
  const [state, actions] = useContext(AppStoreContext);
  const [snap, setSnap] = createSignal<LocalReaderSnapshot>(INITIAL_SNAPSHOT);
  const nextIndicator = createMemo(() => resolveNextPageIndicator(snap().effectivePageTurnDirection));
  const [toolsOpen, setToolsOpen] = createSignal(false);
  const [relinkPath, setRelinkPath] = createSignal("");
  const [pdfJumpInput, setPdfJumpInput] = createSignal("1");

  let stageEl: HTMLDivElement | undefined;
  let viewportEl: HTMLDivElement | undefined;
  let contentEl: HTMLDivElement | undefined;
  let spineLineEl: HTMLDivElement | undefined;
  let edgeNextBtnEl: HTMLButtonElement | undefined;
  let bottomLeftBtnEl: HTMLButtonElement | undefined;
  let engine: LocalReaderEngine | null = null;

  // Preserve keyboard focus if the edge next button hides upon reaching the last page
  createEffect(
    () => snap().canTurnNext,
    (canTurn) => {
      if (!canTurn && edgeNextBtnEl && document.activeElement === edgeNextBtnEl) {
        bottomLeftBtnEl?.focus();
      }
    },
  );

  // Keep relink input synced when missing-file view appears
  createEffect(
    () => ({
      phase: snap().phase,
      url: snap().openResult?.source.url ?? "",
    }),
    ({ phase, url }) => {
      if (phase === "missing-file" && url) {
        setRelinkPath(url);
      }
    },
  );

  // Sync PDF jump input when current PDF page changes
  createEffect(
    () => snap().pdfPage,
    (p) => {
      setPdfJumpInput(String(p));
    },
  );

  onSettled(() => {
    const source = state.activeLocalSource;
    if (!source) return;

    const instance = new LocalReaderEngine(state.boot.settings, {
      onSnapshot: (next) => setSnap(next),
      onWorksUpdated: (works) => actions.updateWorks(works),
      onWorkUpdated: (work) => {
        actions.updateWorks(state.boot.works.map((w) => (w.workId === work.workId ? work : w)));
      },
      onSettingsUpdated: (settings) => actions.updateSettings(settings),
      isToolsDialogOpen: () => toolsOpen(),
    });
    engine = instance;
    const unregister = actions.registerLocalReader({
      dismissTools: () => {
        if (!toolsOpen()) return false;
        setToolsOpen(false);
        return true;
      },
      flush: () => instance.persistNow(),
      resize: () => instance.resize(),
      getInteractionEpoch: () => instance.getInteractionEpoch(),
      applySyncedSource: (updated) => instance.applySyncedSource(updated),
    });

    if (stageEl && viewportEl && contentEl && spineLineEl) {
      instance.attachDom({ stageEl, viewportEl, contentEl, spineLineEl });
    }
    void instance.open(source, state.localOpenResult, state.localContentChanged);

    return () => {
      unregister();
      instance.destroy();
      if (engine === instance) engine = null;
    };
  });

  async function handleBrowseRelink() {
    if (!isTauri) return;
    const picked = await ipc.pickLocalBookFile();
    if (picked) setRelinkPath(picked);
  }

  async function handleApplyRelink() {
    const nextPath = relinkPath().trim();
    if (!nextPath || !engine) return;
    try {
      const instance = engine;
      let result = await instance.relinkFile(nextPath);
      while (engine === instance && result?.confirmationRequired && confirm("檔案內容或識別資訊有變更。連結會保留原有錨點，還原精準度可能降低。確定連結？")) {
        result = await instance.relinkFile(nextPath, result);
      }
    } catch (err) {
      alert(`重新連結失敗：${err instanceof Error ? err.message : String(err)}`);
    }
  }

  return (
    <>
      <div
        class="local-reader-wrap"
        style={{
          display:
            snap().phase === "missing-file" || snap().phase === "error" ? "none" : undefined,
        }}
      >
        <Show when={snap().recoveryBanner}>
          {(banner) => (
            <div class="local-banner" id="local-recovery-banner">
              <span>{banner()}</span>
              <button
                type="button"
                class="btn quiet"
                id="btn-dismiss-banner"
                style={{ "min-height": "32px", padding: "2px 8px" }}
                onClick={() => engine?.dismissBanner()}
              >
                關閉
              </button>
            </div>
          )}
        </Show>

        <header class="local-zen-top" data-reader-chrome>
          <span class="local-chapter-label serif" id="local-chapter-label">
            {snap().chapterLabel}
          </span>
          <button
            type="button"
            class="btn quiet local-tools-btn"
            id="btn-local-tools"
            onClick={() => setToolsOpen(true)}
          >
            閱讀工具
          </button>
        </header>

        <div
          class="local-stage"
          id="local-stage"
          ref={(el) => {
            stageEl = el;
          }}
        >
          <Show when={snap().phase === "loading"}>
            <p class="meta">正在開啟《{state.activeLocalSource?.title ?? ""}》…</p>
          </Show>
          <div
            class="local-viewport"
            id="local-viewport"
            style={{ visibility: snap().phase === "ready" ? "visible" : "hidden" }}
            ref={(el) => {
              viewportEl = el;
            }}
          >
            <div
              class="local-content"
              id="local-content"
              ref={(el) => {
                contentEl = el;
              }}
            />
            <div
              class="local-spine-line"
              id="local-spine-line"
              aria-hidden="true"
              ref={(el) => {
                spineLineEl = el;
              }}
            />
          </div>
          <Show when={snap().phase === "ready" && snap().canTurnNext}>
            <button
              type="button"
              class="local-next-indicator"
              id="btn-edge-next"
              data-side={nextIndicator().side}
              data-dir={snap().effectivePageTurnDirection}
              aria-label={nextIndicator().ariaLabel}
              title={nextIndicator().ariaLabel}
              ref={(el) => {
                edgeNextBtnEl = el;
              }}
              onClick={() => void engine?.turnPageByVisualButton(nextIndicator().side)}
            >
              <span aria-hidden="true">{nextIndicator().glyph}</span>
            </button>
          </Show>
        </div>

        <footer class="local-zen-bottom" data-reader-chrome>
          <button
            type="button"
            class="btn quiet"
            id="btn-page-left"
            aria-label="向左翻頁"
            ref={(el) => {
              bottomLeftBtnEl = el;
            }}
            onClick={() => void engine?.turnPageByVisualButton("left")}
          >
            ‹
          </button>
          <span class="meta mono" id="local-page-indicator">
            {snap().pageIndicator}
          </span>
          <button
            type="button"
            class="btn quiet"
            id="btn-page-right"
            aria-label="向右翻頁"
            onClick={() => void engine?.turnPageByVisualButton("right")}
          >
            ›
          </button>
        </footer>
      </div>

      <Show when={snap().phase === "error"}>
        <div class="local-stage" style={{ height: "100dvh" }}>
          <div class="panel" style={{ "max-width": "34rem" }}>
            <h2 class="serif">無法開啟本機書籍</h2>
            <p class="alert">{snap().errorMessage}</p>
            <div class="row-actions" style={{ "margin-top": "12px" }}>
              <button
                type="button"
                class="btn primary"
                id="btn-local-err-back"
                onClick={() => void actions.requestBack()}
              >
                ← 返回書架
              </button>
            </div>
          </div>
        </div>
      </Show>

      <Show when={snap().phase === "missing-file" && snap().openResult}>
        {(opened) => (
          <div class="local-stage" style={{ height: "100dvh" }}>
            <div class="panel" style={{ "max-width": "36rem" }}>
              <h2 class="serif">找不到本機書檔</h2>
              <p class="meta">
                原路徑：<code>{opened().source.url}</code>
              </p>
              <p>
                檔案可能已被移動、重新命名或位於尚未掛載的同步資料夾。重新指定檔案位置後，原本的續讀進度會完整保留。
              </p>
              <div class="inline" style={{ "margin-top": "12px" }}>
                <label>
                  新檔案路徑
                  <input
                    type="text"
                    id="relink-path-input"
                    value={relinkPath()}
                    onInput={(e) => setRelinkPath(e.currentTarget.value)}
                  />
                </label>
                <button
                  type="button"
                  class="btn"
                  id="btn-relink-browse"
                  onClick={() => void handleBrowseRelink()}
                >
                  選擇檔案…
                </button>
              </div>
              <div
                class="row-actions"
                style={{ "margin-top": "14px", "justify-content": "space-between" }}
              >
                <button
                  type="button"
                  class="btn quiet"
                  id="btn-missing-back"
                  onClick={() => void actions.requestBack()}
                >
                  ← 返回書架
                </button>
                <button
                  type="button"
                  class="btn primary"
                  id="btn-relink-apply"
                  onClick={() => void handleApplyRelink()}
                >
                  套用新路徑並繼續閱讀
                </button>
              </div>
            </div>
          </div>
        )}
      </Show>

      <ModalDialog
        open={toolsOpen()}
        onClose={() => setToolsOpen(false)}
        id="tools"
        class="drawer"
        ariaLabel="閱讀工具"
      >
        <Show when={snap().openResult}>
          {(opened) => (
            <>
              <div class="overlay-head">
                <div>
                  <h2 class="serif">閱讀工具</h2>
                  <small class="meta">
                    {opened().work.title}
                    {opened().work.author ? ` · ${opened().work.author}` : ""}
                  </small>
                </div>
                <button
                  type="button"
                  class="btn quiet"
                  id="btn-close-local-tools"
                  onClick={() => setToolsOpen(false)}
                >
                  ✕
                </button>
              </div>

              <div class="overlay-body">
                <section class="overlay-section">
                  <h3>書籍與續讀定位</h3>
                  <dl class="kv">
                    <dt>來源格式</dt>
                    <dd>
                      <code>{opened().format.toUpperCase()}</code>
                    </dd>
                    <dt>識別鍵</dt>
                    <dd>
                      <code>{opened().source.identityKey}</code>
                    </dd>
                    <dt>檔案路徑</dt>
                    <dd>
                      <code>{opened().source.url}</code>
                    </dd>
                    <dt>全書頁數</dt>
                    <dd>{snap().pageIndicator}</dd>
                    <Show when={snap().localPageDesc}>
                      {(desc) => (
                        <>
                          <dt>本章頁數</dt>
                          <dd>{desc()}</dd>
                        </>
                      )}
                    </Show>
                  </dl>
                  <div class="anchor">
                    {snap().currentPosition?.firstLineSnippet
                      ? `首行錨點：「${snap().currentPosition?.firstLineSnippet}」`
                      : "目前位置尚未抽取文字錨點"}
                  </div>
                  <Show when={snap().currentPosition?.epubCfi}>
                    {(cfi) => <small class="meta mono">{cfi()}</small>}
                  </Show>
                </section>

                <Show
                  when={opened().format === "pdf"}
                  fallback={
                    <section class="overlay-section">
                      <h3>章節目錄 ({snap().tocCountLabel})</h3>
                      <select
                        id="sel-local-toc"
                        value={snap().activeTocKey}
                        onChange={(e) => {
                          const key = e.currentTarget.value;
                          const item = snap().tocItems.find((entry) => entry.tocKey === key);
                          if (!item) return;
                          setToolsOpen(false);
                          void engine?.jumpToTocItem(item);
                        }}
                      >
                        <For each={snap().tocItems}>
                          {(item) => (
                            <option value={item.tocKey} selected={item.tocKey === snap().activeTocKey}>
                              {item.title}
                            </option>
                          )}
                        </For>
                      </select>
                    </section>
                  }
                >
                  <section class="overlay-section">
                    <h3>前往指定頁數</h3>
                    <div class="inline">
                      <label>
                        頁碼 (1 – {snap().pdfNumPages})
                        <input
                          type="number"
                          id="inp-pdf-jump"
                          min={1}
                          max={snap().pdfNumPages}
                          value={pdfJumpInput()}
                          onInput={(e) => setPdfJumpInput(e.currentTarget.value)}
                        />
                      </label>
                      <button
                        type="button"
                        class="btn primary"
                        id="btn-pdf-jump"
                        onClick={() => {
                          const target = Number.parseInt(pdfJumpInput(), 10) || 1;
                          setToolsOpen(false);
                          void engine?.jumpToPdfPage(target);
                        }}
                      >
                        前往
                      </button>
                    </div>
                  </section>
                </Show>

                <section class="overlay-section">
                  <h3>文字排版與翻頁方向</h3>
                  <div class="seg" id="seg-local-dir">
                    <Show when={opened().detectedDirection}>
                      {(detDir) => (
                        <button
                          type="button"
                          class={["btn", { primary: snap().directionPref === "auto" }]}
                          onClick={() => void engine?.setDirectionPref("auto" as ReadingDirection)}
                        >
                          跟隨檔案 ({detDir()})
                        </button>
                      )}
                    </Show>
                    <button
                      type="button"
                      class={[
                        "btn",
                        {
                          primary:
                            snap().directionPref === "vertical-rl" ||
                            (snap().directionPref === "auto" && !opened().detectedDirection),
                        },
                      ]}
                      onClick={() => void engine?.setDirectionPref("vertical-rl")}
                    >
                      {DIRECTION_LABELS["vertical-rl"]}
                    </button>
                    <button
                      type="button"
                      class={["btn", { primary: snap().directionPref === "horizontal-tb" }]}
                      onClick={() => void engine?.setDirectionPref("horizontal-tb")}
                    >
                      {DIRECTION_LABELS["horizontal-tb"]}
                    </button>
                  </div>
                  <div class="seg" id="seg-local-turn-dir">
                    {(
                      [
                        ["auto", "翻頁：跟隨排版"],
                        ["rtl", "翻頁：右翻左 RTL (‹)"],
                        ["ltr", "翻頁：左翻右 LTR (›)"],
                      ] as const
                    ).map(([mode, label]) => (
                      <button
                        type="button"
                        class={["btn", { primary: snap().pageTurnPref === mode }]}
                        onClick={() => void engine?.setPageTurnDirection(mode as PageTurnDirection)}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                  <small class="meta">
                    目前排版：<code>{snap().effectiveDirection}</code> · 翻頁：
                    <code>{snap().effectivePageTurnDirection.toUpperCase()}</code>
                    {snap().effectivePageTurnDirection === "rtl" ? "（下一頁在左 ‹）" : "（下一頁在右 ›）"}
                  </small>
                </section>

                <section class="overlay-section">
                  <h3>版面與全域字體</h3>
                  <div class="seg" id="seg-local-spread">
                    {(
                      [
                        ["auto", "自動 (≥600px 對頁)"],
                        ["single", "單頁"],
                        ["paired", "雙頁對開"],
                      ] as const
                    ).map(([mode, label]) => (
                      <button
                        type="button"
                        class={["btn", { primary: snap().spreadPref === mode }]}
                        onClick={() => void engine?.setSpreadPref(mode as SpreadPref)}
                      >
                        {label}
                      </button>
                    ))}
                  </div>

                  <Show when={opened().format !== "pdf"}>
                    <div class="row-actions">
                      <span>
                        全域字級：<strong>{snap().fontSize}px</strong>
                      </span>
                      <button
                        type="button"
                        class="btn"
                        id="btn-font-dec"
                        onClick={() => void engine?.adjustFontSize(-1)}
                      >
                        A-
                      </button>
                      <button
                        type="button"
                        class="btn"
                        id="btn-font-inc"
                        onClick={() => void engine?.adjustFontSize(1)}
                      >
                        A+
                      </button>
                    </div>
                    <div class="seg" id="seg-local-font-family">
                      <button
                        type="button"
                        class={["btn", { primary: snap().fontFamily === "serif" }]}
                        onClick={() => void engine?.setFontFamily("serif")}
                      >
                        明體 · Noto Serif
                      </button>
                      <button
                        type="button"
                        class={["btn", { primary: snap().fontFamily === "sans" }]}
                        onClick={() => void engine?.setFontFamily("sans")}
                      >
                        黑體 · Noto Sans
                      </button>
                    </div>
                    <small class="meta">
                      字級與字型為全域設定，會套用至所有書籍並於重啟後保留。
                    </small>
                  </Show>
                </section>

                <section class="overlay-section">
                  <h3>作品狀態與檔案管理</h3>
                  <label>
                    整部作品狀態
                    <select
                      id="sel-local-work-status"
                      value={opened().work.status}
                      onChange={(e) => {
                        const next = e.currentTarget.value as WorkStatus;
                        void engine?.setWorkStatus(next).catch((err) => {
                          alert(`更新狀態失敗：${err instanceof Error ? err.message : String(err)}`);
                        });
                      }}
                    >
                      <For each={WORK_STATUSES}>
                        {(st) => <option value={st}>{WORK_STATUS_LABELS[st]}</option>}
                      </For>
                    </select>
                  </label>
                  <div
                    class="row-actions"
                    style={{ "justify-content": "space-between", "margin-top": "6px" }}
                  >
                    <button
                      type="button"
                      class="btn"
                      id="btn-local-relink"
                      onClick={() => {
                        setToolsOpen(false);
                        engine?.enterMissingFileView();
                      }}
                    >
                      重新指定檔案路徑
                    </button>
                    <button
                      type="button"
                      class="btn primary"
                      id="btn-local-back-shelf"
                      onClick={() => void actions.switchScreen("library")}
                    >
                      ← 返回書架
                    </button>
                  </div>
                </section>
              </div>
            </>
          )}
        </Show>
      </ModalDialog>
    </>
  );
}
