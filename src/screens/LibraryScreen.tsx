import { createMemo, For, Show, useContext } from "solid-js";
import { workCoverSrc } from "../coverThumbnail";
import type { WorkStatus, WorkSummary } from "../ipc";
import { groupWorksBySeries } from "../pagination";
import {
  DIRECTION_LABELS,
  effectiveDirection,
  formatPositionSummary,
  LANGUAGE_LABELS,
  pickHeroEntry,
  PROVIDER_LABELS,
  WORK_STATUS_LABELS,
} from "../presets";
import { AppStoreContext } from "../state/appStore";

const WORK_STATUSES: WorkStatus[] = ["unread", "reading", "read"];

function WorkCard(props: { work: WorkSummary; inSeriesGroup: boolean }) {
  const [, actions] = useContext(AppStoreContext);

  const totalSources = createMemo(() =>
    props.work.editions.reduce((acc, ed) => acc + ed.sources.length, 0),
  );

  const placeholderTitle = createMemo(() =>
    Array.from(props.work.title).slice(0, 6).join(""),
  );

  return (
    <article class="work" data-work-id={props.work.workId}>
      <div class="work-head">
        <div class="work-title-row">
          <Show
            when={workCoverSrc(props.work)}
            fallback={
              <div class="work-thumb placeholder" aria-hidden="true">
                {placeholderTitle()}
              </div>
            }
          >
            {(cover) => (
              <img
                class="work-thumb"
                src={cover()}
                alt={props.work.title}
                loading="lazy"
                decoding="async"
              />
            )}
          </Show>
          <div>
            <h3 class="serif">
              {props.work.title}{" "}
              <small class="meta">
                · {props.work.author || "佚名"} ({props.work.editions.length} 版本 / {totalSources()} 來源)
              </small>
            </h3>
            <Show
              when={
                (props.work.seriesName && !props.inSeriesGroup) ||
                props.work.volumeNumber
              }
            >
              <div class="row-actions" style={{ "margin-top": "4px" }}>
                <Show when={props.work.seriesName && !props.inSeriesGroup}>
                  <span class="badge">系列：{props.work.seriesName}</span>
                </Show>
                <Show when={props.work.volumeNumber}>
                  {(vol) => <span class="badge accent">第 {vol()} 冊</span>}
                </Show>
              </div>
            </Show>
          </div>
        </div>

        <div class="row-actions">
          <label class="work-status">
            狀態
            <select
              class="sel-work-status"
              value={props.work.status}
              onChange={(e) => {
                const status = e.currentTarget.value as WorkStatus;
                void actions.setWorkStatus(props.work.workId, status).catch((err) => {
                  alert(`變更狀態失敗：${err instanceof Error ? err.message : String(err)}`);
                });
              }}
            >
              <For each={WORK_STATUSES}>
                {(st) => <option value={st}>{WORK_STATUS_LABELS[st]}</option>}
              </For>
            </select>
          </label>
          <button
            type="button"
            class="btn btn-work-details"
            onClick={() => actions.openWorkDetails(props.work.workId)}
          >
            作品詳情
          </button>
        </div>
      </div>

      <For each={props.work.editions}>
        {(edition) => (
          <>
            <div class="edition">{edition.label || "原版"}</div>
            <For each={edition.sources}>
              {(source) => {
                const dir = createMemo(() => effectiveDirection(source));
                const posSummary = createMemo(() => formatPositionSummary(source.position));
                const langLabel = createMemo(() =>
                  source.language ? LANGUAGE_LABELS[source.language] || source.language : "",
                );
                return (
                  <div class="source">
                    <span class="tag">{PROVIDER_LABELS[source.providerId] || source.providerId}</span>
                    <div class="item">
                      <strong>{source.title}</strong>
                      <div class="pos">
                        <span class="badge accent">{DIRECTION_LABELS[dir()].split(" · ")[0]}</span>
                        <Show when={langLabel()}>
                          {(lang) => <span class="badge">{lang()}</span>}
                        </Show>
                        <Show when={source.contentMissing}><span class="badge accent">尚無本機內容</span></Show>
                        <span>{posSummary()}</span>
                        <Show when={source.position?.updatedAt}>
                          {(ts) => (
                            <span class="meta">{new Date(ts()).toLocaleTimeString()}</span>
                          )}
                        </Show>
                      </div>
                    </div>
                    <div class="row-actions">
                      <button
                        type="button"
                        class="btn primary btn-open-source"
                        onClick={() => void actions.openReaderForSource(source, props.work)}
                      >
                        {source.contentMissing ? "取得內容並續讀" : "打開"}
                      </button>
                      <Show when={totalSources() > 1}>
                        <button
                          type="button"
                          class="btn quiet btn-detach-source"
                          title="將此來源從作品獨立拆分"
                          onClick={() => {
                            if (!confirm("確定要將此來源獨立拆分為單獨作品？")) return;
                            void actions.detachSource(source.sourceId).catch((err) => {
                              alert(`獨立成書失敗：${err instanceof Error ? err.message : String(err)}`);
                            });
                          }}
                        >
                          獨立成書
                        </button>
                      </Show>
                    </div>
                  </div>
                );
              }}
            </For>
          </>
        )}
      </For>
    </article>
  );
}

export function LibraryScreen() {
  const [state, actions] = useContext(AppStoreContext);

  const hero = createMemo(() => pickHeroEntry(state.boot.works));
  const seriesGroups = createMemo(() => groupWorksBySeries(state.boot.works));

  return (
    <>
      <div class="heading">
        <h1 class="serif">我的書架</h1>
        <div class="row-actions">
          <button
            type="button"
            class="btn primary"
            id="btn-add-local-book"
            onClick={() => void actions.triggerLocalImport()}
          >
            ＋ 加入本機書籍
          </button>
          <button
            type="button"
            class="btn"
            id="btn-go-sources"
            onClick={() => void actions.switchScreen("sources")}
          >
            ＋ 開啟網站／Kindle
          </button>
        </div>
      </div>

      <Show when={hero()}>
        {(entry) => (
          <section class="hero">
            <Show
              when={workCoverSrc(entry().work)}
              fallback={
                <div class="cover" aria-hidden="true">
                  {entry().work.title}
                </div>
              }
            >
              {(cover) => (
                <div class="cover has-img">
                  <img
                    class="cover-img"
                    src={cover()}
                    alt={entry().work.title}
                    decoding="async"
                  />
                </div>
              )}
            </Show>
            <div>
              <small class="meta">
                上次閱讀 · {PROVIDER_LABELS[entry().source.providerId] || entry().source.providerId}
                {entry().work.volumeNumber ? ` · 第 ${entry().work.volumeNumber} 冊` : ""}
              </small>
              <h2 class="serif">{entry().work.title}</h2>
              <p class="meta">
                {entry().work.author || "佚名"} · {formatPositionSummary(entry().source.position)}
                <Show when={entry().source.contentMissing}>　<span class="badge accent">尚無本機內容</span></Show>
              </p>
              <div class="row-actions">
                <button
                  type="button"
                  class="btn primary"
                  id="btn-hero-resume"
                  onClick={() => void actions.openReaderForSource(entry().source, entry().work)}
                >
                  {entry().source.contentMissing ? "取得內容並續讀" : "繼續閱讀　→"}
                </button>
              </div>
            </div>
          </section>
        )}
      </Show>

      <div class="heading">
        <h2>所有作品</h2>
        <small class="meta">{state.boot.works.length} 部作品</small>
      </div>

      <div class="stack">
        <Show
          when={state.boot.works.length > 0}
          fallback={
            <div class="empty">
              <p>書架上尚無任何作品。前往「開啟／加入網站與 Kindle」探索並閱讀。</p>
            </div>
          }
        >
          <For each={seriesGroups()}>
            {(group) => (
              <Show
                when={group.seriesName}
                fallback={<WorkCard work={group.works[0]!} inSeriesGroup={false} />}
              >
                {(seriesName) => (
                  <section class="series-group">
                    <header class="series-group-head">
                      <h3 class="serif">{seriesName()}</h3>
                      <span class="badge accent">系列 · {group.works.length} 冊</span>
                    </header>
                    <For each={group.works}>
                      {(work) => <WorkCard work={work} inSeriesGroup={true} />}
                    </For>
                  </section>
                )}
              </Show>
            )}
          </For>
        </Show>
      </div>
    </>
  );
}
