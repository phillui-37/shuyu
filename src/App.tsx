import { createMemo, Errored, For, Match, onSettled, Show, Switch, useContext } from "solid-js";
import { ipc, onAppEvent } from "./ipc";
import { dispatchSystemBackRequest } from "./stage5-lifecycle";
import { ExternalToolsDialog } from "./components/ExternalToolsDialog";
import { LocalImportDialog } from "./components/LocalImportDialog";
import { MissingContentDialog } from "./components/MissingContentDialog";
import { ShelfTagsDialog } from "./components/ShelfTagsDialog";
import { UpdateDialog } from "./components/UpdateDialog";
import { WorkDetailsDialog } from "./components/WorkDetailsDialog";
import { SyncScreen } from "./screens/SyncScreen";
import { WebDavScreen } from "./screens/WebDavScreen";
import { RelationDialog } from "./components/RelationDialog";
import { ExternalReaderScreen } from "./screens/ExternalReaderScreen";
import { LibraryScreen } from "./screens/LibraryScreen";
import { LocalReaderScreen } from "./screens/LocalReaderScreen";
import { SourcesScreen } from "./screens/SourcesScreen";
import { Stage1ChecksScreen } from "./screens/Stage1ChecksScreen";
import { DEV_CHECKS_ENABLED } from "./devChecks";
import { AppStoreContext, createAppStore, type Screen } from "./state/appStore";

const NAV_TABS: ReadonlyArray<{ key: Screen; label: string; shortLabel: string }> = [
  { key: "library", label: "書架", shortLabel: "書架" },
  { key: "sources", label: "開啟／加入網站與 Kindle", shortLabel: "網站" },
  { key: "webdav", label: "WebDAV 書庫", shortLabel: "WebDAV" },
  { key: "sync", label: "同步", shortLabel: "同步" },
  ...(DEV_CHECKS_ENABLED
    ? [{ key: "stage1-checks" as const, label: "Stage 1 驗收矩陣", shortLabel: "驗收" }]
    : []),
];

function NavIcon(props: { screen: Screen }) {
  return (
    <Switch>
      <Match when={props.screen === "library"}>
        <svg class="nav-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" />
          <path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2z" />
        </svg>
      </Match>
      <Match when={props.screen === "sources"}>
        <svg class="nav-icon" viewBox="0 0 24 24" aria-hidden="true">
          <circle cx="12" cy="12" r="9" />
          <path d="M3 12h18" />
          <path d="M12 3a14 14 0 0 1 3.5 9A14 14 0 0 1 12 21a14 14 0 0 1-3.5-9A14 14 0 0 1 12 3z" />
        </svg>
      </Match>
      <Match when={props.screen === "webdav"}>
        <svg class="nav-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M17.5 19H7a4.5 4.5 0 0 1-.5-8.97A6 6 0 0 1 18.2 8.5 4 4 0 0 1 17.5 19z" />
        </svg>
      </Match>
      <Match when={props.screen === "sync"}>
        <svg class="nav-icon" viewBox="0 0 24 24" aria-hidden="true">
          <path d="M21 12a9 9 0 0 0-15.5-6.3L3 8" />
          <path d="M3 3v5h5" />
          <path d="M3 12a9 9 0 0 0 15.5 6.3L21 16" />
          <path d="M16 16h5v5" />
        </svg>
      </Match>
      {DEV_CHECKS_ENABLED ? (
        <Match when={props.screen === "stage1-checks"}>
          <svg class="nav-icon" viewBox="0 0 24 24" aria-hidden="true">
            <path d="M9 11l3 3L22 4" />
            <path d="M21 12v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h11" />
          </svg>
        </Match>
      ) : null}
    </Switch>
  );
}

function Shell() {
  const [state, actions] = useContext(AppStoreContext);
  const isReaderMode = createMemo(
    () => state.screen === "external-reader" || state.screen === "local-reader",
  );

  onSettled(() => {
    const checkpoint = (observe = false) => void actions.checkpoint(observe).catch((error) => actions.setNotice(String(error)));
    const pause = () => void actions.handleAppPause();
    const resume = () => void actions.handleAppResume();
    const blur = () => checkpoint(false);
    const visibility = () => {
      if (document.hidden) pause();
      else resume();
    };
    const resize = () => actions.resizeReader();
    const visualViewport = window.visualViewport;
    let disposed = false;
    const listeners: Array<() => void> = [];
    const keep = (unlisten: () => void) => {
      if (disposed) unlisten();
      else listeners.push(unlisten);
    };
    const lifecycle = onAppEvent("app-lifecycle-state", ({ state }) => {
      if (disposed) return;
      if (state === "paused") pause();
      if (state === "resumed") resume();
      if (state === "resized") resize();
    });
    void lifecycle.then(keep).then(async () => {
      if (disposed) return;
      keep(await onAppEvent("app-close-requested", ({ requestId }) => {
        if (disposed) return;
        void actions.handleAppClose(requestId);
      }));
      if (disposed) return;
      keep(await onAppEvent("app-back-requested", ({ requestId }) => {
        if (disposed) return;
        const reportError = (error: unknown) => actions.setNotice(String(error));
        void dispatchSystemBackRequest(requestId, ipc.ackBackRequest, actions.requestBack, reportError)
          .catch(reportError);
      }));
      if (disposed) return;
      keep(await onAppEvent("app-safe-area-changed", ({ top, right, bottom, left }) => {
        if (disposed) return;
        const root = document.documentElement;
        root.style.setProperty("--safe-top", `${Math.max(0, top).toFixed(2)}px`);
        root.style.setProperty("--safe-right", `${Math.max(0, right).toFixed(2)}px`);
        root.style.setProperty("--safe-bottom", `${Math.max(0, bottom).toFixed(2)}px`);
        root.style.setProperty("--safe-left", `${Math.max(0, left).toFixed(2)}px`);
        root.dataset.nativeSafeArea = "true";
        resize();
      }));
      if (disposed) return;
      keep(await onAppEvent("app-open-local-file", ({ path, fileName }) => {
        if (disposed) return;
        void actions.handleIncomingLocalFile(path, fileName);
      }));
      if (disposed) return;
      const pending = await ipc.takePendingOpenFile();
      if (!disposed && pending?.path) {
        void actions.handleIncomingLocalFile(pending.path, pending.fileName);
      }
    }).catch((error) => actions.setNotice(String(error)));
    document.addEventListener("visibilitychange", visibility);
    window.addEventListener("pagehide", pause);
    window.addEventListener("blur", blur);
    window.addEventListener("resize", resize);
    window.addEventListener("orientationchange", resize);
    visualViewport?.addEventListener("resize", resize);
    const timer = window.setInterval(() => {
      if (!document.hidden) checkpoint(true);
    }, 5000);
    return () => {
      disposed = true;
      listeners.forEach((unlisten) => unlisten());
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", visibility);
      window.removeEventListener("pagehide", pause);
      window.removeEventListener("blur", blur);
      window.removeEventListener("resize", resize);
      window.removeEventListener("orientationchange", resize);
      visualViewport?.removeEventListener("resize", resize);
    };
  });

  const syncBadge = createMemo(() => {
    const summary = state.syncState;
    if (!summary) return "";
    const count = summary.pendingChangesCount + summary.conflicts.length;
    return [summary.offline ? "離線" : "", count ? String(count) : ""].filter(Boolean).join(" · ");
  });

  const mobileSyncBadge = createMemo(() => {
    const summary = state.syncState;
    if (!summary) return "";
    const count = summary.pendingChangesCount + summary.conflicts.length;
    if (count > 0) return count > 99 ? "99+" : String(count);
    return summary.offline ? "!" : "";
  });

  const activeTabLabel = createMemo(
    () => NAV_TABS.find((t) => t.key === state.screen)?.label ?? "",
  );

  return (
    <>
      <main id="app">
        <header class="masthead">
          <span class="brand">
            <span class="mark" aria-hidden="true">
              ◧
            </span>{" "}
            Shuyu
          </span>
          <Show when={!isReaderMode() && activeTabLabel()}>
            <span class="masthead-current">{activeTabLabel()}</span>
          </Show>
          <nav id="nav" aria-label="主選單">
            <Show when={!isReaderMode()}>
              <For each={NAV_TABS}>
                {(tab) => (
                  <button
                    type="button"
                    class="btn quiet"
                    data-nav={tab.key}
                    aria-current={state.screen === tab.key ? "page" : undefined}
                    onClick={() => void actions.switchScreen(tab.key)}
                  >
                    <span class="nav-icon-wrap">
                      <NavIcon screen={tab.key} />
                      <Show when={tab.key === "sync" && mobileSyncBadge()}>
                        <span class="nav-dot-badge" aria-hidden="true">{mobileSyncBadge()}</span>
                      </Show>
                    </span>
                    <span class="nav-label-full">{tab.label}</span>
                    <span class="nav-label-short">{tab.shortLabel}</span>
                    <Show when={tab.key === "sync" && syncBadge()}>
                      <span class="badge accent sync-badge nav-desktop-badge">{syncBadge()}</span>
                    </Show>
                  </button>
                )}
              </For>
            </Show>
          </nav>
        </header>

        <div id="screen">
          <Switch>
            <Match when={state.screen === "library"}>
              <LibraryScreen />
            </Match>
            <Match when={state.screen === "sources"}>
              <SourcesScreen />
            </Match>
            <Match when={state.screen === "webdav"}>
              <WebDavScreen />
            </Match>
            <Match when={state.screen === "sync"}>
              <SyncScreen />
            </Match>
            <Match when={state.screen === "external-reader"}>
              <ExternalReaderScreen />
            </Match>
            <Match when={state.screen === "local-reader"}>
              <LocalReaderScreen />
            </Match>
            {DEV_CHECKS_ENABLED ? (
              <Match when={state.screen === "stage1-checks"}>
                <Stage1ChecksScreen />
              </Match>
            ) : null}
          </Switch>
        </div>

        <p id="notice" class="notice" role="status" aria-live="polite">
          {state.notice}
        </p>

        <footer id="footer" class="runtime">
          <Show when={!isReaderMode()}>
            <div>
              <span>
                環境：<strong>{state.boot.platform}</strong> ({state.boot.arch})
              </span>{" "}
              ·{" "}
              <span>
                模式：<strong>{state.boot.portable ? "Portable 免安裝" : "標準安裝"}</strong>
              </span>{" "}
              ·{" "}
              <span>
                資料目錄：<code>{state.boot.dataDir || "預設路徑"}</code>
              </span>
            </div>
            <div class="runtime-actions">
              <small>
                Shuyu v{state.boot.appVersion || "0.1.0"} · Wabi-sabi 侘寂排印
              </small>
              <button
                type="button"
                class="btn quiet runtime-update-btn"
                id="btn-check-update"
                onClick={actions.openUpdateDialog}
              >
                檢查更新
                <Show when={state.updateInfo?.status === "updateAvailable"}>
                  <span class="badge accent">
                    v{state.updateInfo?.latestVersion}
                  </span>
                </Show>
              </button>
            </div>
          </Show>
        </footer>
      </main>

      <ExternalToolsDialog />
      <RelationDialog />
      <LocalImportDialog />
      <MissingContentDialog />
      <WorkDetailsDialog />
      <ShelfTagsDialog />
      <UpdateDialog />
    </>
  );
}

export function App() {
  const store = createAppStore();

  return (
    <Errored
      fallback={(err, reset) => (
        <main id="app">
          <div class="panel" style={{ "margin-top": "32px" }}>
            <h2 class="serif">介面發生未預期錯誤</h2>
            <p class="alert">{String(err())}</p>
            <div class="row-actions">
              <button type="button" class="btn primary" onClick={reset}>
                重試
              </button>
            </div>
          </div>
        </main>
      )}
    >
      <AppStoreContext value={store}>
        <Shell />
      </AppStoreContext>
    </Errored>
  );
}
