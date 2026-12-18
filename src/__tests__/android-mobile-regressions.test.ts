import assert from "node:assert/strict";
import test from "node:test";
import { checkAndroidReaderInvariants, loadRepoFiles } from "../../scripts/check-android-reader-invariants.mjs";
import { checkReleaseVersionConsistency, loadRepoVersions } from "../../scripts/check-release-version.mjs";
import { LocalReaderEngine, normalizeSvgIllustration } from "../reader/localReaderEngine.ts";
import { resolveEpubHref } from "../reader/epubLinks.ts";
import {
  computeAdjacentPrefetchIndices,
  EpubChapterCache,
  extractEpubProtocolImageUrls,
} from "../reader/chapterCache.ts";
import {
  classifyPointerGesture,
  createWheelTurnController,
  resolveNextPageIndicator,
  resolvePageTurnAxis,
  visualSideToDelta,
} from "../reader/readerGestures.ts";
import { ipc } from "../ipc.ts";
import { BookPaginationModel } from "../pagination.ts";
import type { LocalBookOpenResult } from "../types.ts";

const repoRoot = process.cwd();

test("android/mobile layout invariants pass on repository sources", () => {
  const errors = checkAndroidReaderInvariants(loadRepoFiles(repoRoot));
  assert.deepEqual(errors, []);
});

test("android/mobile invariant lint catches status bar safe-area regressions", () => {
  const base = loadRepoFiles(repoRoot);

  const missingAppSafeTop = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /#app\s*\{[^}]*\}/,
      "#app { max-width: 1100px; margin: 0 auto; padding: 0 16px 24px; }",
    ),
  };
  assert.ok(
    checkAndroidReaderInvariants(missingAppSafeTop).some((e) => e.includes("#app")),
    "expected lint failure when #app drops --safe-top padding",
  );

  const missingHideStatusBars = {
    ...base,
    pluginKt: base.pluginKt.replace("controller.hide(WindowInsetsCompat.Type.statusBars())", "// removed"),
  };
  assert.ok(
    checkAndroidReaderInvariants(missingHideStatusBars).some((e) => e.includes("hide Android statusBars()")),
    "expected lint failure when reading mode stops hiding Android statusBars()",
  );

  const reversedStatusBars = {
    ...base,
    pluginKt: base.pluginKt
      .replace("controller.hide(WindowInsetsCompat.Type.statusBars())", "__TMP_SHOW__")
      .replace("controller.show(WindowInsetsCompat.Type.statusBars())", "controller.hide(WindowInsetsCompat.Type.statusBars())")
      .replace("__TMP_SHOW__", "controller.show(WindowInsetsCompat.Type.statusBars())"),
  };
  assert.ok(
    checkAndroidReaderInvariants(reversedStatusBars).some((e) => e.includes("hide Android statusBars()")),
    "expected lint failure when reading/non-reading status bar branches are reversed",
  );

  const missingFocusHook = {
    ...base,
    mainActivityKt: base.mainActivityKt.replace(/override fun onWindowFocusChanged[\s\S]*?\n  \}/, ""),
  };
  assert.ok(
    checkAndroidReaderInvariants(missingFocusHook).some((e) => e.includes("onWindowFocusChanged")),
    "expected lint failure when MainActivity drops onWindowFocusChanged applySystemBars()",
  );
});

test("android/mobile invariant lint catches modal height and overflow regressions", () => {
  const base = loadRepoFiles(repoRoot);

  const unboundedDialog = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /dialog\s*\{[^}]*\}/,
      "dialog { padding: 0; max-height: 100dvh; }",
    ),
  };
  assert.ok(
    checkAndroidReaderInvariants(unboundedDialog).some((e) => e.includes("100dvh")),
    "expected lint failure when dialog reverts to unbounded max-height: 100dvh",
  );

  const brokenOverlayBody = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /\.overlay-body\s*\{[^}]*\}/,
      ".overlay-body { padding: 20px 22px; display: grid; gap: 18px; }",
    ),
  };
  const bodyErrors = checkAndroidReaderInvariants(brokenOverlayBody);
  assert.ok(bodyErrors.some((e) => e.includes("overflow-y: auto")));
  assert.ok(bodyErrors.some((e) => e.includes("minmax(0, 1fr)")));
});

test("android/mobile invariant lint catches SVG illustration 0x0 collapse regressions", () => {
  const base = loadRepoFiles(repoRoot);

  const collapsedSvg = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /\.epub-image-single svg,\s*\.epub-image-pane svg\s*\{[^}]*\}/,
      ".epub-image-single svg, .epub-image-pane svg { max-width: 100%; max-height: 100%; width: auto; height: auto; }",
    ),
  };
  assert.ok(
    checkAndroidReaderInvariants(collapsedSvg).some((e) => e.includes("0x0 collapse")),
    "expected lint failure when SVG illustrations revert to width: auto / height: auto",
  );

  const missingSpreadSvgRule = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /\.epub-image-single svg,\s*\.epub-image-pane svg/,
      ".epub-image-single svg",
    ),
  };
  assert.ok(
    checkAndroidReaderInvariants(missingSpreadSvgRule).some((e) => e.includes(".epub-image-pane svg")),
    "expected lint failure when spread layout drops .epub-image-pane svg rule alone",
  );

  const unboundedReaderWrap = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /\.local-reader-wrap\s*\{[^}]*\}/,
      ".local-reader-wrap { display: grid; grid-template-rows: auto 1fr auto; height: 100dvh; width: 100vw; }",
    ),
  };
  assert.ok(
    checkAndroidReaderInvariants(unboundedReaderWrap).some((e) => e.includes(".local-reader-wrap")),
    "expected lint failure when .local-reader-wrap omits grid-template-columns: minmax(0, 1fr)",
  );

  const collapsedWrapper = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /\.epub-image-single :is\(div, p, figure, section\),\s*\.epub-image-pane :is\(div, p, figure, section\)\s*\{[^}]*\}/,
      ".epub-image-single :is(div, p, figure, section), .epub-image-pane :is(div, p, figure, section) { height: 100%; display: flex; }",
    ),
  };
  assert.ok(
    checkAndroidReaderInvariants(collapsedWrapper).some((e) => e.includes("0px flex shrink")),
    "expected lint failure when SVG wrapper divs omit width: 100%",
  );
});

class FakeElement {
  attrs = new Map<string, string>();
  children: FakeElement[] = [];
  tagName: string;

  constructor(tagName: string, attrs: Record<string, string> = {}, children: FakeElement[] = []) {
    this.tagName = tagName;
    for (const [k, v] of Object.entries(attrs)) this.attrs.set(k, v);
    this.children = children;
  }

  getAttribute(name: string): string | null {
    return this.attrs.get(name) ?? null;
  }

  setAttribute(name: string, value: string): void {
    this.attrs.set(name, value);
  }

  querySelector(selector: string): FakeElement | null {
    return this.querySelectorAll(selector)[0] ?? null;
  }

  querySelectorAll(selector: string): FakeElement[] {
    const out: FakeElement[] = [];
    const visit = (el: FakeElement) => {
      for (const child of el.children) {
        if (child.tagName === selector) out.push(child);
        visit(child);
      }
    };
    visit(this);
    return out;
  }
}

test("normalizeSvgIllustration preserves 19.epub viewBox, ignores non-px units, and preserves child image x/y origin", () => {
  const svgWithViewBox = new FakeElement(
    "svg",
    { width: "100%", height: "100%", viewBox: "0 0 1441 2048" },
    [new FakeElement("image", { width: "1441", height: "2048" })],
  );
  const svgMissingViewBox = new FakeElement(
    "svg",
    { width: "100%", height: "100%" },
    [new FakeElement("image", { width: "2048", height: "1456" })],
  );
  const svgPhysicalUnitsWithOffsetChild = new FakeElement(
    "svg",
    { width: "10cm", height: "15cm" },
    [new FakeElement("image", { x: "100", y: "20", width: "400", height: "600" })],
  );
  const svgExplicitRatio = new FakeElement(
    "svg",
    { width: "800px", height: "1200px", preserveAspectRatio: "xMinYMid meet" },
    [],
  );
  const root = new FakeElement("div", {}, [
    svgWithViewBox,
    svgMissingViewBox,
    svgPhysicalUnitsWithOffsetChild,
    svgExplicitRatio,
  ]);

  normalizeSvgIllustration(root as unknown as ParentNode);

  assert.equal(svgWithViewBox.getAttribute("viewBox"), "0 0 1441 2048");
  assert.equal(svgWithViewBox.getAttribute("preserveAspectRatio"), "xMidYMid meet");

  assert.equal(svgMissingViewBox.getAttribute("viewBox"), "0 0 2048 1456");
  assert.equal(svgMissingViewBox.getAttribute("preserveAspectRatio"), "xMidYMid meet");

  assert.equal(svgPhysicalUnitsWithOffsetChild.getAttribute("viewBox"), "100 20 400 600");
  assert.equal(svgPhysicalUnitsWithOffsetChild.getAttribute("preserveAspectRatio"), "xMidYMid meet");

  assert.equal(svgExplicitRatio.getAttribute("viewBox"), "0 0 800 1200");
  assert.equal(svgExplicitRatio.getAttribute("preserveAspectRatio"), "xMinYMid meet");
});

test("mixed EPUB media use single-page bounds before image decoding and avoid column breaks", () => {
  const { stylesCss } = loadRepoFiles(repoRoot);
  const rule = stylesCss.match(/\.chapter-body :is\(img, svg\)[^{]*\{([^}]*)\}/)?.[1] ?? "";
  assert.match(rule, /break-inside:\s*avoid/);
  assert.match(rule, /max-width:[^;]*var\(--page-width\)/);
  assert.match(rule, /max-height:[^;]*var\(--page-height\)/);
  assert.doesNotMatch(stylesCss, /\.chapter-body img:not\(\[width\]\[height\]\)/);
  const pending = stylesCss.match(/\.chapter-body img\.reader-image-pending:not\(\[width\]\[height\]\)\s*\{([^}]*)\}/)?.[1] ?? "";
  assert.match(pending, /width:\s*var\(--page-width\)/);
  assert.match(pending, /height:\s*var\(--page-height\)/);
  assert.match(pending, /object-fit:\s*scale-down/);
  const vrlHeading = stylesCss.match(/\.local-content\[data-dir="vertical-rl"\] \.chapter-body :is\(h1, h2, h3, h4, h5, h6\)\s*\{([^}]*)\}/)?.[1] ?? "";
  assert.match(vrlHeading, /line-height:\s*var\(--line-pitch/);
  assert.match(vrlHeading, /margin:\s*0 0 0 var\(--line-pitch/);
  const vrlHr = stylesCss.match(/\.local-content\[data-dir="vertical-rl"\] \.chapter-body hr\s*\{([^}]*)\}/)?.[1] ?? "";
  assert.match(vrlHr, /width:\s*var\(--line-pitch/);
  assert.match(vrlHr, /margin:\s*0/);
});

test("mixed EPUB illustrations stay on one page and keep the following vertical lines aligned", () => {
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  class Style extends Map<string, string> {
    setProperty(name: string, value: string) { this.set(name, value); }
    removeProperty(name: string) { this.delete(name); }
    px(name: string) { return Number.parseFloat(this.get(name) ?? "0"); }
  }
  // Ten 35px lines per page. The first image starts two lines before the spine.
  const images = [[280, 241], [556, 175], [766, 140]].map(([offset, width], index) => ({
    localName: index === 1 ? "svg" : "img",
    style: { paddingRight: "", paddingLeft: "", display: "" },
    getAttribute: (name: string) => name === "id" ? `image-${index}` : null,
    getBoundingClientRect: () => ({ right: 800 - offset, width, height: 400 }),
  }));
  const glyph = {
    localName: "img",
    style: { paddingRight: "", paddingLeft: "", display: "" },
    getAttribute: () => "first",
    getBoundingClientRect: () => ({ right: 795, width: 19, height: 19 }),
  };
  const gaps = () => images.map(({ style }) => [
    Number.parseFloat(style.paddingRight) || 0, Number.parseFloat(style.paddingLeft) || 0,
  ]);
  const contentEl = {
    dataset: {}, style: new Style(),
    querySelectorAll: (selector: string) => selector.startsWith("[id]")
      ? [glyph, ...images, { localName: "figure", textContent: "Plate caption", getAttribute: () => "plate", querySelector: () => images[0] }]
      : [...images, glyph],
    getBoundingClientRect: () => ({ right: 800 }),
    get scrollWidth() { return 941 + gaps().flat().reduce((sum, gap) => sum + gap, 0); },
  };
  const viewportEl = {
    dataset: {}, style: new Style(), scrollLeft: 0,
    getBoundingClientRect: () => ({ right: 800 }),
  };
  let paired = true;
  Object.assign(engine, {
    openResult: { format: "epub", source: {} },
    currentChapter: { isImageOnly: false },
    spreadLayout: () => ({ paired, segmented: false }),
    dom: {
      stageEl: { clientWidth: 800, clientHeight: 600, getBoundingClientRect: () => ({ left: 0, right: 800 }) },
      viewportEl, spineLineEl: { style: {} }, contentEl,
    },
  });
  engine["applyReflowLayout"]();
  // Earlier gaps count toward later offsets. The third image fits exactly.
  assert.deepEqual(gaps(), [[70, 4], [70, 0], [0, 0]]);
  assert.equal(engine["totalPages"], 4);
  assert.equal(contentEl.style.px("--page-width"), 350);
  assert.equal(contentEl.style.px("--page-height"), 552);
  assert.equal(glyph.style.display, "inline");
  assert.equal(glyph.style.paddingLeft, "");
  assert.equal(engine["getFragmentPageZeroBased"]("image-0"), 1);

  assert.equal(engine["getFragmentPageZeroBased"]("plate"), 1);
  engine["linePhaseOffset"] = 140;
  assert.equal(engine["getFragmentPageZeroBased"]("plate"), 0);
  engine["totalPages"] = 3;
  assert.equal(engine["scrollToFragment"]("first"), true);
  assert.equal(viewportEl.scrollLeft, 0);
  assert.equal(engine["linePhaseOffset"], 0);
  assert.equal(engine["totalPages"], 4);

  // The same chapter reflows to a single page. Only the line alignment gap remains.
  paired = false;
  engine["applyReflowLayout"]();
  assert.equal(contentEl.style.px("--page-width"), 735);
  assert.deepEqual(gaps(), [[0, 4], [0, 0], [0, 0]]);

  paired = true;
  engine["directionPref"] = "horizontal-tb";
  engine["applyReflowLayout"]();
  assert.equal(contentEl.style.px("--page-width"), 350); // excludes the 36px column gap
  assert.equal(glyph.style.display, "inline");
  assert.deepEqual(gaps(), [[0, 0], [0, 0], [0, 0]]);
});

test("vertical-rl image pagination tolerates subpixel boundaries and compensates earlier-illustration phase shifts", () => {
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  class Style extends Map<string, string> {
    setProperty(name: string, value: string) { this.set(name, value); }
    removeProperty(name: string) { this.delete(name); }
  }
  const subpixelImages = [
    { offset: 350.02, width: 350, id: "near-after" },
    { offset: 699.98, width: 350, id: "near-before" },
  ].map(({ offset, width, id }) => ({
    localName: "svg",
    style: { paddingRight: "", paddingLeft: "", display: "" },
    getAttribute: (name: string) => name === "id" ? id : null,
    getBoundingClientRect: () => ({ right: 1000 - offset, width, height: 400 }),
  }));
  const contentEl = {
    dataset: {} as Record<string, string>,
    style: new Style(),
    querySelectorAll: () => subpixelImages,
    getBoundingClientRect: () => ({ right: 1000 }),
    get scrollWidth() { return 1050; },
  };
  Object.assign(engine, {
    openResult: { format: "epub", source: {} },
    currentChapter: { isImageOnly: false },
    spreadLayout: () => ({ paired: true, segmented: false }),
    dom: {
      stageEl: { clientWidth: 800, clientHeight: 600, getBoundingClientRect: () => ({ left: 0, right: 800 }) },
      viewportEl: { dataset: {}, style: new Style(), scrollLeft: 0, getBoundingClientRect: () => ({ left: 0, right: 700 }) },
      spineLineEl: { style: {} },
      contentEl,
    },
  });
  engine["applyReflowLayout"]();
  assert.equal(Number.parseFloat(subpixelImages[0].style.paddingRight), 0);
  assert.equal(Number.parseFloat(subpixelImages[0].style.paddingLeft), 0);
  assert.ok(Number.parseFloat(subpixelImages[1].style.paddingRight) < 0.5);
  assert.equal(Number.parseFloat(subpixelImages[1].style.paddingLeft), 0);

  const nearPageOne = {
    localName: "svg",
    style: { paddingRight: "0px", paddingLeft: "0px", display: "" },
    getBoundingClientRect: () => ({ right: 1000 - 349.99, width: 350, height: 400 }),
  } as unknown as Element;
  assert.equal(engine["elementPage"](nearPageOne), 1);

  engine["linePhaseOffset"] = 105;
  engine["scrollToResolvedAnchor"]({ image: nearPageOne, level: "exact-cfi" });
  assert.equal(engine["linePhaseOffset"], 0);
  assert.equal(engine["currentPage"], 2);

  const phaseEngine = new LocalReaderEngine({ fontSize: 21, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  const earlierImg = {
    localName: "svg",
    style: { paddingRight: "0px", paddingLeft: "0px", display: "" },
    getBoundingClientRect: () => ({
      right: 2000 - 200,
      width: 273 + (Number.parseFloat(earlierImg.style.paddingRight) || 0) + (Number.parseFloat(earlierImg.style.paddingLeft) || 0),
      height: 500,
    }),
  };
  const baseWidth = 6 * 273;
  let phaseScrollLeft = 0;
  const phaseContentStyle = { minWidth: `${8 * 273}px`, setProperty() {} };
  const phaseContentEl = {
    style: phaseContentStyle,
    querySelectorAll: () => [earlierImg],
    getBoundingClientRect: () => ({ right: 2000 }),
    get scrollWidth() {
      const minW = Number.parseFloat(phaseContentStyle.minWidth) || 0;
      const pad = (Number.parseFloat(earlierImg.style.paddingRight) || 0) + (Number.parseFloat(earlierImg.style.paddingLeft) || 0);
      return Math.max(minW, baseWidth + pad);
    },
  };
  const origDoc = globalThis.document;
  try {
    (globalThis as unknown as { document: unknown }).document = {
      createRange: () => ({
        setStart() {},
        setEnd() {},
        getClientRects: () => {
          const pad = (Number.parseFloat(earlierImg.style.paddingRight) || 0) + (Number.parseFloat(earlierImg.style.paddingLeft) || 0);
          const colStart = 200 + 273 + pad + 234;
          return [{ right: 2000 - colStart, left: 2000 - colStart - 21, top: 10, bottom: 31, width: 21, height: 21 }];
        },
        getBoundingClientRect: () => ({ right: 0, left: 0, top: 0, bottom: 0, width: 0, height: 0 }),
      }),
    };
    const phasePagination = new BookPaginationModel([{ index: 0, charCount: 4000, isImageOnly: false }]);
    phasePagination.recordMeasuredPages(0, 4);
    Object.assign(phaseEngine, {
      openResult: { format: "epub", source: {} },
      currentChapter: { isImageOnly: false },
      directionPref: "vertical-rl",
      isPairedNow: true,
      pageStride: 273,
      lastPageH: 500,
      linePitch: 39,
      contentScrollWidth: baseWidth,
      totalPages: 6,
      pagination: phasePagination,
      dom: {
        stageEl: { clientWidth: 656, clientHeight: 728 },
        viewportEl: {
          style: { removeProperty() {}, setProperty() {} },
          get scrollLeft() { return phaseScrollLeft; },
          set scrollLeft(v: number) { phaseScrollLeft = v; },
          getBoundingClientRect: () => ({ left: 55, right: 601 }),
        },
        contentEl: phaseContentEl,
        spineLineEl: { style: {} },
      },
    });
    phaseEngine["linePhaseOffset"] = 0;
    phaseEngine["refreshVerticalScrollMetrics"]();
    assert.equal(phaseEngine["totalPages"], 6);
    assert.equal(phasePagination.getBookPageRange(0, 1, 1).bookTotalPages, 6);

    earlierImg.style.paddingRight = "73px";
    phaseEngine["scrollToResolvedAnchor"]({
      node: { data: "正文" } as unknown as Text,
      offset: 0,
      paragraphIndex: 1,
      level: "exact-cfi",
    });
    const activePhase = phaseEngine["linePhaseOffset"];
    const finalPad = (Number.parseFloat(earlierImg.style.paddingRight) || 0) + (Number.parseFloat(earlierImg.style.paddingLeft) || 0);
    const finalAnchorOffset = 200 + 273 + finalPad + 234;
    const residual = (((finalAnchorOffset - activePhase) % 273) + 273) % 273;
    assert.ok(residual < 0.5 || 273 - residual < 0.5, `Expected 0 residual, got ${residual}`);
    const imgStart = 200 + (Number.parseFloat(earlierImg.style.paddingRight) || 0);
    const imgResidual = (((imgStart - activePhase) % 273) + 273) % 273;
    assert.ok(imgResidual < 0.5 || 273 - imgResidual < 0.5, `Expected 0 img residual, got ${imgResidual}`);
  } finally {
    (globalThis as unknown as { document: unknown }).document = origDoc;
  }
});

test("resolveNextPageIndicator places '<' on left edge for RTL (vertical-rl) and '>' on right edge for LTR (horizontal-tb)", () => {
  const rtl = resolveNextPageIndicator("vertical-rl");
  assert.equal(rtl.side, "left");
  assert.equal(rtl.glyph, "‹");
  assert.equal(visualSideToDelta(rtl.side, "vertical-rl"), 1);

  const ltr = resolveNextPageIndicator("horizontal-tb");
  assert.equal(ltr.side, "right");
  assert.equal(ltr.glyph, "›");
  assert.equal(visualSideToDelta(ltr.side, "horizontal-tb"), 1);
});

test("classifyPointerGesture supports cross-platform touch/pen swipes, edge taps, and protects desktop mouse text selection", () => {
  const bounds = { left: 0, width: 400 };

  // Touch swipe left->right (dx > 0) pulls left page in -> "left" (RTL next, LTR prev)
  const swipeRight = classifyPointerGesture(
    { x: 100, y: 300, time: 0, pointerType: "touch" },
    { x: 220, y: 310, time: 180, pointerType: "touch" },
    bounds,
    false,
  );
  assert.equal(swipeRight, "left");
  assert.equal(visualSideToDelta(swipeRight!, "vertical-rl"), 1);
  assert.equal(visualSideToDelta(swipeRight!, "horizontal-tb"), -1);

  // Pen swipe right->left (dx < 0) pulls right page in -> "right" (LTR next, RTL prev)
  const penSwipeLeft = classifyPointerGesture(
    { x: 300, y: 300, time: 0, pointerType: "pen" },
    { x: 180, y: 290, time: 160, pointerType: "pen" },
    bounds,
    false,
  );
  assert.equal(penSwipeLeft, "right");
  assert.equal(visualSideToDelta(penSwipeLeft!, "horizontal-tb"), 1);
  assert.equal(visualSideToDelta(penSwipeLeft!, "vertical-rl"), -1);

  // Vertical swipe should not trigger page turn
  assert.equal(
    classifyPointerGesture(
      { x: 200, y: 100, time: 0, pointerType: "touch" },
      { x: 230, y: 260, time: 150, pointerType: "touch" },
      bounds,
      false,
    ),
    null,
  );

  // Mouse drag must NOT trigger swipe (preserves text selection on laptops)
  assert.equal(
    classifyPointerGesture(
      { x: 100, y: 200, time: 0, pointerType: "mouse" },
      { x: 260, y: 200, time: 200, pointerType: "mouse" },
      bounds,
      false,
    ),
    null,
  );

  // Active text selection must block touch/pen swipe (e.g. dragging selection handles)
  assert.equal(
    classifyPointerGesture(
      { x: 100, y: 300, time: 0, pointerType: "touch" },
      { x: 240, y: 300, time: 180, pointerType: "touch" },
      bounds,
      true,
    ),
    null,
  );

  // Edge taps on touch or mouse turn pages; center tap or active selection does not
  assert.equal(
    classifyPointerGesture(
      { x: 40, y: 300, time: 0, pointerType: "touch" },
      { x: 42, y: 301, time: 90, pointerType: "touch" },
      bounds,
      false,
    ),
    "left",
  );
  assert.equal(
    classifyPointerGesture(
      { x: 360, y: 300, time: 0, pointerType: "mouse" },
      { x: 360, y: 300, time: 80, pointerType: "mouse" },
      bounds,
      false,
    ),
    "right",
  );
  assert.equal(
    classifyPointerGesture(
      { x: 200, y: 300, time: 0, pointerType: "touch" },
      { x: 200, y: 300, time: 80, pointerType: "touch" },
      bounds,
      false,
    ),
    null,
  );
  assert.equal(
    classifyPointerGesture(
      { x: 40, y: 300, time: 0, pointerType: "mouse" },
      { x: 40, y: 300, time: 80, pointerType: "mouse" },
      bounds,
      true,
    ),
    null,
  );
});

test("createWheelTurnController turns discrete pages on trackpad horizontal swipe, continuous inertia tail, and line/page-mode wheel", () => {
  const wheel = createWheelTurnController({ threshold: 48, cooldownMs: 280, resetIdleMs: 180 });
  // Trackpad two-finger swipe left->right (deltaX < 0) in RTL -> next page (+1)
  assert.equal(wheel.consume(-20, 0, 100, "vertical-rl"), null);
  assert.equal(wheel.consume(-35, 0, 120, "vertical-rl"), 1);
  // Continuous momentum tail even past 280ms cooldown stays latched until an idle gap
  for (let t = 160; t <= 600; t += 40) {
    assert.equal(wheel.consume(-24, 0, t, "vertical-rl"), null);
  }
  // After an idle gap (> 180ms), horizontal LTR swipe right->left (deltaX > 0) -> next page (+1)
  assert.equal(wheel.consume(60, 0, 900, "horizontal-tb"), 1);
  // Line-mode mouse wheel (deltaMode = 1, 3 lines = 120px) turns on a single notch
  assert.equal(wheel.consume(0, 3, 1300, "vertical-rl", 1), 1);
  // Page-mode mouse wheel (deltaMode = 2, -1 page = -400px) turns back cleanly
  assert.equal(wheel.consume(0, -1, 1700, "horizontal-tb", 2), -1);
});

test("android/mobile invariant lint catches missing gesture touch-action or directional indicator regressions", () => {
  const base = loadRepoFiles(repoRoot);
  const brokenTouchAction = {
    ...base,
    stylesCss: base.stylesCss.replace(/\.local-stage\s*\{[^}]*\}/, ".local-stage { position: relative; }"),
  };
  assert.ok(checkAndroidReaderInvariants(brokenTouchAction).some((e) => e.includes("touch-action: pan-y")));

  const brokenViewportScroll = {
    ...base,
    stylesCss: base.stylesCss.replace(
      /\.local-viewport\s*\{[^}]*\}/,
      ".local-viewport { position: relative; overflow-x: auto; overflow-y: hidden; }",
    ),
  };
  assert.ok(checkAndroidReaderInvariants(brokenViewportScroll).some((e) => e.includes(".local-viewport")));

  const brokenIndicator = {
    ...base,
    localReaderScreenTsx: base.localReaderScreenTsx!.replace("resolveNextPageIndicator(", "removed("),
  };
  assert.ok(checkAndroidReaderInvariants(brokenIndicator).some((e) => e.includes("resolveNextPageIndicator")));

  const clampedTurnRegression = {
    ...base,
    localReaderEngineTs: base.localReaderEngineTs!.replace(
      "const curZero = Math.max(0, Math.min(this.totalPages - 1, this.currentPage - 1));",
      "const curZero = this.getCurrentZeroBasedPage();",
    ),
  };
  assert.ok(checkAndroidReaderInvariants(clampedTurnRegression).some((e) => e.includes("applyPageTurn()")));
});

test("resolvePageTurnAxis lets user override RTL/LTR independently of vertical-rl writing mode", () => {
  assert.equal(resolvePageTurnAxis("auto", "vertical-rl"), "rtl");
  assert.equal(resolvePageTurnAxis("auto", "horizontal-tb"), "ltr");
  assert.equal(resolvePageTurnAxis("ltr", "vertical-rl"), "ltr");
  assert.equal(resolvePageTurnAxis("rtl", "horizontal-tb"), "rtl");

  const verticalLtrInd = resolveNextPageIndicator(resolvePageTurnAxis("ltr", "vertical-rl"));
  assert.equal(verticalLtrInd.side, "right");
  assert.equal(verticalLtrInd.glyph, "›");
  assert.equal(visualSideToDelta("right", "ltr"), 1);
  assert.equal(visualSideToDelta("left", "ltr"), -1);
});

test("resolveEpubHref resolves relative TOC links, same-chapter fragments, and rejects external/js schemes", () => {
  const spine = [
    { index: 6, href: "OEBPS/Text/p-toc-001.xhtml" },
    { index: 8, href: "OEBPS/Text/p-002.xhtml" },
    { index: 9, href: "OEBPS/Text/p-003.xhtml" },
  ];
  assert.deepEqual(resolveEpubHref("OEBPS/Text/p-toc-001.xhtml", "p-002.xhtml#id-a002", spine), {
    kind: "internal",
    spineIndex: 8,
    fragment: "id-a002",
  });
  assert.deepEqual(resolveEpubHref("OEBPS/Text/p-toc-001.xhtml", "../Text/p-003.xhtml", spine), {
    kind: "internal",
    spineIndex: 9,
    fragment: null,
  });
  assert.deepEqual(resolveEpubHref("OEBPS/Text/p-002.xhtml", "#id-a003", spine), {
    kind: "internal",
    spineIndex: 8,
    fragment: "id-a003",
  });
  assert.deepEqual(resolveEpubHref("OEBPS/Text/p-toc-001.xhtml", "https://example.com", spine), {
    kind: "external",
    href: "https://example.com",
  });
  assert.deepEqual(resolveEpubHref("OEBPS/Text/p-toc-001.xhtml", "javascript:alert(1)", spine), {
    kind: "ignored",
  });
});

test("short final vertical-rl page (like 19.epub TOC p8) advances cleanly to next spine chapter (p9)", async () => {
  const snapshots: Array<{ effectiveDirection: string; effectivePageTurnDirection: string; pageTurnPref: string }> = [];
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: (snap) => {
      snapshots.push(snap);
    },
    onWorksUpdated: () => {},
    onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  const loadedSpines: number[] = [];
  const savedTurns: Array<string | null | undefined> = [];
  const origSavePos = ipc.saveLocalPosition;
  try {
    ipc.saveLocalPosition = async (_id, _pos, _dir, pageTurn) => {
      savedTurns.push(pageTurn);
      return [];
    };
    const spine = Array.from({ length: 8 }, (_, index) => ({
      index,
      idref: index === 6 ? "toc" : index === 7 ? "p001" : `p${index}`,
      href: index === 6 ? "OEBPS/Text/p-toc-001.xhtml" : `OEBPS/Text/p-${index}.xhtml`,
      title: index === 6 ? "目次" : `Spine ${index}`,
      charCount: index === 6 ? 80 : 120,
      isImageOnly: index === 7,
    }));
    const opened = {
      format: "epub",
      source: { sourceId: "s1", title: "19.epub", url: "19.epub", pageTurnDirection: "auto" },
      work: {},
      epub: {
        direction: "vertical-rl",
        spine,
        toc: [],
      },
    } as unknown as LocalBookOpenResult;

    Object.assign(engine, {
      openResult: opened,
      spineIndex: 6,
      pairedSpineIndices: [6],
      totalPages: 2,
      currentPage: 2,
      isPairedNow: false,
      loadReflowableChapter: async (_pos: unknown, _last: boolean, _cur: unknown, nextSpine: number) => {
        loadedSpines.push(nextSpine);
        engine["spineIndex"] = nextSpine;
        engine["pairedSpineIndices"] = [nextSpine];
        engine["currentPage"] = 1;
        engine["totalPages"] = 1;
      },
    });

    assert.equal(engine["effectivePageTurnDirection"](), "rtl");
    await engine.turnPageByVisualButton("left");
    assert.deepEqual(loadedSpines, [7]);
    assert.equal(engine["spineIndex"], 7);

    // Override page-turn direction to LTR per-book while keeping vertical-rl writing mode:
    // visual "left" now moves backward (spine 7 -> spine 6) and persists via saveLocalPosition.
    await engine.setPageTurnDirection("ltr");
    const lastSnap = snapshots[snapshots.length - 1];
    assert.equal(lastSnap?.effectiveDirection, "vertical-rl");
    assert.equal(lastSnap?.pageTurnPref, "ltr");
    assert.equal(lastSnap?.effectivePageTurnDirection, "ltr");
    assert.ok(savedTurns.includes("ltr"), "expected per-book pageTurnDirection to persist via saveLocalPosition");
    await engine.turnPageByVisualButton("left");
    assert.deepEqual(loadedSpines, [7, 6]);
    assert.equal(engine["spineIndex"], 6);
  } finally {
    ipc.saveLocalPosition = origSavePos;
    engine["reflow"].cancel();
  }
});

test("multi-fragment TOC items in one spine select the matching/first fragment instead of the last", () => {
  const snapshots: Array<{ activeTocKey: string; tocItems: unknown[] }> = [];
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: (snap) => snapshots.push(snap),
    onWorksUpdated: () => {},
    onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  Object.assign(engine, {
    openResult: {
      format: "epub",
      source: { sourceId: "s1", title: "19.epub", url: "19.epub" },
      work: {},
      epub: {
        direction: "vertical-rl",
        spine: [
          { index: 0, idref: "p0", href: "OEBPS/Text/p-001.xhtml", title: "p1", charCount: 10, isImageOnly: false },
          { index: 1, idref: "p1", href: "OEBPS/Text/p-002.xhtml", title: "p2", charCount: 500, isImageOnly: false },
        ],
        toc: [
          { title: "Cover", href: "OEBPS/Text/p-001.xhtml", spineIndex: 0 },
          { title: "Intro", href: "OEBPS/Text/p-002.xhtml#intro", spineIndex: 1 },
          { title: "Notes", href: "OEBPS/Text/p-002.xhtml#notes", spineIndex: 1 },
        ],
      },
    } as unknown as LocalBookOpenResult,
    spineIndex: 1,
    activeFragment: null,
  });
  engine["emitSnapshot"]();
  const snap1 = snapshots[snapshots.length - 1];
  assert.equal(snap1?.activeTocKey, "toc-1");

  engine["activeFragment"] = "notes";
  engine["emitSnapshot"]();
  const snap2 = snapshots[snapshots.length - 1];
  assert.equal(snap2?.activeTocKey, "toc-2");
  // Stable tocItems reference prevents Solid <For> from recreating <option> elements and resetting <select>
  assert.strictEqual(snap1?.tocItems, snap2?.tocItems);

  // Also ensure removing vertical-rl minWidth padding is caught by invariant lint
  const files = loadRepoFiles(repoRoot);
  const brokenMinWidth = checkAndroidReaderInvariants({
    ...files,
    localReaderEngineTs: (files.localReaderEngineTs ?? "").replace(
      "contentEl.style.minWidth = `${totalSpanPages * this.pageStride}px`;",
      "// removed",
    ),
  });
  assert.ok(brokenMinWidth.some((e: string) => /minWidth/.test(e)));
  engine["reflow"].cancel();
});

test("EpubChapterCache deduplicates in-flight loads, enforces LRU bounds, and computes illustration lookahead", async () => {
  const urls = extractEpubProtocolImageUrls(
    '<svg><image xlink:href="http://epub.localhost/s1/abc/OEBPS/Images/01.jpg"/></svg>' +
      '<img src="epub://localhost/s1/abc/OEBPS/Images/02.png"/>' +
      '<img src="data:image/png;base64,AAAA"/>' +
      '<img src="http://epub.localhost/s1/abc/OEBPS/Images/01.jpg"/>',
  );
  assert.deepEqual(urls, [
    "http://epub.localhost/s1/abc/OEBPS/Images/01.jpg",
    "epub://localhost/s1/abc/OEBPS/Images/02.png",
  ]);

  // Illustration sequence looks 2 spines ahead + 1 behind
  assert.deepEqual(
    computeAdjacentPrefetchIndices([1], 10, (i) => i <= 3),
    [2, 3, 0],
  );
  // Plain text chapter looks 1 spine ahead + 1 behind
  assert.deepEqual(
    computeAdjacentPrefetchIndices([6], 10, () => false),
    [7, 5],
  );

  const cache = new EpubChapterCache(2, 2);
  cache.reset("book1:hash1");
  let calls = 0;
  const makeChapter = (idx: number) => ({
    spineIndex: idx,
    href: `OEBPS/p-${idx}.xhtml`,
    title: `p${idx}`,
    html: `<p>${idx}</p>`,
    isImageOnly: false,
    plainTextLen: 1,
    charCount: 1,
  });
  const fetcher = async (idx: number) => {
    calls++;
    await new Promise((r) => setTimeout(r, 5));
    return makeChapter(idx);
  };

  // Concurrent loads of same spine deduplicate to 1 IPC call
  const [a, b] = await Promise.all([cache.load(1, fetcher), cache.load(1, fetcher)]);
  assert.equal(calls, 1);
  assert.strictEqual(a, b);

  await cache.load(2, fetcher);
  assert.equal(calls, 2);
  // Touch spine 1 so spine 2 becomes LRU
  assert.equal(cache.get(1)?.spineIndex, 1);
  await cache.load(3, fetcher);
  // Capacity 2 evicted spine 2, kept 1 and 3
  assert.equal(cache.get(2), undefined);
  assert.equal(cache.get(1)?.spineIndex, 1);
  assert.equal(cache.get(3)?.spineIndex, 3);

  // Resetting with a new hash clears stale chapters
  cache.reset("book1:hash2");
  assert.equal(cache.get(1), undefined);
});

test("android/mobile invariant lint guards EPUB/PDF app-picker intent registration and MainActivity onNewIntent", () => {
  const base = loadRepoFiles(repoRoot);
  const missingEpubMime = checkAndroidReaderInvariants({
    ...base,
    androidManifestXml: (base.androidManifestXml ?? "").replaceAll('android:mimeType="application/epub+zip"', ""),
  });
  assert.ok(missingEpubMime.some((e: string) => /application\/epub\+zip/.test(e)));

  const missingPdfMime = checkAndroidReaderInvariants({
    ...base,
    androidManifestXml: (base.androidManifestXml ?? "").replaceAll('android:mimeType="application/pdf"', ""),
  });
  assert.ok(missingPdfMime.some((e: string) => /application\/pdf/.test(e)));

  const missingOnNewIntent = checkAndroidReaderInvariants({
    ...base,
    mainActivityKt: base.mainActivityKt.replaceAll("onNewIntent", "removedHook"),
  });
  assert.ok(missingOnNewIntent.some((e: string) => /onNewIntent/.test(e)));

  const wrappedNav = checkAndroidReaderInvariants({
    ...base,
    stylesCss: base.stylesCss.replace("#nav { display: flex; gap: 18px; flex-wrap: nowrap;", "#nav { display: flex; gap: 18px; flex-wrap: wrap;"),
  });
  assert.ok(wrappedNav.some((e: string) => /flex-wrap: wrap/.test(e)));
});

test("android/mobile invariant lint catches BackendAdapter managed after webview creation", () => {
  const base = loadRepoFiles(repoRoot);
  const brokenOrder = `
    tauri::WebviewWindowBuilder::from_config(app, &win_cfg)?.build()?;
    tauri::window::WindowBuilder::from_config(app, &win_cfg)?.build()?;
    app.manage(BackendAdapter::new(store, data_dir.clone(), db_path, book_cache, portable));
  `;
  const errors = checkAndroidReaderInvariants({
    ...base,
    tauriLibRs: brokenOrder,
  });
  assert.ok(errors.some((e: string) => /WebviewWindowBuilder::from_config/.test(e)));
  assert.ok(errors.some((e: string) => /WindowBuilder::from_config/.test(e)));
});

test("release version check passes on repo and rejects manifest/tag drift", () => {
  const versions = loadRepoVersions(repoRoot);
  assert.deepEqual(checkReleaseVersionConsistency(versions), []);
  assert.deepEqual(checkReleaseVersionConsistency(versions, `v${versions["package.json"]}`), []);

  const drifted = { ...versions, "src-tauri/tauri.conf.json": "9.9.9" };
  assert.ok(checkReleaseVersionConsistency(drifted).some((e) => /mismatch/i.test(e)));
  assert.ok(checkReleaseVersionConsistency(versions, "v9.9.9").some((e) => /does not match/i.test(e)));
});

test("mock check_for_update returns noRelease and open_external_url enforces https", async () => {
  const result = await ipc.checkForUpdate(true);
  assert.equal(result.status, "noRelease");
  assert.ok(result.releaseUrl.startsWith("https://github.com/phillui-37/shuyu/releases"));
  await assert.rejects(ipc.openExternalUrl("http://github.com/phillui-37/shuyu/releases"), /HTTPS/);
});

test("mock getBatteryStatus and saveReaderSettings clamp HUD metrics to max 2", async () => {
  const battery = await ipc.getBatteryStatus();
  assert.ok(battery.levelPercent === null || (battery.levelPercent >= 0 && battery.levelPercent <= 100));

  const saved = await ipc.saveReaderSettings({
    fontSize: 19,
    fontFamily: "serif",
    hudEnabled: true,
    hudMetrics: ["clock", "battery", "clock", "readSpeed"],
    remindersEnabled: true,
    restReminderMinutes: 300,
  });
  assert.deepEqual(saved.settings.hudMetrics, ["clock", "battery"]);
  assert.equal(saved.settings.restReminderMinutes, 180);
});

test("android/mobile invariant lint catches missing HUD overflow containment or Android battery command", () => {
  const base = loadRepoFiles(repoRoot);
  const brokenHud = checkAndroidReaderInvariants({
    ...base,
    stylesCss: base.stylesCss.replace(".local-hud-center {", ".local-hud-center-removed {"),
  });
  assert.ok(brokenHud.some((e: string) => /\.local-hud-center/.test(e)));

  const missingBattery = checkAndroidReaderInvariants({
    ...base,
    pluginKt: base.pluginKt.replace("fun getBatteryStatus", "fun removedBattery"),
  });
  assert.ok(missingBattery.some((e: string) => /getBatteryStatus/.test(e)));
});

test("vertical-rl reflow aligns anchor to exact first row in paired/hinge mode and avoids backward drift", async () => {
  const snapshots: Array<{ currentPage?: number; canTurnPrev: boolean; fontSize: number }> = [];
  const engine = new LocalReaderEngine({ fontSize: 20, fontFamily: "serif" }, {
    onSnapshot: (snap) => snapshots.push(snap),
    onWorksUpdated: () => {},
    onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });

  // Synthetic DOM for vertical-rl: pageStride=400, linePitch=40, contentScrollWidth=1000
  // Anchor character sits on line 13 (center at 540px from content right -> exactOffset=520, rawPage=1, phase=120).
  const vpState = { scrollLeft: 0 };
  const vpRect = { left: 100, right: 500, top: 0, bottom: 600, width: 400, height: 600 };
  const hingeState = { scrollLeft: 0, style: { visibility: "hidden" } };
  const viewportEl = {
    get scrollLeft() { return vpState.scrollLeft; },
    set scrollLeft(v: number) { vpState.scrollLeft = v; },
    getBoundingClientRect: () => vpRect,
  } as unknown as HTMLElement;
  const illustration = {
    localName: "img",
    style: { paddingRight: "40px", paddingLeft: "", display: "" },
    getBoundingClientRect: () => ({ right: vpRect.right - vpState.scrollLeft - 760, width: 240, height: 400 }),
  };
  const illustrations = [illustration];
  const contentEl = {
    children: illustrations,
    querySelectorAll: () => illustrations,
    textContent: "",
    // In vertical-rl, contentRect.right moves right by -scrollLeft
    getBoundingClientRect: () => ({
      left: vpRect.right - 1000 - vpState.scrollLeft,
      right: vpRect.right - vpState.scrollLeft,
      top: 0,
      bottom: 600,
      width: 1000,
      height: 600,
    }),
  } as unknown as HTMLElement;

  const origDocument = globalThis.document;
  const origSaveSettings = ipc.saveReaderSettings;
  const origSavePos = ipc.saveLocalPosition;
  try {
    (globalThis as unknown as { document: unknown }).document = {
      createRange: () => ({
        setStart: () => {},
        setEnd: () => {},
        getClientRects: () => [{
          // Anchor on line 13: right edge at contentRect.right - 528, left edge at contentRect.right - 548 (center = 538)
          left: (vpRect.right - vpState.scrollLeft) - 548,
          right: (vpRect.right - vpState.scrollLeft) - 528,
          top: 20,
          bottom: 40,
          width: 20,
          height: 20,
        }],
        getBoundingClientRect: () => ({ left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0 }),
      }),
    };
    ipc.saveReaderSettings = async (next) => ({ settings: next }) as unknown as Awaited<ReturnType<typeof origSaveSettings>>;
    ipc.saveLocalPosition = async () => [];

    const loadedSpines: number[] = [];
    Object.assign(engine, {
      dom: { stageEl: {} as HTMLElement, viewportEl, contentEl, spineLineEl: {} as HTMLElement },
      hingeViewport: hingeState as unknown as HTMLElement,
      openResult: {
        format: "epub",
        source: { sourceId: "s-vrl", title: "vrl", url: "vrl.epub", directionPref: "vertical-rl", pageTurnDirection: "auto" },
        work: {},
        epub: {
          spine: [
            { index: 0, idref: "p0", href: "p0.xhtml", title: "ch0", charCount: 400, isImageOnly: false },
            { index: 1, idref: "p1", href: "p1.xhtml", title: "ch1", charCount: 1000, isImageOnly: false },
          ],
          toc: [],
        },
      } as unknown as LocalBookOpenResult,
      phase: "ready",
      spineIndex: 1,
      pairedSpineIndices: [1],
      directionPref: "vertical-rl",
      isPairedNow: true,
      pageStride: 400,
      linePitch: 40,
      contentScrollWidth: 1000,
      totalPages: 3,
      currentPage: 1,
      loadReflowableChapter: async (_pos: unknown, _last: boolean, _cur: unknown, nextSpine: number) => {
        loadedSpines.push(nextSpine);
        engine["spineIndex"] = nextSpine;
        engine["pairedSpineIndices"] = [nextSpine];
      },
    });

    const anchor = {
      node: { data: "測試首行文字" } as unknown as Text,
      offset: 0,
      paragraphIndex: 3,
      level: "exact-cfi" as const,
    };
    // 1. Scroll to anchor on line 13 in paired mode (odd page index 1, phase 120):
    //    must keep phase=120 (scrollLeft = -520) AND re-pad the illustration relative to phase=120
    //    so its artwork starts cleanly at 920 = 2*400 + 120 (paddingRight = 160px) instead of splitting.
    engine["scrollToResolvedAnchor"](anchor);
    assert.equal(engine["currentPage"], 2);
    assert.equal(engine["linePhaseOffset"], 120);
    assert.equal(vpState.scrollLeft, -520);
    assert.equal(hingeState.scrollLeft, -920);
    assert.equal(hingeState.style.visibility, "visible");
    assert.equal(Number.parseFloat(illustration.style.paddingRight), 160);
    assert.equal(Number.parseFloat(illustration.style.paddingLeft), 0);

    // 2. Turning backward from page 2 (zero-based 1) in paired mode (step=2 -> nextZero=-1)
    //    resets linePhaseOffset=0, recalculates illustration padding back to phase=0 (40px -> 800),
    //    and goes to chapter start (page 1) instead of skipping to chapter 0!
    engine["captureAndScheduleSave"] = () => {};
    await engine.turnPageDelta(-1);
    assert.deepEqual(loadedSpines, []);
    assert.equal(engine["currentPage"], 1);
    assert.equal(engine["linePhaseOffset"], 0);
    assert.equal(vpState.scrollLeft, 0);
    assert.equal(Number.parseFloat(illustration.style.paddingRight), 40);
    illustrations.length = 0;

    // 3. Turning backward again from chapter start (page 1, phase 0) now advances to previous chapter (spine 0).
    await engine.turnPageDelta(-1);
    assert.deepEqual(loadedSpines, [0]);

    // 4. Repeated font-size adjustments preserve the original reflowOriginAnchor (no cumulative backward drift).
    const originAnchor = {
      paragraphIndex: 5,
      charOffset: 12,
      globalCharOffset: 120,
      firstLineSnippet: "原讀處首行文字",
      epubCfi: "epubcfi(/6/4!/4/2/1:12)",
    };
    engine["activeAnchor"] = originAnchor;
    engine["reflowOriginAnchor"] = originAnchor;
    engine["applyReflowLayout"] = () => {};
    await engine.adjustFontSize(1);
    await engine.adjustFontSize(1);
    await engine.adjustFontSize(-1);
    assert.deepEqual(engine["activeAnchor"], originAnchor);
    assert.deepEqual(engine["reflowOriginAnchor"], originAnchor);
  } finally {
    (globalThis as unknown as { document: unknown }).document = origDocument;
    ipc.saveReaderSettings = origSaveSettings;
    ipc.saveLocalPosition = origSavePos;
    engine["reflow"].cancel();
  }
});

for (const [headingWidth, centerShift, glyphWidth] of [[56, 1, 0], [0, 3, 0], [60, 0, 50]]) {
  test(`vertical reflow after folding and font changes (heading ${headingWidth}px)`, async () => {
    await checkVerticalReflow(headingWidth, centerShift, glyphWidth);
  });
}

async function checkVerticalReflow(headingWidth: number, centerShift: number, glyphWidth: number) {
  const engine = new LocalReaderEngine({ fontSize: 21, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  const stageEl = {
    clientWidth: 320, clientHeight: 740,
    getBoundingClientRect() { return { left: 0, right: this.clientWidth }; },
  };
  const viewportEl = {
    dataset: {}, scrollLeft: 0,
    style: { width: "", setProperty() {}, removeProperty() {} },
    getBoundingClientRect() { return { left: 0, right: parseFloat(this.style.width) }; },
  };
  const contentRight = () => viewportEl.getBoundingClientRect().right - viewportEl.scrollLeft;
  const paragraph = { getBoundingClientRect: () => ({ right: contentRight() - headingWidth }) };
  const link = {
    closest: () => paragraph,
    getBoundingClientRect: () => column(14),
  };
  const contentEl = {
    dataset: {}, style: { lineHeight: "", fontSize: "", setProperty() {} },
    textContent: "正文", firstChild: { nodeType: 3, data: "正文", parentElement: link },
    querySelectorAll: () => [], contains: () => true,
    get scrollWidth() { return headingWidth + 28 * parseFloat(this.style.lineHeight); },
    getBoundingClientRect: () => ({ right: contentRight() }),
  };
  function column(index: number) {
    const pitch = parseFloat(contentEl.style.lineHeight);
    const center = contentRight() - headingWidth - (index + 0.5) * pitch + centerShift;
    const half = (glyphWidth || parseFloat(contentEl.style.fontSize)) / 2;
    return { left: center - half, right: center + half };
  }
  const globals = {
    window: {}, Node: { TEXT_NODE: 3 },
    document: { createRange: () => ({
      setStart() {}, setEnd() {}, getClientRects: () => [column(14)],
    }) },
  };
  const original = Object.getOwnPropertyDescriptors(globalThis);
  try {
    Object.assign(globalThis, globals);
    Object.assign(engine, {
      phase: "ready", openResult: { format: "epub", source: {} },
      dom: { stageEl, viewportEl, contentEl, spineLineEl: { style: {} } },
      pagination: new BookPaginationModel([{ index: 0, charCount: 840, isImageOnly: false }]),
      captureAndScheduleSave: () => {},
    });
    engine["reflow"].capture({
      paragraphIndex: 0, charOffset: 0, globalCharOffset: 0,
      firstLineSnippet: "正文", epubCfi: "epubcfi(/6/2!/4/1:0)",
    });
    for (const width of [768, 320]) {
      stageEl.clientWidth = width;
      await engine["handleReflowResize"]();
      assert.equal(engine["isPairedNow"], width === 768);
      assert.equal(viewportEl.scrollLeft, -(headingWidth + 14 * 39 - Math.max(0, (glyphWidth - 39) / 2)));
    }
    for (const fontSize of [22, 21]) {
      await engine.applySyncedSettings({ fontSize, fontFamily: "serif" });
      const { left, right } = viewportEl.getBoundingClientRect();
      if (glyphWidth) {
        assert.ok(column(14).right <= right);
        continue;
      }
      assert.ok(column(13).left >= right && column(14).right <= right);
      assert.ok(column(20).left >= left && column(21).right <= left);
      assert.equal(engine["totalPages"], 4);
    }
    if (glyphWidth) return;
    await engine.turnPageDelta(1);
    assert.equal(engine["pageIndicator"], "第 4 / 4 頁 · 100%");
    for (let i = 0; i < 4; i++) await engine.turnPageDelta(-1);
    assert.equal(engine["pageIndicator"], headingWidth ? "第 1 / 5 頁 · 20%" : "第 1 / 4 頁 · 25%");
    engine["spreadPref"] = "paired";
    stageEl.clientWidth = 300;
    await engine["handleReflowResize"]();
    assert.ok(viewportEl.getBoundingClientRect().right <= stageEl.clientWidth);
  } finally {
    for (const key of Object.keys(globals) as (keyof typeof globals)[]) {
      const descriptor = original[key];
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
}

test("revisiting a measured chapter refreshes estimates for unread chapters", () => {
  const engine = new LocalReaderEngine({ fontSize: 21, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  const pagination = new BookPaginationModel([5200, 120, 5200].map((charCount, index) =>
    ({ index, charCount, isImageOnly: false })));
  Object.assign(engine, { pagination, openResult: { format: "epub" } });
  for (const [spineIndex, totalPages] of [[0, 10], [1, 1], [0, 10]]) {
    Object.assign(engine, { spineIndex, totalPages });
    engine["computePageIndicator"]();
  }
  assert.equal(pagination.pagesForItem(2), 10);
});

test("mock sync schema version toggle and upgradeSyncSchemaV2 migration round-trip", async () => {
  const targetId = "dir-mock-v2-test";
  const v1State = await ipc.setSyncSchemaVersion(1, targetId);
  assert.equal(v1State.schemaVersion, 1);
  assert.equal(v1State.needsV2Migration, true);

  const upgraded = await ipc.upgradeSyncSchemaV2({
    targetId,
    backend: "directory",
    accountId: null,
    directoryPath: null,
  });
  assert.equal(upgraded.migration.migratedFromVersion, 1);
  assert.equal(upgraded.migration.schemaVersion, 2);
  assert.ok(upgraded.migration.backupPath);
  assert.equal(upgraded.state.schemaVersion, 2);
  assert.equal(upgraded.state.needsV2Migration, false);
  assert.ok(upgraded.settings.fontSize >= 14);
});

test("image settlement remeasures only the current chapter", async () => {
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  let resets = 0;
  let layouts = 0;
  Object.assign(engine, {
    dom: {}, openResult: { format: "epub" },
    pagination: { resetMeasurements: () => resets++ },
    waitForFontsAndLayout: async () => {},
    applyReflowLayout: () => layouts++,
  });
  await engine["handleReflowResize"](true);
  assert.equal(resets, 0);
  assert.equal(layouts, 1);
  await engine["handleReflowResize"]();
  assert.equal(resets, 1);
  assert.equal(layouts, 2);
});
