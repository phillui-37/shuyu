import { createEffect, createMemo, createSignal, For, Show, useContext } from "solid-js";
import {
  downscaleCoverDataUrl,
  ensurePdfCoverThumbnailForSource,
  workCoverSrc,
} from "../coverThumbnail";
import {
  ipc,
  type CandidateMatch,
  type ReadingDirection,
  type SourceRelation,
} from "../ipc";
import {
  DIRECTION_LABELS,
  IDENTIFIER_QUALITY_LABELS,
  LANGUAGE_LABELS,
  PROVIDER_LABELS,
  RELATION_LABELS,
} from "../presets";
import { AppStoreContext } from "../state/appStore";
import { ModalDialog } from "./ModalDialog";

type RelationChoice = SourceRelation | "reuse-source";

export function LocalImportDialog() {
  const [state, actions] = useContext(AppStoreContext);

  const response = createMemo(() =>
    state.dialog.kind === "local-import" ? state.dialog.response : null,
  );
  const isOpen = createMemo(() => response() !== null);
  const binding = createMemo(() => state.dialog.kind === "local-import" ? state.dialog.davBinding : undefined);

  const [title, setTitle] = createSignal("");
  const [author, setAuthor] = createSignal("");
  const [seriesName, setSeriesName] = createSignal("");
  const [volumeNumber, setVolumeNumber] = createSignal("");
  const [language, setLanguage] = createSignal("");
  const [editionLabel, setEditionLabel] = createSignal("");
  const [identityKey, setIdentityKey] = createSignal("");
  const [directionPref, setDirectionPref] = createSignal<ReadingDirection>("vertical-rl");
  const [relationChoice, setRelationChoice] = createSignal<RelationChoice>("separate");
  const [targetWorkId, setTargetWorkId] = createSignal("");
  const [candidates, setCandidates] = createSignal<CandidateMatch[]>([]);
  const [reuseSourceId, setReuseSourceId] = createSignal<string | null>(null);
  const [reuseLabel, setReuseLabel] = createSignal<string | null>(null);
  const [tipOpen, setTipOpen] = createSignal(false);

  let dupTimer: number | undefined;

  // Initialize form state whenever a new inspection response opens
  createEffect(
    () => response(),
    (resp) => {
      window.clearTimeout(dupTimer);
      if (!resp) return;
      const { inspection } = resp;
      const isTxt = inspection.format === "txt";
      const exactHash = resp.candidates.find((c) => c.kind === "exact-source-hash");
      const exactId = resp.candidates.find((c) => c.kind === "exact-identity-key");

      const fileTitle = inspection.fileName.replace(/\.[^.]+$/u, "");
      setTitle(isTxt && !binding() ? "" : inspection.title || (binding() ? fileTitle : ""));
      setAuthor(isTxt ? "" : inspection.author || "");
      setSeriesName(isTxt ? "" : inspection.seriesName || "");
      setVolumeNumber(isTxt ? "" : inspection.volumeNumber || "");
      setLanguage(inspection.language?.trim() || "");
      setEditionLabel(inspection.editionLabel || "");
      setIdentityKey(inspection.identityKey || "");
      setDirectionPref(inspection.detectedDirection ? "auto" : "vertical-rl");
      setCandidates(resp.candidates);
      setTipOpen(false);
      setTargetWorkId(state.boot.works[0]?.workId ?? "");

      if (exactHash?.sourceId) {
        setReuseSourceId(exactHash.sourceId);
        setReuseLabel("沿用既有來源並更新路徑（保留原進度）");
        setRelationChoice("reuse-source");
      } else if (exactId && state.boot.works.length > 0) {
        setReuseSourceId(null);
        setReuseLabel(null);
        setRelationChoice("same-edition");
        setTargetWorkId(exactId.workId);
      } else {
        setReuseSourceId(null);
        setReuseLabel(null);
        setRelationChoice("separate");
      }

      return () => {
        window.clearTimeout(dupTimer);
      };
    },
  );

  async function refreshCandidates() {
    const resp = response();
    const titleVal = title().trim();
    if (!resp || !titleVal) return;
    try {
      const next = await ipc.matchLocalCandidates({
        providerId: resp.inspection.providerId,
        fileHash: resp.inspection.fileHash,
        identityKey: identityKey().trim() || resp.inspection.identityKey || null,
        title: titleVal,
        author: author().trim() || null,
        editionLabel: editionLabel().trim() || null,
      });
      setCandidates(next);
    } catch {
      // ignore transient match errors while typing
    }
  }

  function scheduleCandidateRefresh() {
    window.clearTimeout(dupTimer);
    dupTimer = window.setTimeout(() => {
      void refreshCandidates();
    }, 260);
  }

  async function handleSubmit(e: SubmitEvent) {
    e.preventDefault();
    const resp = response();
    const cleanTitle = title().trim();
    if (!resp || !cleanTitle) return;

    const { inspection } = resp;
    const chosenRel = relationChoice();
    const chosenReuse = reuseSourceId();
    const isReuse = chosenRel === "reuse-source" && Boolean(chosenReuse);
    const relation: SourceRelation = isReuse ? "separate" : (chosenRel as SourceRelation);
    const targetId =
      !isReuse && (relation === "same-edition" || relation === "translation")
        ? targetWorkId() || null
        : null;

    const rawIdKey = identityKey().trim() || inspection.identityKey || "";
    const resolvedIdentityKey =
      rawIdKey || `${inspection.providerId}:sha256:${inspection.fileHash.slice(0, 24)}`;

    try {
      const compactCover = await downscaleCoverDataUrl(inspection.coverDataUrl);
      const works = await ipc.upsertSourceAndPosition({
        sourceId: isReuse ? chosenReuse : undefined,
        targetWorkId: targetId,
        relation,
        providerId: inspection.providerId,
        identityKey: resolvedIdentityKey,
        title: cleanTitle,
        author: author().trim(),
        url: inspection.filePath,
        language: language().trim() || null,
        seriesName: seriesName().trim() || null,
        volumeNumber: volumeNumber().trim() || null,
        coverDataUrl: compactCover,
        fileHash: inspection.fileHash,
        fileSize: inspection.fileSize,
        editionLabel: editionLabel().trim() || null,
        detectedDirection: inspection.detectedDirection ?? null,
        directionPref: directionPref(),
        position: null,
      }, binding());

      const allPairs = works.flatMap((w) =>
        w.editions.flatMap((ed) => ed.sources.map((s) => ({ w, s }))),
      );
      const matched =
        (chosenReuse && allPairs.find((p) => p.s.sourceId === chosenReuse)) ||
        allPairs.find(
          (p) => p.s.fileHash === inspection.fileHash && p.s.url === inspection.filePath,
        ) ||
        allPairs.find((p) => p.s.identityKey === resolvedIdentityKey);

      if (inspection.format === "pdf" && matched && !workCoverSrc(matched.w)) {
        void ensurePdfCoverThumbnailForSource(
          matched.s.sourceId,
          matched.w.workId,
          actions.updateWorks,
        );
      }

      await actions.completeLocalImport(works, matched?.s ?? null, cleanTitle);
    } catch (err) {
      alert(`加入書架失敗：${err instanceof Error ? err.message : String(err)}`);
    }
  }

  return (
    <ModalDialog
      open={isOpen()}
      onClose={() => actions.closeDialog()}
      id="relation"
      class="sheet"
      ariaLabel="加入本機書籍"
    >
      <Show when={response()}>
        {(resp) => {
          const inspection = createMemo(() => resp().inspection);
          const isTxt = createMemo(() => inspection().format === "txt");
          const isPdf = createMemo(() => inspection().format === "pdf");
          const dirDesc = createMemo(() => {
            const det = inspection().detectedDirection;
            return det ? `檔案標示：${DIRECTION_LABELS[det]}` : "未標示方向（預設直排 vertical-rl）";
          });
          const detectedLangBadge = createMemo(() => {
            const code = inspection().language?.trim() || "";
            if (!code) return "";
            return `語言：${LANGUAGE_LABELS[code] ? `${LANGUAGE_LABELS[code]} (${code})` : code}`;
          });
          const extraFacts = createMemo(() => {
            const ins = inspection();
            const parts: string[] = [];
            if (ins.encoding) parts.push(`編碼：${ins.encoding}`);
            if (typeof ins.chapterCount === "number") parts.push(`${ins.chapterCount} 節`);
            if (typeof ins.pageCount === "number") parts.push(`${ins.pageCount} 頁`);
            if (typeof ins.totalChars === "number") parts.push(`${ins.totalChars.toLocaleString()} 字`);
            parts.push(`${Math.max(1, Math.round(ins.fileSize / 1024))} KB`);
            return parts.join(" · ");
          });

          return (
            <>
              <div class="overlay-head">
                <div>
                  <h2 class="serif">加入本機書籍</h2>
                  <small class="meta">
                    {PROVIDER_LABELS[inspection().providerId] || inspection().providerId} ·{" "}
                    {inspection().fileName}
                  </small>
                </div>
                <button
                  type="button"
                  class="btn quiet"
                  id="btn-close-local-import"
                  onClick={() => actions.closeDialog()}
                >
                  ✕
                </button>
              </div>

              <form
                id="form-local-import"
                class="overlay-body"
                onSubmit={(e) => void handleSubmit(e)}
              >
                <div class="overlay-section">
                  <div class="import-summary-row">
                    <Show when={inspection().coverDataUrl}>
                      {(cover) => (
                        <img class="import-cover-preview" src={cover()} alt="書籍封面預覽" />
                      )}
                    </Show>
                    <div class="import-summary-meta">
                      <div class="row-actions">
                        <span class="badge accent">{inspection().format.toUpperCase()}</span>
                        <span class="badge">
                          {IDENTIFIER_QUALITY_LABELS[inspection().identifierQuality] ||
                            inspection().identifierQuality}
                        </span>
                        <span class="badge">{dirDesc()}</span>
                        <Show when={detectedLangBadge()}>
                          {(badge) => <span class="badge accent">{badge()}</span>}
                        </Show>
                      </div>
                      <small class="meta">
                        {extraFacts()} · SHA-256 <code>{inspection().fileHash.slice(0, 12)}…</code>
                      </small>
                      <Show when={inspection().metadataIncomplete}>
                        <p class="alert">
                          {isTxt()
                            ? "TXT 免自動抽取書目資料，請手動填寫書名與可選版本／譯本名稱。"
                            : "此檔案缺少完整書目或有效 ISBN，請核對或補充書名與版本資訊。"}
                        </p>
                      </Show>
                    </div>
                  </div>
                </div>

                <div class="overlay-section">
                  <label>
                    書名 {isTxt() ? <small>必填，不會自動推測</small> : null}
                    <input
                      type="text"
                      id="loc-title"
                      required
                      placeholder={isTxt() ? "輸入書名..." : "未命名書籍"}
                      value={title()}
                      onInput={(e) => {
                        setTitle(e.currentTarget.value);
                        scheduleCandidateRefresh();
                      }}
                    />
                  </label>
                  <label>
                    作者
                    <input
                      type="text"
                      id="loc-author"
                      placeholder={isTxt() ? "選填" : "佚名"}
                      value={author()}
                      onInput={(e) => setAuthor(e.currentTarget.value)}
                    />
                  </label>
                  <div class="inline">
                    <label style={{ flex: "2" }}>
                      系列名稱 <small>選填，同系列將自動分組</small>
                      <input
                        type="text"
                        id="loc-series"
                        placeholder="例如：はにとらっ！"
                        value={seriesName()}
                        onInput={(e) => setSeriesName(e.currentTarget.value)}
                      />
                    </label>
                    <label style={{ flex: "1", "min-width": "96px" }}>
                      卷數／集數
                      <input
                        type="text"
                        id="loc-volume"
                        placeholder="例如：3"
                        value={volumeNumber()}
                        onInput={(e) => setVolumeNumber(e.currentTarget.value)}
                      />
                    </label>
                  </div>
                  <div class="inline">
                    <label>
                      語言 <small>自動偵測，可手動覆寫</small>
                      <input
                        type="text"
                        id="loc-language"
                        list="loc-lang-list"
                        placeholder="ja / zh-Hant / zh-Hans / en"
                        value={language()}
                        onInput={(e) => setLanguage(e.currentTarget.value)}
                      />
                      <datalist id="loc-lang-list">
                        <For each={Object.entries(LANGUAGE_LABELS)}>
                          {([code, label]) => <option value={code}>{label}</option>}
                        </For>
                      </datalist>
                    </label>
                    <label>
                      版本／譯本標記
                      <input
                        type="text"
                        id="loc-edition"
                        placeholder="例如：原版、台版、文庫版"
                        value={editionLabel()}
                        onInput={(e) => {
                          setEditionLabel(e.currentTarget.value);
                          scheduleCandidateRefresh();
                        }}
                      />
                    </label>
                  </div>
                  <label>
                    閱讀方向
                    <select
                      id="loc-direction"
                      value={directionPref()}
                      onChange={(e) => setDirectionPref(e.currentTarget.value as ReadingDirection)}
                    >
                      <Show when={inspection().detectedDirection}>
                        {(det) => <option value="auto">跟隨檔案 ({det()})</option>}
                      </Show>
                      <option value="vertical-rl">{DIRECTION_LABELS["vertical-rl"]}</option>
                      <option value="horizontal-tb">{DIRECTION_LABELS["horizontal-tb"]}</option>
                    </select>
                  </label>
                  <Show when={!isTxt()}>
                    <label>
                      識別鍵 (ISBN / 出版 ID，選填或自動帶入)
                      <input
                        type="text"
                        id="loc-identity"
                        placeholder="例如：isbn:978..."
                        value={identityKey()}
                        onInput={(e) => setIdentityKey(e.currentTarget.value)}
                      />
                    </label>
                  </Show>
                </div>

                <Show when={candidates().length > 0}>
                  <div class="overlay-section" id="loc-candidates-box">
                    <h3>偵測到可能相關的書庫記錄</h3>
                    <div class="stack">
                      <For each={candidates()}>
                        {(c) => (
                          <div class="panel" style={{ padding: "10px 14px" }}>
                            <div
                              class="work-head"
                              style={{ "border-bottom": "0", "padding-bottom": "4px" }}
                            >
                              <strong>
                                《{c.workTitle}》{c.editionLabel ? ` · ${c.editionLabel}` : ""}
                              </strong>
                              <span
                                class={[
                                  "badge",
                                  { accent: c.kind === "exact-source-hash" },
                                ]}
                              >
                                {c.kind}
                              </span>
                            </div>
                            <p>
                              <small class="meta">{c.reason}</small>
                            </p>
                            <div class="row-actions" style={{ "margin-top": "6px" }}>
                              <Show
                                when={
                                  c.sourceId &&
                                  (c.kind === "exact-source-hash" ||
                                    c.kind === "exact-identity-key" ||
                                    isTxt())
                                }
                              >
                                <button
                                  type="button"
                                  class="btn quiet btn-cand-reuse"
                                  onClick={() => {
                                    if (!c.sourceId) return;
                                    setReuseSourceId(c.sourceId);
                                    setReuseLabel(`沿用《${c.workTitle}》原來源（保留原進度）`);
                                    setRelationChoice("reuse-source");
                                  }}
                                >
                                  沿用此來源（保留進度）
                                </button>
                              </Show>
                              <button
                                type="button"
                                class="btn quiet btn-cand-same"
                                onClick={() => {
                                  setReuseSourceId(null);
                                  setRelationChoice("same-edition");
                                  setTargetWorkId(c.workId);
                                }}
                              >
                                歸入同一版本
                              </button>
                              <button
                                type="button"
                                class="btn quiet btn-cand-trans"
                                onClick={() => {
                                  setReuseSourceId(null);
                                  setRelationChoice("translation");
                                  setTargetWorkId(c.workId);
                                }}
                              >
                                歸為另一譯本／版本
                              </button>
                            </div>
                          </div>
                        )}
                      </For>
                    </div>
                  </div>
                </Show>

                <div class="overlay-section">
                  <label>
                    <span class="label-with-tip">
                      <span>入庫方式</span>
                      <button
                        type="button"
                        class="info-tip-btn"
                        id="btn-loc-rel-tip"
                        aria-expanded={tipOpen() ? "true" : "false"}
                        aria-controls="loc-rel-tip-panel"
                        title="查看入庫方式說明"
                        onClick={(e) => {
                          e.preventDefault();
                          setTipOpen((prev) => !prev);
                        }}
                      >
                        ?
                      </button>
                    </span>
                    <select
                      id="loc-relation"
                      value={relationChoice()}
                      onChange={(e) => {
                        const next = e.currentTarget.value as RelationChoice;
                        if (next !== "reuse-source") {
                          setReuseSourceId(null);
                        }
                        setRelationChoice(next);
                      }}
                    >
                      <Show when={reuseLabel()}>
                        {(lbl) => <option value="reuse-source">{lbl()}</option>}
                      </Show>
                      <option value="separate">{RELATION_LABELS["separate"]}</option>
                      <Show when={state.boot.works.length > 0}>
                        <option value="same-edition">{RELATION_LABELS["same-edition"]}</option>
                        <option value="translation">{RELATION_LABELS["translation"]}</option>
                      </Show>
                    </select>
                  </label>

                  <Show when={tipOpen()}>
                    <div class="info-tip-panel" id="loc-rel-tip-panel">
                      <ul>
                        <li>
                          <strong>沿用既有來源（保留進度）</strong>
                          ：檔案內容相同（例如改名或移動位置），僅更新檔案路徑並完整保留原進度。
                        </li>
                        <li>
                          <strong>獨立成書 · separate</strong>
                          ：在書架建立一部獨立作品；同一系列的不同冊數請選此項，再靠「系列名稱／卷數」自動歸組。
                        </li>
                        <li>
                          <strong>同一版本，另加來源 · same-edition</strong>
                          ：與書架既有作品為同一版本（例如同時有 Kindle 與本機 EPUB），合併在同一版本下並各自保存進度。
                        </li>
                        <li>
                          <strong>同一作品，另一譯本／版本 · translation</strong>
                          ：同一部作品的不同語言或譯本（例如日文原版與繁中譯本），在同一作品卡片下分列版本。
                        </li>
                      </ul>
                    </div>
                  </Show>

                  <Show
                    when={
                      state.boot.works.length > 0 &&
                      (relationChoice() === "same-edition" || relationChoice() === "translation")
                    }
                  >
                    <label id="loc-target-wrap">
                      對應既有作品
                      <select
                        id="loc-target-work"
                        value={targetWorkId()}
                        onChange={(e) => setTargetWorkId(e.currentTarget.value)}
                      >
                        <For each={state.boot.works}>
                          {(w) => (
                            <option value={w.workId}>
                              《{w.title}》({w.author || "佚名"})
                            </option>
                          )}
                        </For>
                      </select>
                    </label>
                  </Show>

                  <Show when={isPdf() && !inspection().identityKey}>
                    <small class="meta">
                      提示：缺少 ISBN 的 PDF 可於上方補充識別或手動指定所屬作品與版本。
                    </small>
                  </Show>
                </div>
              </form>

              <div class="overlay-foot">
                <Show when={isTxt()} fallback={<span />}>
                  <button
                    type="button"
                    class="btn quiet"
                    id="btn-check-txt-dup"
                    onClick={() => void refreshCandidates()}
                  >
                    檢查既有重複
                  </button>
                </Show>
                <div class="row-actions">
                  <button
                    type="button"
                    class="btn"
                    id="btn-cancel-local-import"
                    onClick={() => actions.closeDialog()}
                  >
                    取消
                  </button>
                  <button type="submit" form="form-local-import" class="btn primary">
                    加入書架並閱讀
                  </button>
                </div>
              </div>
            </>
          );
        }}
      </Show>
    </ModalDialog>
  );
}
