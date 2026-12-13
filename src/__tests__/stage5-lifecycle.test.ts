import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  computeSegmentedTextLayout,
  computeSpreadLayout,
  createAutoSyncCoordinator,
  createExternalCheckpoint,
  createLifecycleSaveCoordinator,
  createReflowCoordinator,
  dispatchBackNavigation,
  dispatchSystemBackRequest,
  positionSignature,
  withTimeout,
  type SyncTrigger,
} from "../stage5-lifecycle.ts";
import { ipc } from "../ipc.ts";
import { LocalReaderEngine } from "../reader/localReaderEngine.ts";
import type { LocalBookOpenResult, SourcePosition } from "../types.ts";
import {
  parsePortableArgs,
  resolvePortableReleaseExe,
  stagePortable,
} from "../../scripts/package-win-portable.mjs";
import {
  buildTauriWinArgs,
  findBuiltMsi,
  parseWinBuildArgs,
  resolveWinDevChecksEnv,
  resolveWinTargetSpec,
} from "../../scripts/build-win.mjs";
import {
  discoverJavaHomeCandidates,
  extractWindowsSymlinkFallbackSource,
  parseAndroidBuildArgs,
  resolveAndroidTargetSpec,
  resolveGradleJavaHome,
} from "../../scripts/build-android-apk.mjs";

const cases = [
  ["external-reader", true, true, true, "dismiss-overlay", ["overlay"]],
  ["local-reader", true, false, false, "dismiss-overlay", ["overlay"]],
  ["external-reader", false, true, true, "external-history", ["overlay", "history"]],
  ["external-reader", false, true, false, "close-reader", ["overlay", "history", "flush", "close"]],
  ["external-reader", false, false, true, "close-reader", ["overlay", "flush", "close"]],
  ["local-reader", false, false, false, "close-reader", ["overlay", "flush", "close"]],
  ...["sources", "webdav", "sync", "stage1-checks"].map((screen) =>
    [screen, false, false, false, "return-library", ["overlay", "library"]] as const),
  ["library", false, false, false, "system-exit", ["overlay"]],
] as const;

for (const [screen, overlay, externalVisible, history, action, expected] of cases) {
  test(`Back on ${screen} uses only ${action} (visible=${externalVisible}, history=${history})`, async () => {
    const calls: string[] = [];
    const actual = await dispatchBackNavigation({
      screen,
      dismissOverlay: () => { calls.push("overlay"); return overlay; },
      externalVisible,
      externalReaderBack: async () => { calls.push("history"); return { handled: history }; },
      closeReader: async () => {
        await Promise.resolve().then(() => calls.push("flush"));
        calls.push("close");
      },
      returnLibrary: async () => { calls.push("library"); },
    });
    assert.deepEqual(actual, { handled: action !== "system-exit", action });
    assert.deepEqual(calls, [...expected]);
  });
}

test("lifecycle bursts persist the exact pre-resize anchor once", async () => {
  for (const order of [
    ["resize", "blur", "visibilitychange", "pagehide", "paused"],
    ["paused", "pagehide", "resize", "visibilitychange", "blur"],
  ]) {
    const writes: string[] = [];
    const saves = createLifecycleSaveCoordinator(async (anchor: string) => { writes.push(anchor); });
    const reflow = createReflowCoordinator<string>();
    const anchor = "epubcfi(/6/8!/4/22:12)";
    reflow.capture(anchor);
    saves.update(anchor);
    let finish!: () => void;
    const settling = new Promise<void>((resolve) => { finish = resolve; });
    const events = order.map((event) => {
      if (event !== "resize") return saves.flush();
      const result = reflow.reflow(() => settling, (restored) => saves.update(restored));
      reflow.capture("wrong post-layout anchor");
      return result;
    });
    finish();
    await Promise.all(events);
    await saves.flush();
    assert.deepEqual(writes, [anchor]);
  }
});

test("in-flight save queues only the latest payload and shares its flush", async () => {
  const writes: string[] = [];
  let finish!: () => void;
  const gate = new Promise<void>((resolve) => { finish = resolve; });
  const saves = createLifecycleSaveCoordinator(async (value: string) => {
    writes.push(value);
    if (value === "first") await gate;
  });
  saves.update("first");
  const flush = saves.flush();
  await Promise.resolve();
  saves.update("intermediate");
  saves.update("latest");
  assert.equal(saves.flush(), flush);
  assert.deepEqual(writes, ["first"]);
  finish();
  await flush;
  saves.update("latest");
  await saves.flush();
  assert.deepEqual(writes, ["first", "latest"]);
});

test("a failed write is retried on the next flush", async () => {
  let calls = 0;
  const saves = createLifecycleSaveCoordinator(async () => {
    if (++calls === 1) throw new Error("disk unavailable");
  });
  saves.update("anchor");
  await assert.rejects(saves.flush(), /disk unavailable/);
  await saves.flush();
  await saves.flush();
  assert.equal(calls, 2);
});

test("only the current resize generation restores, then capture resumes", async () => {
  const reflow = createReflowCoordinator<string>();
  const restored: string[] = [];
  reflow.capture("stable");
  let finishOld!: () => void;
  let finishLatest!: () => void;
  const old = reflow.reflow((current) => new Promise<void>((resolve) => {
    finishOld = () => { assert.equal(current(), false); resolve(); };
  }), (anchor) => restored.push(anchor));
  const latest = reflow.reflow(() => new Promise<void>((resolve) => {
    finishLatest = resolve;
  }), (anchor) => restored.push(anchor));
  reflow.capture("transient");
  finishOld();
  await old;
  assert.equal(reflow.settling, true);
  assert.deepEqual(restored, []);
  finishLatest();
  await latest;
  assert.deepEqual(restored, ["stable"]);
  assert.equal(reflow.settling, false);
  reflow.capture("new stable");
  await reflow.reflow(async () => {}, (anchor) => restored.push(anchor));
  assert.deepEqual(restored, ["stable", "new stable"]);
});

test("foldable segments give exact unequal panes and hinge width", () => {
  const left = { left: 0, right: 243, top: 0, bottom: 700 };
  const right = { left: 267, right: 580, top: 0, bottom: 700 };
  assert.deepEqual(computeSpreadLayout(580, "auto", [right, left]), {
    paired: true, leftWidth: 243, hingeGap: 24, rightWidth: 313, leftEdge: 0, rightEdge: 580, segmented: true,
  });
  assert.equal(computeSpreadLayout(580, "single", [left, right]).paired, false);
  assert.equal(computeSpreadLayout(599, "auto", [left]).paired, false);
  assert.equal(computeSpreadLayout(600, "auto", [left]).paired, true);
  assert.equal(computeSpreadLayout(600, "auto", [left, { ...left, top: 700, bottom: 1400 }]).segmented, false);
  assert.equal(computeSpreadLayout(800, "single").paired, false);
  assert.equal(computeSpreadLayout(400, "paired").paired, true);
});

test("segmented text places each paired column outside the hinge and confines single pages", () => {
  const left = { left: 10, right: 253, top: 0, bottom: 700 };
  const right = { left: 277, right: 590, top: 0, bottom: 700 };
  const paired = computeSpreadLayout(600, "paired", [right, left]);
  const single = computeSpreadLayout(600, "single", [right, left]);
  assert.ok(paired.segmented && single.segmented);
  const horizontal = computeSegmentedTextLayout(paired, 20, false);
  assert.equal(horizontal.pagesPerSpread, 2);
  assert.deepEqual(horizontal.primary, { left: 30, right: 233 });
  assert.deepEqual(horizontal.secondary, { left: 297, right: 500 });
  assert.equal(horizontal.columnGap, 24 + 2 * 20);
  const vertical = computeSegmentedTextLayout(paired, 20, true, 35);
  assert.equal(vertical.pagesPerSpread, 2);
  assert.deepEqual(vertical.primary, { left: 297, right: 472 });
  assert.deepEqual(vertical.secondary, { left: 58, right: 233 });
  for (const rtl of [false, true]) {
    const pane = computeSegmentedTextLayout(single, 20, rtl);
    const segment = rtl ? right : left;
    assert.equal(pane.pagesPerSpread, 1);
    assert.equal(pane.secondary, undefined);
    assert.ok(pane.primary.left >= segment.left && pane.primary.right <= segment.right);
  }
});

test("pause and pagehide wait for a navigation probe and its superseding observation", async () => {
  const writes: string[] = [];
  const saves = createLifecycleSaveCoordinator(async (anchor: string) => { writes.push(anchor); });
  saves.update("old");
  let active: Promise<void> | undefined;
  let finishProbe!: () => void;
  let finishLatest!: () => void;
  let probes = 0;
  const observe = (value: string, gate: Promise<void>) => {
    probes++;
    const probe: Promise<void> = gate.then(() => {
      if (active === probe) {
        saves.update(value);
        active = undefined;
      }
    });
    active = probe;
    return probe;
  };
  const checkpoint = createExternalCheckpoint(
    () => observe("unexpected periodic probe", Promise.resolve()), () => active, saves.flush,
  );

  observe("superseded", new Promise((resolve) => { finishProbe = resolve; }));
  const periodic = checkpoint(true);
  const paused = checkpoint(false);
  const pagehide = checkpoint(false);
  await Promise.resolve();
  await Promise.resolve();
  assert.deepEqual(writes, []);
  assert.equal(probes, 1);
  observe("latest observation", new Promise((resolve) => { finishLatest = resolve; }));
  finishProbe();
  await Promise.resolve();
  await Promise.resolve();
  assert.deepEqual(writes, []);
  finishLatest();
  await paused;
  assert.deepEqual(writes, ["latest observation"]);
  await Promise.all([periodic, pagehide]);
  assert.equal(probes, 2);
});

test("native Back acknowledges receipt before a slow checkpoint and reports the outcome afterward", async () => {
  for (const handled of [true, false]) {
    const messages: Array<[number, string | boolean]> = [];
    let finishSave!: () => void;
    let finishAck!: () => void;
    const save = new Promise<void>((resolve) => { finishSave = resolve; });
    const ack = new Promise<void>((resolve) => { finishAck = resolve; });
    const back = dispatchSystemBackRequest(7, (id) => {
      messages.push([id, "accepted"]);
      return ack;
    }, async (id) => {
      await save;
      messages.push([id, handled]);
    }, (error) => { throw error; });
    assert.deepEqual(messages, [[7, "accepted"]]);
    finishSave();
    await back;
    assert.deepEqual(messages, [[7, "accepted"], [7, handled]]);
    finishAck();
  }
});
test("turns queued during resize replay sequentially after the latest anchor restoration", async () => {
  const calls: string[] = [];
  const reflow = createReflowCoordinator<string>(async (delta) => {
    calls.push(`start ${delta}`);
    await Promise.resolve();
    calls.push(`end ${delta}`);
  });
  reflow.capture("pre-resize anchor");
  let finishOld!: () => void;
  let finishLatest!: () => void;
  const old = reflow.reflow(() => new Promise<void>((resolve) => { finishOld = resolve; }),
    () => calls.push("stale restore"));
  await reflow.turn(1);
  const latest = reflow.reflow(() => new Promise<void>((resolve) => { finishLatest = resolve; }),
    (anchor) => calls.push(anchor));
  await reflow.turn(-1);
  finishOld();
  await old;
  assert.deepEqual(calls, []);
  finishLatest();
  await latest;
  assert.deepEqual(calls, ["pre-resize anchor", "start 1", "end 1", "start -1", "end -1"]);

  let finishClosing!: () => void;
  const closing = reflow.reflow(() => new Promise<void>((resolve) => { finishClosing = resolve; }),
    () => calls.push("closed restore"));
  await reflow.turn(1);
  reflow.cancel();
  reflow.clearTurns();
  finishClosing();
  await closing;
  await reflow.drainTurns();
  assert.equal(calls.length, 5);
});

for (const [format, operation] of [
  ["txt", "TOC"], ["epub", "TOC"], ["epub", "forward"], ["epub", "backward"],
  ["epub", "TOC supersedes forward"], ["epub", "forward supersedes TOC"], ["epub", "destroy during open"],
  ["epub", "resize during image load"],
] as const) {
  test(`${format} ${operation} preserves the winning chapter and reader lifecycle`, async () => {
    const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
      onSnapshot: () => {},
      onWorksUpdated: () => {},
      onSettingsUpdated: () => {},
      isToolsDialogOpen: () => false,
    });
    const writes: SourcePosition[] = [];
    const box = { left: 0, right: 100, top: 0, bottom: 100, width: 100, height: 100 };
    const char = { left: 5, right: 12, top: 5, bottom: 20, width: 7, height: 15 };
    class TestElement {
      dataset: Record<string, string> = {};
      textContent = "";
      children: TestElement[] = [];
      classList = { add: () => {}, remove: () => {}, contains: () => false, toggle: () => {} };
      set innerHTML(text: string) {
        const paragraph = new TestElement();
        paragraph.textContent = text;
        this.appendChild(paragraph);
      }
      appendChild(child: TestElement) { this.children.push(child); }
      append(...children: TestElement[]) { this.children.push(...children); }
      replaceChildren() { this.children.length = 0; }
      closest() { return null; }
      getBoundingClientRect() { return box; }
      querySelectorAll() { return this.children.at(-1)?.children ?? []; }
    }
    const initial = operation === "backward" ? 1 : 0;
    const target = 1 - initial;
    const imageLoad = operation === "resize during image load";
    const opened = {
        format,
        source: { sourceId: "toc-fixture", title: "Fixture", url: null },
        work: {},
        epub: { spine: [0, 1, 2].map((index) => ({
          index, charCount: 1, isImageOnly: imageLoad && index > 0,
          spreadProperty: ["", "page-spread-right", "page-spread-left"][index],
        })), toc: [] },
        txt: { sections: [
          { title: "Old chapter", paragraphs: [{ index: 0, charStart: 0, text: "A" }] },
          { title: "New chapter", paragraphs: [{ index: 1, charStart: 42, text: "B" }] },
        ] },
    } as unknown as LocalBookOpenResult;
    const content = new TestElement();
    const stageEl = { clientWidth: 400 };
    Object.assign(engine, {
      openResult: opened,
      refreshWorkInState: async () => [],
      dom: { stageEl, contentEl: content, viewportEl: new TestElement() },
      applyReflowLayout: () => {},
      scrollToPageIndex: () => {},
      getCurrentZeroBasedPage: () => 0,
    });

    const listeners = new Set<unknown>();
    const globals = {
      window: { innerWidth: 400, getComputedStyle: () => ({ fontSize: "19px" }),
        clearTimeout: () => {},
        addEventListener: (_: string, listener: unknown) => { listeners.add(listener); },
        removeEventListener: (_: string, listener: unknown) => { listeners.delete(listener); } },
      document: {
        fonts: { ready: Promise.resolve() },
        createElement: () => new TestElement(),
        createTreeWalker(el: TestElement) {
          const nodes = [{ nodeType: 3, data: el.textContent }];
          return { nextNode: () => nodes.shift() ?? null };
        },
        createRange: () => ({
          selectNodeContents: () => {}, setStart: () => {}, setEnd: () => {},
          getBoundingClientRect: () => char, getClientRects: () => [char],
        }),
      },
      NodeFilter: { SHOW_TEXT: 4 },
      Node: { TEXT_NODE: 3 },
      requestAnimationFrame: (callback: () => void) => { callback(); return 0; },
    };
    const original = Object.getOwnPropertyDescriptors(globalThis);
    const save = ipc.saveLocalPosition;
    const load = ipc.loadEpubChapter;
    let finishLoad!: () => void;
    const chapterGate = new Promise<void>((resolve) => { finishLoad = resolve; });
    const delayedChapter = operation === "destroy during open" ? 0
      : operation === "forward supersedes TOC" ? 2 : target;
    let startLoad!: () => void;
    const loadStarted = new Promise<void>((resolve) => { startLoad = resolve; });
    const chapterLoads: number[] = [];
    try {
      Object.assign(globalThis, globals);
      ipc.saveLocalPosition = async (_, position) => { writes.push(position); return []; };
      ipc.loadEpubChapter = async (_, index) => {
        chapterLoads.push(index);
        if (index === delayedChapter) {
          startLoad();
          await chapterGate;
        }
        return {
          spineIndex: index, href: `${index}.xhtml`, title: "", html: "ABC"[index],
          isImageOnly: imageLoad && index > 0, plainTextLen: 1, charCount: 1,
        };
      };
      if (operation === "destroy during open") {
        const opening = engine.open(opened.source, opened);
        await Promise.race([loadStarted, opening]);
        engine.destroy();
        finishLoad();
        await opening;
        assert.equal(engine["phase"], "ready");
        assert.equal(listeners.size, 0);
        assert.deepEqual(content.children, []);
        return;
      }
      await engine.jumpToTocIndex(initial);
      await engine.persistNow();
      if (imageLoad) {
        const jump = engine.jumpToTocIndex(target);
        await loadStarted;
        const resize = engine["handleReflowResize"].bind(engine);
        let replay: Promise<void> | undefined;
        let replayCount = 0;
        engine["handleReflowResize"] = () => {
          replayCount++;
          replay = resize();
          return replay;
        };
        await resize();
        stageEl.clientWidth = 800;
        await resize();
        assert.deepEqual(chapterLoads, [0, 1]);
        finishLoad();
        await jump;
        await replay;
        assert.equal(replayCount, 1);
        // Spine 1 is reused from EpubChapterCache on paired unfold; only spine 2 needs a fresh load.
        assert.deepEqual(chapterLoads, [0, 1, 2]);
        assert.deepEqual(engine["pairedSpineIndices"], [1, 2]);
        assert.deepEqual(content.children[0].children.map((pane) => pane.children[0].textContent), ["B", "C"]);
        engine.destroy();
        return;
      }
      if (operation === "TOC supersedes forward" || operation === "forward supersedes TOC") {
        const tocWins = operation === "TOC supersedes forward";
        const old = tocWins ? engine.turnPageByVisualButton("left") : engine.jumpToTocIndex(2);
        await loadStarted;
        await (tocWins ? engine.jumpToTocIndex(2) : engine.turnPageByVisualButton("left"));
        finishLoad();
        await old;
        await engine.persistNow();
        assert.deepEqual(writes.map(({ chapterId }) => chapterId), ["0", tocWins ? "2" : "1"]);
        assert.equal(content.children[0]?.children[0]?.textContent, tocWins ? "C" : "B");
        engine.destroy();
        return;
      }
      const jump = operation === "TOC" ? engine.jumpToTocIndex(target)
        : engine.turnPageByVisualButton(operation === "forward" ? "left" : "right");
      if (format === "epub") await loadStarted;
      const close = engine.persistNow().then(() => engine.destroy());
      if (format === "epub") {
        await Promise.resolve();
        assert.equal(writes.length, 1);
      }
      finishLoad();
      await close;
      await jump;
      assert.deepEqual(writes.map(({ chapterId, charOffset, firstLineSnippet, epubCfi }) =>
        [chapterId, charOffset, firstLineSnippet, epubCfi]), format === "txt"
        ? [["0", 0, "A", null], ["1", 42, "B", null]]
        : [initial, target].map((index) => [String(index), 0, "AB"[index], `epubcfi(/6/${2 * (index + 1)}!/4/1:0)`]));
    } finally {
      ipc.saveLocalPosition = save;
      ipc.loadEpubChapter = load;
      for (const key of Object.keys(globals) as (keyof typeof globals)[]) {
        const descriptor = original[key];
        if (descriptor) Object.defineProperty(globalThis, key, descriptor);
        else Reflect.deleteProperty(globalThis, key);
      }
    }
  });
}

test("PDF close destroys the pending loading task and discards a late document", async () => {
  await checkFoldablePdf(async (engine) => {
    engine["pdfDoc"] = null;
    type LoadingTask = NonNullable<LocalReaderEngine["pdfLoadingTask"]>;
    type PdfDocument = Awaited<LoadingTask["promise"]>;
    let finishLoad!: (doc: PdfDocument) => void;
    const promise = new Promise<PdfDocument>((resolve) => { finishLoad = resolve; });
    let taskDestroyed = 0;
    let lateDocumentDestroyed = 0;
    const task = {
      promise,
      destroy: async () => { taskDestroyed++; },
    } as unknown as LoadingTask;
    const doc = {
      loadingTask: { destroy: async () => { lateDocumentDestroyed++; } },
    } as unknown as PdfDocument;

    const opening = engine["loadPdfDocument"](task);
    engine.destroy();
    assert.equal(taskDestroyed, 1);
    assert.equal(engine["pdfLoadingTask"], null);
    finishLoad(doc);
    assert.equal(await opening, null);
    assert.equal(engine["pdfDoc"], null);
    assert.equal(lateDocumentDestroyed, 1);
  });
});

test("PDF unfolds page 2 into spread 1–2 and advances to 3–4", async () => {
  await checkFoldablePdf(async (engine, pages, viewport, content) => {
    await engine.setSpreadPref("single");
    assert.deepEqual(pages.splice(0), [2]);
    assert.equal(viewport.dataset.hingeSide, "right");
    assert.equal(content.children[0].children[0].width, 289);

    await engine.setSpreadPref("paired");
    assert.deepEqual(pages.splice(0), [1, 2]);
    assert.deepEqual(content.children[0].children.map((canvas) => canvas.width), [219, 219]);
    await engine.turnPageByVisualButton("left");
    assert.deepEqual(pages.splice(0), [3, 4]);

    await engine.jumpToPdfPage(5);
    assert.deepEqual(pages, [5]);
    assert.equal(viewport.dataset.hingeSide, "right");
    assert.equal(content.children[0].children[0].width, 289);
  });
});

class PdfTestElement {
  dataset: Record<string, string> = {};
  style = { setProperty: () => {}, removeProperty: () => {} };
  width = 0;
  children: PdfTestElement[] = [];
  appendChild(child: PdfTestElement) { this.children.push(child); }
  replaceChildren() { this.children.length = 0; }
  getContext() { return null; }
}

async function checkFoldablePdf(
  check: (engine: LocalReaderEngine, pages: number[], viewport: PdfTestElement, content: PdfTestElement) => Promise<void>,
) {
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: () => {},
    onWorksUpdated: () => {},
    onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  const pages: number[] = [];
  const viewport = new PdfTestElement();
  const content = new PdfTestElement();
  Object.assign(engine, {
    openResult: { format: "pdf", source: { sourceId: "pdf-fixture", title: "Fixture" } },
    dom: {
      stageEl: { clientWidth: 580, clientHeight: 700 },
      viewportEl: viewport,
      contentEl: content,
      spineLineEl: new PdfTestElement(),
    },
    pdfPage: 2,
    pdfNumPages: 5,
    pdfDoc: {
      async getPage(page: number) {
        pages.push(page);
        return {
          getViewport: ({ scale }: { scale: number }) => ({ width: 100 * scale, height: 100 * scale }),
          getTextContent: async () => ({ items: [] }),
        };
      },
    },
  });
  const original = Object.getOwnPropertyDescriptors(globalThis);
  const save = ipc.saveLocalPosition;
  try {
    Object.assign(globalThis, {
      window: {
        viewport: { segments: [
          { left: 0, right: 243, top: 0, bottom: 700 },
          { left: 267, right: 580, top: 0, bottom: 700 },
        ] },
        clearTimeout: () => {},
        setTimeout: () => {},
        removeEventListener: () => {},
      },
      document: { createElement: () => new PdfTestElement() },
    });
    ipc.saveLocalPosition = async () => [];
    await check(engine, pages, viewport, content);
  } finally {
    engine.destroy();
    ipc.saveLocalPosition = save;
    for (const key of ["window", "document"] as const) {
      const descriptor = original[key];
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
}

test("portable options default to x64 and validate explicit architecture and target", () => {
  assert.deepEqual(parsePortableArgs([]), { arch: "x64", targetDir: undefined });
  assert.deepEqual(parsePortableArgs(["--arch", "arm64", "--target-dir", "some target"]), {
    arch: "arm64", targetDir: path.resolve("some target"),
  });
  assert.throws(() => parsePortableArgs(["--arch", "x86"]), /Invalid/);
  assert.throws(() => parsePortableArgs(["--target-dir"]), /Expected/);
});

test("portable staging excludes databases and data even beside the executable", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "shuyu-portable-test-"));
  assert.equal(path.dirname(fs.realpathSync(root)), fs.realpathSync(os.tmpdir()));
  try {
    const stage = path.join(root, "stage");
    const profiles = path.join(root, "profiles");
    fs.mkdirSync(stage);
    fs.mkdirSync(profiles);
    fs.mkdirSync(path.join(root, "data"));
    fs.mkdirSync(path.join(profiles, "data.json"));
    fs.writeFileSync(path.join(root, "data/reader.db"), "private");
    fs.writeFileSync(path.join(root, "reader.db"), "private");
    fs.writeFileSync(path.join(root, "shuyu.exe"), "fake exe");
    fs.writeFileSync(path.join(profiles, "reader.db"), "private");
    fs.writeFileSync(path.join(profiles, "site.json"), "{}");
    assert.deepEqual(stagePortable(stage, path.join(root, "shuyu.exe"), profiles).sort(),
      ["PORTABLE-README.txt", "portable.marker", "shuyu.exe", "site-profiles/", "site-profiles/site.json"]);
    assert.deepEqual(fs.readdirSync(stage).sort(), ["PORTABLE-README.txt", "portable.marker", "shuyu.exe", "site-profiles"]);
    assert.deepEqual(fs.readdirSync(path.join(stage, "site-profiles")), ["site.json"]);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("android packaging resolves x86_64/arm64 Gradle variants and detects Windows symlink failures", () => {
  assert.deepEqual(parseAndroidBuildArgs([]), { abi: "x86_64", mode: "debug" });
  assert.deepEqual(parseAndroidBuildArgs(["--abi", "arm64", "--mode", "release"]), { abi: "arm64", mode: "release" });
  assert.throws(() => parseAndroidBuildArgs(["--abi", "mips"]), /Usage/);
  assert.deepEqual(resolveAndroidTargetSpec("x86_64", "debug"), {
    abi: "x86_64", mode: "debug", tauriTarget: "x86_64",
    rustTriple: "x86_64-linux-android", jniAbiDir: "x86_64", gradleVariant: "X86_64Debug",
  });
  assert.deepEqual(resolveAndroidTargetSpec("arm64", "release"), {
    abi: "arm64", mode: "release", tauriTarget: "aarch64",
    rustTriple: "aarch64-linux-android", jniAbiDir: "arm64-v8a", gradleVariant: "Arm64Release",
  });
  const winErr = 'Failed to create a symbolic link from "D:\\\\custom-target\\\\x86_64-linux-android\\\\debug\\\\libshuyu_lib.so" to file "D:\\\\repo\\\\jniLibs\\\\x86_64\\\\libshuyu_lib.so"';
  assert.equal(
    extractWindowsSymlinkFallbackSource("win32", winErr),
    "D:\\custom-target\\x86_64-linux-android\\debug\\libshuyu_lib.so",
  );
  assert.equal(extractWindowsSymlinkFallbackSource("linux", winErr), undefined);
  assert.equal(extractWindowsSymlinkFallbackSource("win32", "error[E0425]: cannot find value"), undefined);
});

test("android packaging replaces unsupported JAVA_HOME (e.g. JDK 27) with a Gradle-compatible JDK and fails fast if none exist", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "shuyu-jdk-test-"));
  const javaExe = process.platform === "win32" ? "java.exe" : "java";
  const javacExe = process.platform === "win32" ? "javac.exe" : "javac";
  const makeJdk = (name: string, version: string, homebrewLayout = false, includeCompiler = true) => {
    const base = path.join(root, name);
    const home = homebrewLayout ? path.join(base, "libexec", "openjdk.jdk", "Contents", "Home") : base;
    fs.mkdirSync(path.join(home, "bin"), { recursive: true });
    fs.writeFileSync(path.join(home, "bin", javaExe), "");
    if (includeCompiler) fs.writeFileSync(path.join(home, "bin", javacExe), "");
    fs.writeFileSync(path.join(home, "release"), `JAVA_VERSION="${version}"\n`);
    return { base, home };
  };
  try {
    const jdk8 = makeJdk("jdk8", "1.8.0_514");
    const jdk11 = makeJdk("jdk11", "11.0.33.1", true);
    const jdk17 = makeJdk("jdk17", "17.0.14");
    const jre21 = makeJdk("jre21", "21.0.13.1", false, false);
    const jdk21 = makeJdk("jdk21", "21.0.13.1", true);
    const jdk25 = makeJdk("jdk25", "25.0.1");
    const jdk26 = makeJdk("jdk26", "26");
    const jdk27 = makeJdk("jdk27", "27.0.1.1", true);

    // Unsupported JDK 27 falls back to JDK 21 over older JDKs and non-LTS JDK 26.
    const fallback = resolveGradleJavaHome(
      { JAVA_HOME: jdk27.base },
      [jdk8.base, jdk11.base, jdk17.base, jdk26.base, jdk21.base],
    );
    assert.deepEqual(fallback, {
      javaHome: jdk21.home,
      major: 21,
      overridden: true,
      previousJavaHome: jdk27.base,
      previousMajor: 27,
    });

    // JDK 26 is accepted directly (Gradle 9.6.1 runtime) and used as fallback if no 21-25 JDK exists.
    assert.deepEqual(resolveGradleJavaHome({ JAVA_HOME: jdk26.base }, [jdk21.base]), {
      javaHome: jdk26.base,
      major: 26,
      overridden: false,
    });
    assert.deepEqual(resolveGradleJavaHome({ JAVA_HOME: jdk27.base }, [jdk17.base, jdk26.base]), {
      javaHome: jdk26.home,
      major: 26,
      overridden: true,
      previousJavaHome: jdk27.base,
      previousMajor: 27,
    });

    // Windows Scoop auto-discovery finds <SCOOP>/apps/*/current JDK installs.
    const scoopRoot = path.join(root, "scoop");
    const scoopJdk21 = path.join(scoopRoot, "apps", "temurin21-jdk", "current");
    const scoopJdk27 = path.join(scoopRoot, "apps", "temurin27-jdk", "current");
    for (const [dir, ver] of [[scoopJdk21, "21.0.10"], [scoopJdk27, "27.0.1"]] as const) {
      fs.mkdirSync(path.join(dir, "bin"), { recursive: true });
      fs.writeFileSync(path.join(dir, "bin", "java.exe"), "");
      fs.writeFileSync(path.join(dir, "bin", "javac.exe"), "");
      fs.writeFileSync(path.join(dir, "release"), `JAVA_VERSION="${ver}"\n`);
    }
    const winCandidates = discoverJavaHomeCandidates("win32", {
      ProgramFiles: path.join(root, "missing-program-files"),
      SCOOP: scoopRoot,
      ProgramData: path.join(root, "missing-program-data"),
    });
    assert.ok(winCandidates.includes(scoopJdk21));
    assert.deepEqual(
      resolveGradleJavaHome(
        {
          JAVA_HOME: scoopJdk27,
          ProgramFiles: path.join(root, "missing-program-files"),
          SCOOP: scoopRoot,
          ProgramData: path.join(root, "missing-program-data"),
        },
        undefined,
        "win32",
      ),
      {
        javaHome: scoopJdk21,
        major: 21,
        overridden: true,
        previousJavaHome: scoopJdk27,
        previousMajor: 27,
      },
    );

    // JDK 17 cannot compile Java 21 bytecode, so replace it with JDK 21.
    const replaced = resolveGradleJavaHome({ JAVA_HOME: jdk17.base }, [jdk17.base, jdk21.base]);
    assert.deepEqual(replaced, {
      javaHome: jdk21.home,
      major: 21,
      overridden: true,
      previousJavaHome: jdk17.base,
      previousMajor: 17,
    });

    const pathOnly = resolveGradleJavaHome(
      { JAVA_HOME: jdk17.base, PATH: `${path.join(jdk21.home, "bin")}/.` },
      [],
    );
    assert.deepEqual(pathOnly, {
      javaHome: jdk21.home,
      major: 21,
      overridden: true,
      previousJavaHome: jdk17.base,
      previousMajor: 17,
    });

    if (process.platform !== "win32") {
      // A bin/java launcher without a JDK release file (e.g. macOS /usr/bin/java) must resolve to
      // its reported java.home rather than the parent directory of bin/.
      const launcherRoot = path.join(root, "fake-usr");
      const launcherBin = path.join(launcherRoot, "bin");
      fs.mkdirSync(launcherBin, { recursive: true });
      fs.writeFileSync(
        path.join(launcherBin, "java"),
        `#!/bin/sh\nif [ "$1" = "-XshowSettings:properties" ]; then\n  echo "    java.home = ${jdk21.home}" >&2\nfi\necho 'openjdk version "21.0.13.1"' >&2\n`,
        { mode: 0o755 },
      );
      const launcherResolved = resolveGradleJavaHome(
        { JAVA_HOME: jdk17.base, PATH: launcherBin },
        [],
      );
      assert.deepEqual(launcherResolved, {
        javaHome: jdk21.home,
        major: 21,
        overridden: true,
        previousJavaHome: jdk17.base,
        previousMajor: 17,
      });
    }

    // A JRE 21 (missing javac) must not outrank a real compatible JDK (e.g. JDK 25),
    // whether on PATH as fallback or active via JAVA_HOME / PATH.
    const jreSkipped = resolveGradleJavaHome(
      { JAVA_HOME: jdk17.base, PATH: path.join(jre21.home, "bin") },
      [jdk25.base],
    );
    assert.deepEqual(jreSkipped, {
      javaHome: jdk25.home,
      major: 25,
      overridden: true,
      previousJavaHome: jdk17.base,
      previousMajor: 17,
    });
    const activeJreReplaced = resolveGradleJavaHome({ JAVA_HOME: jre21.base }, [jre21.base, jdk25.base]);
    assert.deepEqual(activeJreReplaced, {
      javaHome: jdk25.home,
      major: 25,
      overridden: true,
      previousJavaHome: jre21.base,
      previousMajor: 21,
    });
    if (process.platform !== "win32") {
      const jre21Java = path.join(jre21.home, "bin", "java");
      fs.rmSync(jre21Java, { force: true });
      fs.writeFileSync(
        jre21Java,
        `#!/bin/sh\nif [ "$1" = "-XshowSettings:properties" ]; then\n  echo "    java.home = ${jre21.home}" >&2\nfi\necho 'openjdk version "21.0.13.1"' >&2\n`,
        { mode: 0o755 },
      );
      const activePathJreReplaced = resolveGradleJavaHome(
        { PATH: path.join(jre21.home, "bin") },
        [jdk25.base],
      );
      assert.deepEqual(activePathJreReplaced, {
        javaHome: jdk25.home,
        major: 25,
        overridden: true,
        previousJavaHome: undefined,
        previousMajor: 21,
      });
    }

    // No compatible fallback throws an actionable error before launching Gradle.
    assert.throws(
      () => resolveGradleJavaHome({ JAVA_HOME: jdk27.base }, [jdk8.base, jdk11.base, jdk17.base]),
      /Gradle requires JDK 21-26.*JDK 27/,
    );

    const appGradle = fs.readFileSync(
      path.join(process.cwd(), "src-tauri/gen/android/app/build.gradle.kts"),
      "utf8",
    );
    const pluginGradle = fs.readFileSync(
      path.join(process.cwd(), "src-tauri/plugins/external-webview/android/build.gradle.kts"),
      "utf8",
    );
    assert.match(appGradle, /sourceCompatibility = JavaVersion\.VERSION_21/);
    assert.match(appGradle, /targetCompatibility = JavaVersion\.VERSION_21/);
    assert.match(appGradle, /jvmTarget = JvmTarget\.JVM_21/);
    assert.match(pluginGradle, /sourceCompatibility = JavaVersion\.VERSION_21/);
    assert.match(pluginGradle, /targetCompatibility = JavaVersion\.VERSION_21/);
    assert.match(pluginGradle, /jvmTarget = JvmTarget\.JVM_21/);
    assert.doesNotMatch(`${appGradle}\n${pluginGradle}`, /VERSION_1_8|JVM_1_8/);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

function extractGradleBlock(source: string, headerPattern: RegExp): string {
  const match = headerPattern.exec(source);
  assert.ok(match, `Missing Gradle block matching ${headerPattern}`);
  const openIdx = source.indexOf("{", match.index);
  assert.ok(openIdx >= 0, `Missing opening brace for ${headerPattern}`);
  let depth = 0;
  for (let i = openIdx; i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}") {
      depth--;
      if (depth === 0) return source.slice(openIdx, i + 1);
    }
  }
  throw new Error(`Unclosed Gradle block for ${headerPattern}`);
}

test("Android debug build uses .debug applicationIdSuffix for side-by-side coexistence", () => {
  const root = process.cwd();
  const tauriConf = JSON.parse(
    fs.readFileSync(path.join(root, "src-tauri/tauri.conf.json"), "utf8"),
  ) as { identifier?: string; bundle?: { android?: { debugApplicationIdSuffix?: string } } };
  assert.equal(tauriConf.identifier, "xyz.kgyproduction.shuyu");
  assert.equal(tauriConf.bundle?.android?.debugApplicationIdSuffix, ".debug");

  const appGradle = fs.readFileSync(
    path.join(root, "src-tauri/gen/android/app/build.gradle.kts"),
    "utf8",
  );
  assert.match(appGradle, /namespace\s*=\s*"xyz\.kgyproduction\.shuyu"/);
  assert.match(appGradle, /applicationId\s*=\s*"xyz\.kgyproduction\.shuyu"/);

  const debugBlock = extractGradleBlock(appGradle, /getByName\(\s*"debug"\s*\)\s*\{/);
  const releaseBlock = extractGradleBlock(appGradle, /getByName\(\s*"release"\s*\)\s*\{/);
  assert.match(debugBlock, /applicationIdSuffix\s*=\s*"\.debug"/);
  assert.doesNotMatch(releaseBlock, /applicationIdSuffix/);

  const manifestXml = fs.readFileSync(
    path.join(root, "src-tauri/gen/android/app/src/main/AndroidManifest.xml"),
    "utf8",
  );
  assert.match(manifestXml, /android:authorities="\$\{applicationId\}\.fileprovider"/);

  const mainStrings = fs.readFileSync(
    path.join(root, "src-tauri/gen/android/app/src/main/res/values/strings.xml"),
    "utf8",
  );
  const debugStrings = fs.readFileSync(
    path.join(root, "src-tauri/gen/android/app/src/debug/res/values/strings.xml"),
    "utf8",
  );
  assert.match(mainStrings, /<string name="app_name">"Shuyu"<\/string>/);
  assert.match(debugStrings, /<string name="app_name">"Shuyu Debug"<\/string>/);
  assert.match(debugStrings, /<string name="main_activity_title">"Shuyu Debug"<\/string>/);
});

test("Windows build script parses arguments, resolves SHUYU_DEV_CHECKS, builds Tauri args, and finds MSI", () => {
  assert.deepEqual(parseWinBuildArgs([]), {
    arch: "x64",
    bundle: "all",
    devChecks: undefined,
    targetDir: undefined,
    ci: false,
  });
  assert.deepEqual(
    parseWinBuildArgs(["--arch", "arm64", "--bundle", "portable", "--dev-checks", "--target-dir", "custom-target", "--ci"]),
    {
      arch: "arm64",
      bundle: "portable",
      devChecks: true,
      targetDir: path.resolve("custom-target"),
      ci: true,
    },
  );
  assert.equal(parseWinBuildArgs(["--no-dev-checks"]).devChecks, false);
  assert.throws(() => parseWinBuildArgs(["--dev-checks", "--no-dev-checks"]), /Usage:/);
  assert.throws(() => parseWinBuildArgs(["--arch", "x86"]), /Usage:/);
  assert.throws(() => parseWinBuildArgs(["--bundle", "nsis"]), /Usage:/);
  assert.throws(() => parseWinBuildArgs(["--target-dir"]), /Usage:/);
  assert.throws(() => parseWinBuildArgs(["--unknown"]), /Usage:/);

  const x64Spec = resolveWinTargetSpec("x64");
  const arm64Spec = resolveWinTargetSpec("arm64");
  assert.deepEqual(x64Spec, { arch: "x64", rustTriple: "x86_64-pc-windows-msvc" });
  assert.deepEqual(arm64Spec, { arch: "arm64", rustTriple: "aarch64-pc-windows-msvc" });

  assert.equal(resolveWinDevChecksEnv(undefined, {}), "0");
  assert.equal(resolveWinDevChecksEnv(undefined, { SHUYU_DEV_CHECKS: "1" }), "1");
  assert.equal(resolveWinDevChecksEnv(undefined, { SHUYU_DEV_CHECKS: "true" }), "1");
  assert.equal(resolveWinDevChecksEnv(false, { SHUYU_DEV_CHECKS: "1" }), "0");
  assert.equal(resolveWinDevChecksEnv(true, { SHUYU_DEV_CHECKS: "0" }), "1");

  assert.deepEqual(buildTauriWinArgs(x64Spec, { bundle: "all", ci: false }), [
    "build", "--target", "x86_64-pc-windows-msvc", "--bundles", "msi",
  ]);
  assert.deepEqual(buildTauriWinArgs(arm64Spec, { bundle: "msi", ci: true }), [
    "build", "--ci", "--target", "aarch64-pc-windows-msvc", "--bundles", "msi",
  ]);
  assert.deepEqual(buildTauriWinArgs(x64Spec, { bundle: "portable", ci: false }), [
    "build", "--target", "x86_64-pc-windows-msvc", "--no-bundle",
  ]);
  assert.deepEqual(buildTauriWinArgs(x64Spec, { bundle: "none", ci: true }), [
    "build", "--ci", "--target", "x86_64-pc-windows-msvc", "--no-bundle",
  ]);

  const root = fs.mkdtempSync(path.join(os.tmpdir(), "shuyu-msi-test-"));
  try {
    assert.throws(() => findBuiltMsi(root, "0.2.0"), /No \.msi installer found/);
    const oldMsi = path.join(root, "Shuyu_0.1.0_x64_en-US.msi");
    const newMatch = path.join(root, "Shuyu_0.2.0_x64_en-US.msi");
    const newerWrongVer = path.join(root, "Shuyu_0.3.0_x64_en-US.msi");
    fs.writeFileSync(oldMsi, "old");
    fs.writeFileSync(newMatch, "match");
    fs.writeFileSync(newerWrongVer, "other");
    fs.utimesSync(oldMsi, new Date(1000), new Date(1000));
    fs.utimesSync(newMatch, new Date(2000), new Date(2000));
    fs.utimesSync(newerWrongVer, new Date(3000), new Date(3000));
    assert.equal(findBuiltMsi(root, "0.2.0"), newMatch);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("portable binary resolution checks PE architecture and prefers the newest matching binary", () => {
  const makeFakePe = (filePath: string, machine: number, mtimeMs: number) => {
    fs.mkdirSync(path.dirname(filePath), { recursive: true });
    const bytes = new Uint8Array(0x88);
    const view = new DataView(bytes.buffer);
    bytes[0] = 0x4d; // 'M'
    bytes[1] = 0x5a; // 'Z'
    view.setUint32(60, 0x80, true);
    view.setUint32(0x80, 0x4550, true);
    view.setUint16(0x84, machine, true);
    fs.writeFileSync(filePath, bytes);
    const t = new Date(mtimeMs);
    fs.utimesSync(filePath, t, t);
  };

  const root = fs.mkdtempSync(path.join(os.tmpdir(), "shuyu-win-exe-test-"));
  try {
    assert.throws(() => resolvePortableReleaseExe(root, "x64"), /Release executable not found/);

    const x64TripleExe = path.join(root, "x86_64-pc-windows-msvc", "release", "shuyu.exe");
    const arm64TripleExe = path.join(root, "aarch64-pc-windows-msvc", "release", "shuyu.exe");
    const nativeExe = path.join(root, "release", "shuyu.exe");

    // Triple-only
    makeFakePe(x64TripleExe, 0x8664, 1000);
    assert.equal(resolvePortableReleaseExe(root, "x64"), x64TripleExe);

    // Newer matching native binary beats older triple binary
    makeFakePe(nativeExe, 0x8664, 5000);
    assert.equal(resolvePortableReleaseExe(root, "x64"), nativeExe);

    // arm64 selects matching arm64 triple over newer x64 native binary
    makeFakePe(arm64TripleExe, 0xaa64, 2000);
    assert.equal(resolvePortableReleaseExe(root, "arm64"), arm64TripleExe);

    // Native-only fallback when triple is absent
    fs.rmSync(x64TripleExe);
    assert.equal(resolvePortableReleaseExe(root, "x64"), nativeExe);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("positionSignature ignores updatedAt and layout differences while detecting reading progress changes", () => {
  const base: SourcePosition = {
    chapterId: "3",
    url: "sample://book.epub",
    paragraphIndex: 4,
    charOffset: 120,
    firstLineSnippet: "月光照在月台上",
    epubCfi: "epubcfi(/6/8!/4/10:0)",
    precision: "epub-cfi",
    direction: "vertical-rl",
    spreadMode: "single",
    updatedAt: "2026-12-14T00:00:00.000Z",
  };
  assert.equal(
    positionSignature(base),
    positionSignature({
      ...base,
      direction: "horizontal-tb",
      spreadMode: "paired",
      updatedAt: "2026-12-14T01:00:00.000Z",
    }),
  );
  assert.notEqual(
    positionSignature(base),
    positionSignature({ ...base, chapterId: "4", epubCfi: "epubcfi(/6/10!/4/2:0)" }),
  );
  assert.equal(positionSignature(null), "");
  assert.equal(positionSignature(undefined), "");
});

test("createLifecycleSaveCoordinator.markSaved suppresses redundant writes until progress advances", async () => {
  const writes: string[] = [];
  const saves = createLifecycleSaveCoordinator(async (value: string) => {
    writes.push(value);
  });
  saves.markSaved("chapter-5");
  await saves.flush();
  assert.deepEqual(writes, []);
  saves.update("chapter-5");
  await saves.flush();
  assert.deepEqual(writes, []);
  saves.update("chapter-6");
  await saves.flush();
  assert.deepEqual(writes, ["chapter-6"]);
});

test("createAutoSyncCoordinator serializes syncs, coalesces resume bursts, and queues pause/close follow-up", async () => {
  let clock = 1000;
  const calls: SyncTrigger[] = [];
  let releaseFirst!: () => void;
  const firstGate = new Promise<void>((resolve) => { releaseFirst = resolve; });
  const coordinator = createAutoSyncCoordinator<string>({
    cooldownMs: 2000,
    now: () => clock,
    run: async (trigger) => {
      calls.push(trigger);
      if (calls.length === 1) await firstGate;
      return `ok:${trigger}`;
    },
  });

  // Start open sync; concurrent resume joins in-flight, while pause & close coalesce into one higher-priority follow-up.
  const openRun = coordinator.request("open");
  const resumeJoin = coordinator.request("resume");
  assert.equal(resumeJoin, openRun);

  const pauseFollow = coordinator.request("pause");
  const closeFollow = coordinator.request("close");
  assert.equal(closeFollow, pauseFollow);

  releaseFirst();
  assert.equal(await openRun, "ok:open");
  assert.equal(await closeFollow, "ok:close");
  assert.deepEqual(calls, ["open", "close"]);

  // Cooldown suppresses rapid resume/open-book right after success, but never suppresses pause or manual.
  clock += 500;
  assert.equal(await coordinator.request("resume"), undefined);
  assert.equal(await coordinator.request("open-book"), undefined);
  assert.deepEqual(calls, ["open", "close"]);

  assert.equal(await coordinator.request("pause"), "ok:pause");
  assert.deepEqual(calls, ["open", "close", "pause"]);

  // After cooldown elapses, resume runs again.
  clock += 2500;
  assert.equal(await coordinator.request("resume"), "ok:resume");
  assert.deepEqual(calls, ["open", "close", "pause", "resume"]);

  // Resetting cooldown allows immediate open-book sync.
  coordinator.resetCooldown();
  assert.equal(await coordinator.request("open-book"), "ok:open-book");
  assert.deepEqual(calls, ["open", "close", "pause", "resume", "open-book"]);
});

test("withTimeout resolves fast promises and flags slow ones cleanly", async () => {
  const fast = await withTimeout(Promise.resolve("done"), 100);
  assert.deepEqual(fast, { timedOut: false, value: "done" });

  let finishSlow!: () => void;
  const slow = new Promise<string>((resolve) => { finishSlow = () => resolve("late"); });
  const raced = await withTimeout(slow, 10);
  assert.deepEqual(raced, { timedOut: true });
  finishSlow();
  await slow;
});

test("LocalReaderEngine.applySyncedSource jumps EPUB/TXT/PDF without write-back and tracks interactionEpoch", async () => {
  const writes: SourcePosition[] = [];
  const box = { left: 0, right: 100, top: 0, bottom: 100, width: 100, height: 100 };
  const char = { left: 5, right: 12, top: 5, bottom: 20, width: 7, height: 15 };
  class TestElement {
    dataset: Record<string, string> = {};
    textContent = "";
    children: TestElement[] = [];
    style: Record<string, string> = {};
    classList = { add: () => {}, remove: () => {}, contains: () => false, toggle: () => {} };
    set innerHTML(text: string) {
      const paragraph = new TestElement();
      paragraph.textContent = text;
      this.appendChild(paragraph);
    }
    appendChild(child: TestElement) { this.children.push(child); }
    append(...children: TestElement[]) { this.children.push(...children); }
    replaceChildren() { this.children.length = 0; }
    closest() { return null; }
    getBoundingClientRect() { return box; }
    querySelectorAll() { return this.children.at(-1)?.children ?? []; }
  }
  const globals = {
    window: {
      innerWidth: 400,
      getComputedStyle: () => ({ fontSize: "19px" }),
      clearTimeout: () => {},
      setTimeout: () => 0,
      addEventListener: () => {},
      removeEventListener: () => {},
    },
    document: {
      fonts: { ready: Promise.resolve() },
      createElement: () => new TestElement(),
      createTreeWalker(el: TestElement) {
        const nodes = [{ nodeType: 3, data: el.textContent }];
        return { nextNode: () => nodes.shift() ?? null };
      },
      createRange: () => ({
        selectNodeContents: () => {}, setStart: () => {}, setEnd: () => {},
        getBoundingClientRect: () => char, getClientRects: () => [char],
      }),
    },
    NodeFilter: { SHOW_TEXT: 4 },
    Node: { TEXT_NODE: 3 },
    requestAnimationFrame: (callback: () => void) => { callback(); return 0; },
  };
  const original = Object.getOwnPropertyDescriptors(globalThis);
  const save = ipc.saveLocalPosition;
  const load = ipc.loadEpubChapter;
  try {
    Object.assign(globalThis, globals);
    ipc.saveLocalPosition = async (_, position) => { writes.push(position); return []; };
    ipc.loadEpubChapter = async (_, index) => ({
      spineIndex: index,
      href: `${index}.xhtml`,
      title: `Chapter ${index + 1}`,
      html: ["Alpha", "Beta", "Gamma"][index] ?? "Z",
      isImageOnly: false,
      plainTextLen: 5,
      charCount: 5,
    });

    const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
      onSnapshot: () => {},
      onWorksUpdated: () => {},
      onSettingsUpdated: () => {},
      isToolsDialogOpen: () => false,
    });
    const opened = {
      format: "epub",
      source: {
        sourceId: "sync-epub",
        editionId: "ed-1",
        workId: "w-1",
        providerId: "local-epub",
        identityKey: "isbn:123",
        title: "Sync Book",
        author: "",
        url: "sample://sync.epub",
        directionPref: "vertical-rl",
        position: {
          chapterId: "0",
          url: "sample://sync.epub",
          paragraphIndex: 0,
          charOffset: 0,
          firstLineSnippet: "Alpha",
          epubCfi: "epubcfi(/6/2!/4/1:0)",
          precision: "epub-cfi",
          direction: "vertical-rl",
          spreadMode: "single",
          updatedAt: "2026-12-14T00:00:00.000Z",
        },
      },
      work: {},
      epub: {
        spine: [0, 1, 2].map((index) => ({ index, charCount: 5, isImageOnly: false, href: `${index}.xhtml`, title: `Chapter ${index + 1}` })),
        toc: [],
      },
    } as unknown as LocalBookOpenResult;

    const content = new TestElement();
    Object.assign(engine, {
      phase: "ready",
      openResult: opened,
      dom: { stageEl: { clientWidth: 400, clientHeight: 600 }, contentEl: content, viewportEl: new TestElement(), spineLineEl: new TestElement() },
      applyReflowLayout: () => {},
      scrollToPageIndex: () => {},
    });

    assert.equal(engine.getInteractionEpoch(), 0);
    const jumped = await engine.applySyncedSource({
      ...opened.source,
      position: {
        chapterId: "2",
        url: "sample://sync.epub",
        paragraphIndex: 0,
        charOffset: 0,
        firstLineSnippet: "Gamma",
        epubCfi: "epubcfi(/6/6!/4/1:0)",
        precision: "epub-cfi",
        direction: "vertical-rl",
        spreadMode: "paired",
        updatedAt: "2026-12-14T02:00:00.000Z",
      },
    });
    assert.equal(jumped, true);
    assert.equal(engine["spineIndex"], 2);
    assert.equal(writes.length, 0);

    // Calling persistNow immediately after applySyncedSource must NOT trigger a redundant write-back.
    await engine.persistNow();
    assert.equal(writes.length, 0);

    // Applying the exact same position again is a clean no-op.
    const repeat = await engine.applySyncedSource({
      ...opened.source,
      position: {
        chapterId: "2",
        url: "sample://sync.epub",
        paragraphIndex: 0,
        charOffset: 0,
        firstLineSnippet: "Gamma",
        epubCfi: "epubcfi(/6/6!/4/1:0)",
        precision: "epub-cfi",
        direction: "vertical-rl",
        spreadMode: "single",
        updatedAt: "2026-12-14T03:00:00.000Z",
      },
    });
    assert.equal(repeat, false);

    // User navigation increments interactionEpoch and persists cleanly.
    await engine.jumpToTocIndex(1);
    assert.equal(engine.getInteractionEpoch(), 1);
    await engine.persistNow();
    assert.equal(writes.length, 1);
    assert.equal(writes[0]?.chapterId, "1");

    // PDF synced position jump updates pdfPage without calling saveLocalPosition.
    const pdfEngine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
      onSnapshot: () => {},
      onWorksUpdated: () => {},
      onSettingsUpdated: () => {},
      isToolsDialogOpen: () => false,
    });
    const pdfOpened = {
      format: "pdf",
      source: {
        ...opened.source,
        sourceId: "sync-pdf",
        providerId: "local-pdf",
        url: "sample://sync.pdf",
      },
      work: {},
      pdfPageCount: 20,
    } as unknown as LocalBookOpenResult;
    Object.assign(pdfEngine, {
      phase: "ready",
      openResult: pdfOpened,
      pdfPage: 2,
      pdfNumPages: 20,
      renderPdfSpread: async () => {},
    });
    const pdfJumped = await pdfEngine.applySyncedSource({
      ...pdfOpened.source,
      position: {
        chapterId: "11",
        url: "sample://sync.pdf",
        pageNumber: 11,
        pageRatio: 0,
        precision: "pdf-page",
        direction: "vertical-rl",
        spreadMode: "single",
        updatedAt: "2026-12-14T04:00:00.000Z",
      },
    });
    assert.equal(pdfJumped, true);
    assert.equal(pdfEngine["pdfPage"], 11);
    assert.equal(writes.length, 1);

    engine.destroy();
    pdfEngine.destroy();
  } finally {
    ipc.saveLocalPosition = save;
    ipc.loadEpubChapter = load;
    for (const key of Object.keys(globals) as (keyof typeof globals)[]) {
      const descriptor = original[key];
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
});
