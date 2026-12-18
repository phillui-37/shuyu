import type { PDFDocumentLoadingTask, PDFDocumentProxy } from "pdfjs-dist";
import { renderPdfPageThumbnail, workCoverSrc } from "../coverThumbnail.ts";
import {
  captureFirstVisibleAnchor,
  CHAPTER_IMAGES,
  findAnchorNode,
  parseEpubCfiSpineIndex,
  type AnchorCapture,
  type ResolvedAnchor,
} from "../epub-cfi.ts";
import { confirmRecovery } from "../stage3-helpers.ts";
import {
  computeSegmentedTextLayout,
  computeSpreadLayout,
  createLifecycleSaveCoordinator,
  createReflowCoordinator,
  positionSignature,
  type ViewportSegment,
} from "../stage5-lifecycle.ts";
import { ipc } from "../ipc.ts";
import { BookPaginationModel, resolvePairedImageSpread } from "../pagination.ts";
import {
  classifyPointerGesture,
  createWheelTurnController,
  resolvePageTurnAxis,
  visualSideToDelta,
  type PageTurnAxis,
  type PointerGesturePoint,
} from "./readerGestures.ts";
import { resolveEpubHref, splitHrefFragment } from "./epubLinks.ts";
import {
  computeAdjacentPrefetchIndices,
  EpubChapterCache,
} from "./chapterCache.ts";
import type {
  EpubChapterPayload,
  LocalBookOpenResult,
  PageTurnDirection,
  ReaderFontFamily,
  ReaderSettings,
  ReadingDirection,
  SourcePosition,
  SourceRecord,
  SpreadMode,
  WorkStatus,
  WorkSummary,
} from "../types";


function settleReaderLayout(): Promise<void> {
  return new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
}

function parseSvgPxLength(raw: string | null | undefined): number | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!/^\d+(?:\.\d+)?(?:px)?$/i.test(trimmed)) return null;
  const value = Number.parseFloat(trimmed);
  return Number.isFinite(value) && value > 0 ? value : null;
}

function parseSvgPxCoord(raw: string | null | undefined): number | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  if (!/^-?\d+(?:\.\d+)?(?:px)?$/i.test(trimmed)) return null;
  const value = Number.parseFloat(trimmed);
  return Number.isFinite(value) ? value : null;
}

export function normalizeSvgIllustration(root: ParentNode): void {
  if (typeof root.querySelectorAll !== "function") return;
  for (const svg of root.querySelectorAll("svg")) {
    if (!svg.getAttribute("viewBox")) {
      const img = svg.querySelector("image");
      const svgW = parseSvgPxLength(svg.getAttribute("width"));
      const svgH = parseSvgPxLength(svg.getAttribute("height"));
      if (svgW !== null && svgH !== null) {
        svg.setAttribute("viewBox", `0 0 ${svgW} ${svgH}`);
      } else if (img) {
        const imgW = parseSvgPxLength(img.getAttribute("width"));
        const imgH = parseSvgPxLength(img.getAttribute("height"));
        if (imgW !== null && imgH !== null) {
          const imgX = parseSvgPxCoord(img.getAttribute("x")) ?? 0;
          const imgY = parseSvgPxCoord(img.getAttribute("y")) ?? 0;
          svg.setAttribute("viewBox", `${imgX} ${imgY} ${imgW} ${imgH}`);
        }
      }
    }
    if (!svg.getAttribute("preserveAspectRatio")) {
      svg.setAttribute("preserveAspectRatio", "xMidYMid meet");
    }
  }
}

function imagePadding(element: Element, side: "paddingRight" | "paddingLeft"): number {
  if (element.localName !== "img" && element.localName !== "svg") return 0;
  return Number.parseFloat((element as HTMLImageElement | SVGSVGElement).style[side]) || 0;
}

function layoutChapterImages(
  content: HTMLElement,
  pageWidth: number,
  pageHeight: number,
  linePitch: number,
  isVerticalRl: boolean,
  phaseOffset = 0,
  startIndex = 0,
): boolean {
  const images = Array.from(content.querySelectorAll<HTMLImageElement | SVGSVGElement>(CHAPTER_IMAGES));
  if (!images.length) return false;
  content.style?.setProperty?.("--page-width", `${pageWidth}px`);
  content.style?.setProperty?.("--page-height", `${pageHeight}px`);
  for (let i = startIndex; i < images.length; i++) {
    images[i].style.paddingRight = "";
    images[i].style.paddingLeft = "";
  }
  // EPUBs also use small images for individual characters within a line.
  const inline = images.map((image, i) => {
    if (i < startIndex) return image.style.display === "inline";
    const { width, height } = image.getBoundingClientRect();
    return width > 0 && height > 0 && width <= linePitch && height <= linePitch;
  });
  images.forEach((image, index) => {
    if (index < startIndex) return;
    if (inline[index]) image.style.display = "inline";
    else if (image.style.display === "inline") image.style.display = "";
  });
  if (!isVerticalRl) return false;

  // Vertical pages are windows into one continuous strip shifted by phaseOffset.
  // Read the unpadded positions together, then account for space added by earlier images.
  const right = content.getBoundingClientRect().right;
  const rects = images.map((image) => image.getBoundingClientRect());
  let added = 0;
  const eps = 0.5;
  let adjusted = false;
  images.forEach((image, index) => {
    if (index < startIndex) return;
    const rect = rects[index];
    if (inline[index] || !rect.width) return;
    const start = Math.max(0, right - rect.right + added);
    const offsetInPage = (((start - phaseOffset) % pageWidth) + pageWidth) % pageWidth;
    const nearNextPage = pageWidth - offsetInPage < eps;
    const atPageStart = offsetInPage < eps || nearNextPage;
    const remaining = atPageStart ? pageWidth : pageWidth - offsetInPage;
    const before = rect.width > remaining + eps
      ? remaining
      : (nearNextPage ? pageWidth - offsetInPage : 0);
    const end = start + before + rect.width;
    const offsetInLine = (((end - phaseOffset) % linePitch) + linePitch) % linePitch;
    const after = offsetInLine < eps ? 0 : linePitch - offsetInLine;
    // Content-box padding keeps the artwork intact and cannot collapse with
    // paragraph margins. The next line starts on the active pitch grid.
    image.style.paddingRight = `${before}px`;
    image.style.paddingLeft = `${after}px`;
    added += before + after;
    adjusted = true;
  });
  return adjusted;
}

export type SpreadPref = "auto" | "single" | "paired";

export interface LocalTocItem {
  tocKey: string;
  index: number;
  title: string;
  href?: string | null;
}

export interface LocalReaderSnapshot {
  phase: "loading" | "ready" | "missing-file" | "error";
  errorMessage: string | null;
  openResult: LocalBookOpenResult | null;
  chapterLabel: string;
  pageIndicator: string;
  localPageDesc: string;
  recoveryBanner: string | null;
  directionPref: ReadingDirection;
  effectiveDirection: "vertical-rl" | "horizontal-tb";
  pageTurnPref: PageTurnDirection;
  effectivePageTurnDirection: PageTurnAxis;
  spreadPref: SpreadPref;
  isPairedNow: boolean;
  fontSize: number;
  fontFamily: ReaderFontFamily;
  pdfPage: number;
  pdfNumPages: number;
  tocItems: LocalTocItem[];
  tocCountLabel: string;
  activeTocIndex: number;
  activeTocKey: string;
  currentPosition: SourcePosition | null;
  canTurnPrev: boolean;
  canTurnNext: boolean;
  chapterRemainingPages: number;
  bookRemainingPages: number;
}

export interface LocalReaderEngineCallbacks {
  onSnapshot: (snapshot: LocalReaderSnapshot) => void;
  onWorksUpdated: (works: WorkSummary[]) => void;
  onWorkUpdated?: (work: WorkSummary) => void;
  onSettingsUpdated: (settings: ReaderSettings) => void;
  onForwardPageTurn?: (event: { pagesDelta: number; reachedBookEnd: boolean }) => void;
  isToolsDialogOpen: () => boolean;
}

export interface LocalReaderDomTargets {
  stageEl: HTMLElement;
  viewportEl: HTMLElement;
  contentEl: HTMLElement;
  spineLineEl: HTMLElement;
}

export class LocalReaderEngine {
  private callbacks: LocalReaderEngineCallbacks;
  private dom: LocalReaderDomTargets | null = null;

  private phase: LocalReaderSnapshot["phase"] = "loading";
  private errorMessage: string | null = null;
  private openResult: LocalBookOpenResult | null = null;
  private chapterLabel = "";
  private pageIndicator = "1 / 1";
  private recoveryBanner: string | null = null;

  private directionPref: ReadingDirection = "vertical-rl";
  private pageTurnPref: PageTurnDirection = "auto";
  private spreadPref: SpreadPref = "auto";
  private settings: ReaderSettings;
  private pagination: BookPaginationModel | null = null;
  private fontSize = 19;

  private spineIndex = 0;
  private pairedSpineIndices: number[] = [0];
  private sectionIndex = 0;
  private currentChapter: EpubChapterPayload | null = null;
  private activeAnchor: AnchorCapture | null = null;
  private reflowOriginAnchor: AnchorCapture | null = null;
  private activeFragment: string | null = null;
  private cachedTocSource: LocalBookOpenResult | null = null;
  private cachedTocItems: LocalTocItem[] = [];
  private cachedTocCountLabel = "0 節";
  private readonly chapterCache = new EpubChapterCache();
  private prefetchTimer: number | undefined;
  private openGeneration = 0;

  private pdfDoc: PDFDocumentProxy | null = null;
  private pdfLoadingTask: PDFDocumentLoadingTask | null = null;
  private pdfPage = 1;
  private pdfNumPages = 1;
  private pdfRatio = 0;
  private pdfSnippet = "";
  private pdfRenderToken = 0;

  private pageStride = 400;
  private lastPageH = 500;
  private linePitch = 35;
  private linePhaseOffset = 0;
  private contentScrollWidth = 0;
  private colGap = 36;
  private isPairedNow = false;
  private totalPages = 1;
  private currentPage = 1;

  private resizeObserver: ResizeObserver | null = null;
  private detachInputListeners: (() => void) | null = null;
  private readonly wheelTurns = createWheelTurnController();
  private lastStageSize = { w: 0, h: 0 };
  private readonly reflow = createReflowCoordinator<AnchorCapture>((delta) => this.applyPageTurn(delta));
  private hingeViewport: HTMLElement | null = null;
  private chapterLoadGeneration = 0;
  private pendingChapterLoad: Promise<void> | undefined;
  private pendingImageLayout = false;
  private pendingResizeAfterLoad = false;
  private readonly saves = createLifecycleSaveCoordinator(
    async (payload: {
      sourceId: string;
      position: SourcePosition;
      direction: ReadingDirection;
      pageTurnDirection: PageTurnDirection;
    }) => {
      const works = await ipc.saveLocalPosition(
        payload.sourceId,
        payload.position,
        payload.direction,
        payload.pageTurnDirection,
      );
      if (this.destroyed || this.openResult?.source.sourceId !== payload.sourceId) return;
      this.callbacks.onWorksUpdated(works);
      const source = works.flatMap((work) => work.editions.flatMap((edition) => edition.sources))
        .find((entry) => entry.sourceId === payload.sourceId);
      if (source) this.openResult = { ...this.openResult, source };
    },
    ({ sourceId, position, direction, pageTurnDirection }) => JSON.stringify({
      sourceId, position: { ...position, updatedAt: undefined }, direction, pageTurnDirection,
    }),
  );
  private saveTimer: number | undefined;
  private interactionEpoch = 0;
  private destroyed = false;

  constructor(initialSettings: ReaderSettings, callbacks: LocalReaderEngineCallbacks) {
    this.callbacks = callbacks;
    this.settings = { ...initialSettings };
    this.fontSize = this.settings.fontSize;
  }

  attachDom(targets: LocalReaderDomTargets): void {
    this.dom = targets;
    this.attachResizeObserver();
    this.attachInputListeners();
  }

  async open(source: SourceRecord, result?: LocalBookOpenResult | null, contentChanged = false): Promise<void> {
    const openGen = ++this.openGeneration;
    this.reflow.cancel();
    this.reflow.clearTurns();
    this.chapterLoadGeneration++;
    this.pendingChapterLoad = undefined;
    this.pendingImageLayout = false;
    this.pendingResizeAfterLoad = false;
    this.destroyed = false;
    this.phase = "loading";
    this.errorMessage = null;
    this.chapterLabel = source.title;
    this.emitSnapshot();

    try {
      const loaded = result ?? await ipc.openLocalBook(source.sourceId);
      const opened = contentChanged ? { ...loaded, contentChanged: true } : loaded;
      if (this.destroyed || openGen !== this.openGeneration) return;
      this.openResult = opened;
      this.chapterCache.reset(
        `${opened.source.sourceId}:${opened.currentHash ?? opened.source.fileHash ?? opened.source.url}`,
      );
      if (this.callbacks.onWorkUpdated) {
        this.callbacks.onWorkUpdated(opened.work);
      } else {
        void this.refreshWorkInState(opened.work)
          .then((works) => {
            if (!this.destroyed && openGen === this.openGeneration) {
              this.callbacks.onWorksUpdated(works);
            }
          })
          .catch(console.error);
      }

      this.directionPref =
        opened.source.directionPref || (opened.detectedDirection ? "auto" : "vertical-rl");
      this.pageTurnPref = opened.source.pageTurnDirection ?? "auto";
      this.reflowOriginAnchor = null;
      this.linePhaseOffset = 0;

      if (opened.fileMissing) {
        this.phase = "missing-file";
        this.emitSnapshot();
        return;
      }

      if (opened.contentChanged) {
        this.recoveryBanner = "偵測到此檔案內容已變更，正在比對文字錨點與原位置…";
      }

      this.phase = "ready";
      this.emitSnapshot();
      await this.initializeFormatState();
    } catch (err) {
      if (this.destroyed) return;
      this.phase = "error";
      this.errorMessage = err instanceof Error ? err.message : String(err);
      this.emitSnapshot();
    }
  }

  destroy(): void {
    this.destroyed = true;
    this.openGeneration++;
    this.reflow.cancel();
    this.reflow.clearTurns();
    this.chapterLoadGeneration++;
    this.pendingChapterLoad = undefined;
    this.pendingImageLayout = false;
    this.pendingResizeAfterLoad = false;
    this.hingeViewport?.remove();
    window.clearTimeout(this.saveTimer);
    window.clearTimeout(this.prefetchTimer);
    this.prefetchTimer = undefined;
    this.chapterCache.clear();
    this.resizeObserver?.disconnect();
    this.resizeObserver = null;
    this.detachInputListeners?.();
    this.detachInputListeners = null;
    this.wheelTurns.reset();
    window.removeEventListener("keydown", this.onKeyDown);
    void this.pdfLoadingTask?.destroy().catch(console.error);
    this.pdfLoadingTask = null;
    void this.pdfDoc?.loadingTask?.destroy().catch(console.error);
    this.pdfDoc = null;
    this.dom = null;
  }

  dismissBanner(): void {
    this.recoveryBanner = null;
    this.emitSnapshot();
  }

  enterMissingFileView(): void {
    this.phase = "missing-file";
    this.emitSnapshot();
  }

  async relinkFile(nextPath: string, preview?: LocalBookOpenResult): Promise<LocalBookOpenResult | undefined> {
    if (!this.openResult) return;
    const confirmation = preview ? confirmRecovery(preview) : {};
    const relinked = await ipc.relinkLocalSourceFile(this.openResult.source.sourceId, nextPath,
      confirmation.confirmChanged, confirmation.expectedCandidateHash, confirmation.expectedSourceRevision);
    if (this.destroyed || relinked.confirmationRequired) return relinked;
    this.openResult = relinked;
    if (relinked.fileMissing) {
      this.phase = "missing-file";
      this.emitSnapshot();
      return;
    }
    this.callbacks.onWorksUpdated(await this.refreshWorkInState(relinked.work));
    this.recoveryBanner = relinked.contentChanged
      ? "已重新連結檔案（內容雜湊與前版不同），正在嘗試定位至原讀處…"
      : "✓ 已重新連結檔案並保留原進度";
    this.phase = "ready";
    this.emitSnapshot();
    await new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
    if (this.destroyed) return;
    await this.initializeFormatState();
  }

  async turnPageByVisualButton(side: "left" | "right"): Promise<void> {
    await this.turnPage(visualSideToDelta(side, this.effectivePageTurnDirection()));
  }

  async turnPageDelta(delta: 1 | -1): Promise<void> {
    await this.turnPage(delta);
  }

  async jumpToTocIndex(idx: number): Promise<void> {
    if (!this.openResult) return;
    this.interactionEpoch++;
    this.reflowOriginAnchor = null;
    this.reflow.cancel();
    if (this.openResult.format === "txt") this.sectionIndex = idx;
    await this.loadReflowableChapter(null, false, undefined, idx);
    await this.reflow.drainTurns();
  }

  async jumpToTocItem(item: LocalTocItem): Promise<void> {
    if (!this.openResult) return;
    const fragment = item.href ? splitHrefFragment(item.href).fragment : null;
    if (this.openResult.format === "epub") {
      await this.jumpToEpubLocation(item.index, fragment);
      return;
    }
    await this.jumpToTocIndex(item.index);
  }

  async jumpToEpubLocation(spineIndex: number, fragment?: string | null): Promise<void> {
    if (!this.openResult || this.openResult.format !== "epub") return;
    this.interactionEpoch++;
    this.reflowOriginAnchor = null;
    this.reflow.cancel();
    const cleanFrag = fragment?.trim() || null;
    if (cleanFrag && this.spineIndex === spineIndex && !this.pendingChapterLoad && this.dom) {
      if (this.scrollToFragment(cleanFrag)) {
        this.activeFragment = cleanFrag;
        this.captureAndScheduleSave(true);
        this.emitSnapshot();
        await this.reflow.drainTurns();
        return;
      }
    }
    this.activeFragment = cleanFrag;
    await this.loadReflowableChapter(null, false, undefined, spineIndex, cleanFrag);
    await this.reflow.drainTurns();
  }

  async jumpToPdfPage(rawPage: number): Promise<void> {
    if (!this.openResult || this.openResult.format !== "pdf") return;
    this.interactionEpoch++;
    this.reflowOriginAnchor = null;
    this.reflow.cancel();
    const target = Math.max(1, Math.min(this.pdfNumPages, rawPage || 1));
    this.pdfPage = this.alignPdfPage(target);
    this.pdfRatio = 0;
    this.pdfSnippet = "";
    this.updateSave();
    await this.renderPdfSpread();
    this.scheduleSave();
    await this.reflow.drainTurns();
  }

  async setDirectionPref(nextDir: ReadingDirection): Promise<void> {
    await this.recomputeWithReflow(() => {
      this.directionPref = nextDir;
    });
  }

  async setPageTurnDirection(nextTurn: PageTurnDirection): Promise<void> {
    await this.recomputeWithReflow(() => {
      this.pageTurnPref = nextTurn;
    });
    this.emitSnapshot();
  }

  async setSpreadPref(nextSpread: SpreadPref): Promise<void> {
    await this.recomputeWithReflow(() => {
      this.spreadPref = nextSpread;
    });
  }

  async adjustFontSize(delta: number): Promise<void> {
    await this.recomputeWithReflow(() => {
      this.fontSize = Math.max(14, Math.min(28, this.fontSize + delta));
      this.settings.fontSize = this.fontSize;
    });
    await this.persistSettings();
    this.emitSnapshot();
  }

  async setFontFamily(nextFont: ReaderFontFamily): Promise<void> {
    await this.recomputeWithReflow(() => {
      this.settings.fontFamily = nextFont;
    });
    await this.persistSettings();
    this.emitSnapshot();
  }

  async setWorkStatus(status: WorkStatus): Promise<void> {
    if (!this.openResult) return;
    const works = await ipc.setWorkStatus(this.openResult.work.workId, status);
    this.callbacks.onWorksUpdated(works);
    const updatedWork = works.find((w) => w.workId === this.openResult?.work.workId);
    if (updatedWork && this.openResult) {
      this.openResult = { ...this.openResult, work: updatedWork };
      this.emitSnapshot();
    }
  }

  getInteractionEpoch(): number {
    return this.interactionEpoch;
  }

  async persistNow(): Promise<void> {
    if (typeof window !== "undefined") window.clearTimeout(this.saveTimer);
    while (this.pendingChapterLoad) await this.pendingChapterLoad;
    if (this.phase === "ready" && !this.destroyed && !this.reflow.settling) {
      this.updateSave();
    }
    await this.saves.flush();
  }

  async applySyncedSource(updated: SourceRecord): Promise<boolean> {
    while (this.pendingChapterLoad) await this.pendingChapterLoad;
    if (this.destroyed || !this.openResult || this.openResult.source.sourceId !== updated.sourceId) {
      return false;
    }
    this.openResult = { ...this.openResult, source: updated };
    const nextDir = updated.directionPref || this.directionPref;
    const nextTurn = updated.pageTurnDirection ?? "auto";
    const prefsChanged = nextDir !== this.directionPref || nextTurn !== this.pageTurnPref;
    const pos = updated.position;
    if (this.phase !== "ready") {
      if (prefsChanged) {
        this.directionPref = nextDir;
        this.pageTurnPref = nextTurn;
        this.emitSnapshot();
      }
      return false;
    }
    const posChanged = Boolean(pos && positionSignature(pos) !== positionSignature(this.buildCurrentSourcePosition()));
    if (!posChanged) {
      if (prefsChanged) {
        await this.recomputeWithReflow(
          () => {
            this.directionPref = nextDir;
            this.pageTurnPref = nextTurn;
          },
          { save: false },
        );
      }
      const currentPos = this.buildCurrentSourcePosition();
      if (currentPos) {
        this.saves.markSaved({
          sourceId: updated.sourceId,
          position: currentPos,
          direction: this.directionPref,
          pageTurnDirection: this.pageTurnPref,
        });
      }
      this.emitSnapshot();
      return false;
    }

    if (typeof window !== "undefined") window.clearTimeout(this.saveTimer);
    this.directionPref = nextDir;
    this.pageTurnPref = nextTurn;
    this.reflowOriginAnchor = null;
    this.reflow.cancel();
    this.activeFragment = null;

    const { format } = this.openResult;
    if (format === "epub") {
      const cfiSpine = parseEpubCfiSpineIndex(pos!.epubCfi);
      const posChapterIdx = pos!.chapterId ? Number.parseInt(pos!.chapterId, 10) : NaN;
      const totalSpine = this.openResult.epub?.spine.length ?? 1;
      const rawIdx = cfiSpine ?? (Number.isFinite(posChapterIdx) ? posChapterIdx : 0);
      const targetSpine = Math.max(0, Math.min(Math.max(0, totalSpine - 1), rawIdx));
      this.spineIndex = targetSpine;
      await this.loadReflowableChapter(pos!, false, undefined, targetSpine, null, true);
      return true;
    }

    if (format === "txt") {
      const sections = this.openResult.txt?.sections ?? [];
      let targetSec = 0;
      if (pos!.chapterId) {
        const parsedSec = Number.parseInt(pos!.chapterId, 10);
        if (Number.isFinite(parsedSec) && parsedSec >= 0 && parsedSec < sections.length) {
          targetSec = parsedSec;
        }
      }
      if (typeof pos!.charOffset === "number" && pos!.precision === "txt-offset") {
        const byOffset = sections.findIndex(
          (s) => pos!.charOffset! >= s.charStart && pos!.charOffset! <= s.charEnd,
        );
        if (byOffset >= 0) targetSec = byOffset;
      }
      this.sectionIndex = Math.max(0, targetSec);
      await this.loadReflowableChapter(pos!, false, undefined, this.sectionIndex, null, true);
      return true;
    }

    const requestedPage = pos!.pageNumber ?? 1;
    this.pdfPage = this.alignPdfPage(Math.max(1, Math.min(this.pdfNumPages, requestedPage)));
    this.pdfRatio = pos!.pageRatio ?? 0;
    this.pdfSnippet = pos!.firstLineSnippet ?? "";
    await this.renderPdfSpread();
    const syncedPos = this.buildCurrentSourcePosition();
    if (syncedPos) {
      this.saves.markSaved({
        sourceId: updated.sourceId,
        position: syncedPos,
        direction: this.directionPref,
        pageTurnDirection: this.pageTurnPref,
      });
    }
    return true;
  }

  public async applySyncedSettings(next: ReaderSettings): Promise<void> {
    if (this.destroyed) return;
    const layoutChanged =
      next.fontSize !== this.fontSize || next.fontFamily !== this.settings.fontFamily;
    if (this.phase === "ready" && this.openResult && layoutChanged) {
      await this.recomputeWithReflow(
        () => {
          this.settings = { ...this.settings, ...next };
          this.fontSize = this.settings.fontSize;
        },
        { save: false },
      );
      this.emitSnapshot();
      return;
    }
    this.settings = { ...this.settings, ...next };
    this.fontSize = this.settings.fontSize;
    this.emitSnapshot();
  }

  resize(): void {
    if (this.phase === "ready") void this.handleReflowResize().catch(console.error);
  }

  private attachResizeObserver(): void {
    this.resizeObserver?.disconnect();
    const stageEl = this.dom?.stageEl;
    if (!stageEl) return;
    this.lastStageSize = { w: stageEl.clientWidth, h: stageEl.clientHeight };
    this.resizeObserver = new ResizeObserver(() => {
      if (!this.dom || this.destroyed || this.phase !== "ready") return;
      const w = this.dom.stageEl.clientWidth;
      const h = this.dom.stageEl.clientHeight;
      if (Math.abs(w - this.lastStageSize.w) < 2 && Math.abs(h - this.lastStageSize.h) < 2) {
        return;
      }
      this.lastStageSize = { w, h };
      this.resize();
    });
    this.resizeObserver.observe(stageEl);
  }

  private attachInputListeners(): void {
    this.detachInputListeners?.();
    this.detachInputListeners = null;
    const stageEl = this.dom?.stageEl;
    if (!stageEl || typeof stageEl.addEventListener !== "function") return;

    const activePointers = new Set<number>();
    let trackedPointerId: number | null = null;
    let startPoint: PointerGesturePoint | null = null;
    let hadSelectionOnDown = false;
    let gestureCanceled = false;

    const isIgnoredTarget = (target: EventTarget | null): boolean =>
      typeof Element !== "undefined" &&
      target instanceof Element &&
      Boolean(target.closest("button, a, input, select, textarea, summary, [data-gesture-ignore]"));

    const currentSelectionNonEmpty = (): boolean =>
      Boolean(window.getSelection?.()?.toString().trim());

    const onPointerDown = (e: PointerEvent): void => {
      if (this.destroyed || this.phase !== "ready" || this.callbacks.isToolsDialogOpen()) return;
      if (e.button !== 0 && e.button !== -1) return;

      activePointers.add(e.pointerId);
      if (activePointers.size > 1) {
        gestureCanceled = true;
        trackedPointerId = null;
        startPoint = null;
        return;
      }
      if (isIgnoredTarget(e.target)) return;

      gestureCanceled = false;
      trackedPointerId = e.pointerId;
      hadSelectionOnDown = currentSelectionNonEmpty();
      startPoint = {
        x: e.clientX,
        y: e.clientY,
        time: e.timeStamp || Date.now(),
        pointerType: e.pointerType || "touch",
      };
    };

    const onPointerUp = (e: PointerEvent): void => {
      activePointers.delete(e.pointerId);
      if (gestureCanceled) {
        if (activePointers.size === 0) gestureCanceled = false;
        return;
      }
      if (trackedPointerId !== e.pointerId || !startPoint) return;
      const start = startPoint;
      trackedPointerId = null;
      startPoint = null;

      if (this.destroyed || this.phase !== "ready" || this.callbacks.isToolsDialogOpen()) return;
      const moveDist = Math.hypot(e.clientX - start.x, e.clientY - start.y);
      if (
        moveDist <= 14 &&
        this.openResult?.format === "epub" &&
        this.hingeViewport &&
        this.hingeViewport.style.visibility !== "hidden"
      ) {
        const hingeRect = this.hingeViewport.getBoundingClientRect();
        if (
          e.clientX >= hingeRect.left &&
          e.clientX <= hingeRect.right &&
          e.clientY >= hingeRect.top &&
          e.clientY <= hingeRect.bottom
        ) {
          for (const anchor of this.hingeViewport.querySelectorAll("a[href]")) {
            const rects = anchor.getClientRects();
            for (const r of rects) {
              if (e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom) {
                const rawHref = anchor.getAttribute("href");
                if (rawHref) {
                  this.activateEpubAnchor(anchor, rawHref);
                  return;
                }
              }
            }
          }
        }
      }
      const rect = stageEl.getBoundingClientRect();
      const side = classifyPointerGesture(
        start,
        {
          x: e.clientX,
          y: e.clientY,
          time: e.timeStamp || Date.now(),
          pointerType: e.pointerType || start.pointerType,
        },
        { left: rect.left, width: rect.width },
        hadSelectionOnDown || currentSelectionNonEmpty(),
      );
      if (side) {
        void this.turnPageByVisualButton(side);
      }
    };

    const onPointerCancel = (e: PointerEvent): void => {
      activePointers.delete(e.pointerId);
      if (trackedPointerId === e.pointerId) {
        trackedPointerId = null;
        startPoint = null;
      }
      if (activePointers.size === 0) gestureCanceled = false;
    };

    const onWheel = (e: WheelEvent): void => {
      if (this.destroyed || this.phase !== "ready" || this.callbacks.isToolsDialogOpen()) return;
      if (e.ctrlKey || e.metaKey) return;
      if (isIgnoredTarget(e.target)) return;
      if (Math.abs(e.deltaX) > Math.abs(e.deltaY)) {
        e.preventDefault();
      }
      const delta = this.wheelTurns.consume(
        e.deltaX,
        e.deltaY,
        e.timeStamp || Date.now(),
        this.effectivePageTurnDirection(),
        e.deltaMode,
      );
      if (delta !== null) {
        e.preventDefault();
        void this.turnPage(delta);
      }
    };

    const contentEl = this.dom?.contentEl;
    const onContentClick = (e: MouseEvent): void => {
      if (this.destroyed || this.phase !== "ready" || this.openResult?.format !== "epub") return;
      if (typeof Element === "undefined" || !(e.target instanceof Element)) return;
      const anchor = e.target.closest("a[href]");
      if (!anchor) return;
      const rawHref = anchor.getAttribute("href");
      if (!rawHref) return;
      e.preventDefault();
      this.activateEpubAnchor(anchor, rawHref);
    };

    stageEl.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("pointerup", onPointerUp);
    window.addEventListener("pointercancel", onPointerCancel);
    stageEl.addEventListener("wheel", onWheel, { passive: false });
    contentEl?.addEventListener("click", onContentClick);

    this.detachInputListeners = () => {
      stageEl.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("pointerup", onPointerUp);
      window.removeEventListener("pointercancel", onPointerCancel);
      stageEl.removeEventListener("wheel", onWheel);
      contentEl?.removeEventListener("click", onContentClick);
    };
  }

  private activateEpubAnchor(anchor: Element, rawHref: string): void {
    if (!this.openResult || this.openResult.format !== "epub") return;
    const spine = this.openResult.epub?.spine ?? [];
    const paneEl = anchor.closest<HTMLElement>("[data-chapter-href]");
    const currentHref = paneEl?.dataset.chapterHref ?? this.currentChapter?.href ?? spine[this.spineIndex]?.href ?? "";
    const resolved = resolveEpubHref(currentHref, rawHref, spine);
    if (resolved.kind === "internal" && resolved.spineIndex !== undefined) {
      void this.jumpToEpubLocation(resolved.spineIndex, resolved.fragment);
    }
  }

  private async refreshWorkInState(work: WorkSummary): Promise<WorkSummary[]> {
    const boot = await ipc.getBootstrapState();
    return boot.works.map((w) => (w.workId === work.workId ? work : w));
  }

  private async persistSettings(): Promise<void> {
    const boot = await ipc.saveReaderSettings(this.settings);
    this.callbacks.onSettingsUpdated(boot.settings);
    this.settings = { ...boot.settings };
    this.fontSize = this.settings.fontSize;
  }

  public syncSettings(next: ReaderSettings): void {
    this.settings = { ...this.settings, ...next };
    this.fontSize = this.settings.fontSize;
  }

  public async updateReaderSettings(patch: Partial<ReaderSettings>): Promise<void> {
    if (this.destroyed) return;
    this.settings = { ...this.settings, ...patch };
    await this.persistSettings();
    this.emitSnapshot();
  }

  private effectiveDirection(): "vertical-rl" | "horizontal-tb" {
    if (this.directionPref === "vertical-rl" || this.directionPref === "horizontal-tb") {
      return this.directionPref;
    }
    const chDir = this.currentChapter?.detectedDirection;
    if (chDir === "vertical-rl" || chDir === "horizontal-tb") return chDir;
    const det = this.openResult?.detectedDirection ?? this.openResult?.source.detectedDirection;
    if (det === "vertical-rl" || det === "horizontal-tb") return det;
    return "vertical-rl";
  }

  private effectivePageTurnDirection(): PageTurnAxis {
    return resolvePageTurnAxis(this.pageTurnPref, this.effectiveDirection());
  }

  private spreadLayout() {
    const segments = (window as Window & { viewport?: { segments?: readonly ViewportSegment[] } }).viewport?.segments;
    return computeSpreadLayout(this.dom?.stageEl.clientWidth ?? window.innerWidth, this.spreadPref, segments);
  }

  private computePairedState(): boolean {
    return this.spreadLayout().paired;
  }

  private applyHingeGeometry(viewportEl: HTMLElement) {
    const layout = this.spreadLayout();
    viewportEl.style.setProperty("--hinge-gap", layout.hingeGap + "px");
    viewportEl.style.setProperty("--hinge-left", layout.leftWidth + "px");
    viewportEl.style.setProperty("--hinge-right", layout.rightWidth + "px");
    viewportEl.dataset.segmented = String(layout.segmented);
    delete viewportEl.dataset.hingeSide;
    delete viewportEl.dataset.segmentedText;
    delete viewportEl.dataset.padEnd;
    viewportEl.style.removeProperty("--segment-offset");
    viewportEl.style.removeProperty("--last-page-end");
    return layout;
  }

  private async initializeFormatState(): Promise<void> {
    if (!this.openResult || this.destroyed) return;
    const { format, source } = this.openResult;
    const pos = source.position;

    if (format === "epub") {
      this.pagination = new BookPaginationModel(
        (this.openResult.epub?.spine ?? []).map((item) => ({
          index: item.index,
          charCount: item.charCount,
          isImageOnly: item.isImageOnly,
        })),
      );
      const cfiSpine = parseEpubCfiSpineIndex(pos?.epubCfi);
      const posChapterIdx = pos?.chapterId ? Number.parseInt(pos.chapterId, 10) : NaN;
      const totalSpine = this.openResult.epub?.spine.length ?? 1;
      const rawIdx = cfiSpine ?? (Number.isFinite(posChapterIdx) ? posChapterIdx : 0);
      this.spineIndex = Math.max(0, Math.min(Math.max(0, totalSpine - 1), rawIdx));
      await this.loadReflowableChapter(pos ?? null, false);
    } else if (format === "txt") {
      const sections = this.openResult.txt?.sections ?? [];
      this.pagination = new BookPaginationModel(
        sections.map((item) => ({
          index: item.index,
          charCount: item.charEnd - item.charStart,
          isImageOnly: false,
        })),
      );
      let targetSec = 0;
      if (pos?.chapterId) {
        const parsedSec = Number.parseInt(pos.chapterId, 10);
        if (Number.isFinite(parsedSec) && parsedSec >= 0 && parsedSec < sections.length) {
          targetSec = parsedSec;
        }
      }
      if (typeof pos?.charOffset === "number" && pos.precision === "txt-offset") {
        const byOffset = sections.findIndex(
          (s) => pos.charOffset! >= s.charStart && pos.charOffset! <= s.charEnd,
        );
        if (byOffset >= 0) targetSec = byOffset;
      }
      this.sectionIndex = Math.max(0, targetSec);
      await this.loadReflowableChapter(pos ?? null, false);
    } else {
      await this.initPdfReader(pos ?? null);
    }

    if (this.destroyed) return;
    this.attachResizeObserver();
    window.removeEventListener("keydown", this.onKeyDown);
    window.addEventListener("keydown", this.onKeyDown);
  }

  private loadReflowableChapter(
    initialPos: SourcePosition | null,
    jumpToLastPage: boolean,
    current: () => boolean = () => true,
    targetSpineIndex = this.spineIndex,
    targetFragment: string | null = null,
    skipSave = false,
  ): Promise<void> {
    const generation = ++this.chapterLoadGeneration;
    const load = this.applyReflowableChapter(
      initialPos,
      jumpToLastPage,
      targetSpineIndex,
      () => generation === this.chapterLoadGeneration && current(),
      targetFragment,
      skipSave,
    ).finally(() => {
      if (this.pendingChapterLoad !== load) return;
      this.pendingChapterLoad = undefined;
      if ((this.pendingResizeAfterLoad || this.pendingImageLayout) && !this.destroyed) {
        const chapterOnly = !this.pendingResizeAfterLoad;
        this.pendingImageLayout = false;
        this.pendingResizeAfterLoad = false;
        void this.handleReflowResize(chapterOnly).catch(console.error);
      }
    });
    this.pendingChapterLoad = load;
    return load;
  }

  private async applyReflowableChapter(
    initialPos: SourcePosition | null,
    jumpToLastPage: boolean,
    targetSpineIndex: number,
    current: () => boolean,
    targetFragment: string | null = null,
    skipSave = false,
  ): Promise<void> {
    if (!this.openResult || !this.dom) return;
    const { contentEl } = this.dom;

    if (this.openResult.format === "epub") {
      if (typeof window !== "undefined") {
        window.clearTimeout(this.prefetchTimer);
        this.prefetchTimer = undefined;
      }
      const sourceId = this.openResult.source.sourceId;
      const spine = this.openResult.epub?.spine ?? [];
      const pairedNow = this.computePairedState();
      const indices = resolvePairedImageSpread(spine, targetSpineIndex, pairedNow);
      const spineIndex = indices[0] ?? targetSpineIndex;

      if (indices.length === 2) {
        const cachedRight = this.chapterCache.get(indices[0]);
        const cachedLeft = this.chapterCache.get(indices[1]);
        const [rightCh, leftCh] =
          cachedRight && cachedLeft
            ? [cachedRight, cachedLeft]
            : await Promise.all([
                this.loadCachedEpubChapter(sourceId, indices[0]),
                this.loadCachedEpubChapter(sourceId, indices[1]),
              ]);
        if (!current() || this.destroyed || !this.dom) return;
        this.pairedSpineIndices = indices;
        this.spineIndex = spineIndex;
        this.currentChapter = rightCh;
        this.chapterLabel = rightCh.title || `第 ${indices[0] + 1}–${indices[1] + 1} 節`;
        const turnDir = this.effectivePageTurnDirection();
        contentEl.classList.add("epub-image-stage");
        contentEl.replaceChildren();
        const spread = document.createElement("div");
        spread.className = `epub-image-spread ${turnDir}`;
        const rightPane = document.createElement("div");
        rightPane.className = "epub-image-pane";
        rightPane.dataset.chapterHref = rightCh.href;
        rightPane.innerHTML = rightCh.html;
        normalizeSvgIllustration(rightPane);
        const leftPane = document.createElement("div");
        leftPane.className = "epub-image-pane";
        leftPane.dataset.chapterHref = leftCh.href;
        leftPane.innerHTML = leftCh.html;
        normalizeSvgIllustration(leftPane);
        spread.append(rightPane, leftPane);
        contentEl.appendChild(spread);
        this.activeFragment = targetFragment?.trim() || null;
      } else {
        const chapter =
          this.chapterCache.get(spineIndex) ??
          (await this.loadCachedEpubChapter(sourceId, spineIndex));
        if (!current() || this.destroyed || !this.dom) return;
        this.pairedSpineIndices = indices;
        this.spineIndex = spineIndex;
        this.currentChapter = chapter;
        this.chapterLabel = chapter.title || `第 ${this.spineIndex + 1} 節`;
        contentEl.classList.toggle("epub-image-stage", chapter.isImageOnly);
        contentEl.replaceChildren();
        const wrap = document.createElement("div");
        wrap.className = chapter.isImageOnly ? "epub-image-single" : "chapter-body";
        wrap.dataset.chapterHref = chapter.href;
        wrap.innerHTML = chapter.html;
        normalizeSvgIllustration(wrap);
        if (!chapter.isImageOnly) {
          for (const image of wrap.querySelectorAll("img")) {
            if (image.complete) continue;
            image.classList.add("reader-image-pending");
            const settled = () => {
              image.classList.remove("reader-image-pending");
              if (!this.destroyed && contentEl.contains(image)) void this.handleReflowResize(true).catch(console.error);
            };
            image.addEventListener("load", settled, { once: true });
            image.addEventListener("error", settled, { once: true });
          }
        }
        contentEl.appendChild(wrap);
        this.activeFragment = targetFragment?.trim() || null;
      }
    } else if (this.openResult.format === "txt") {
      this.pairedSpineIndices = [this.sectionIndex];
      const sections = this.openResult.txt?.sections ?? [];
      const sec = sections[this.sectionIndex] ?? sections[0];
      this.chapterLabel = sec?.title || this.openResult.source.title;
      if (sec) {
        contentEl.classList.remove("epub-image-stage");
        contentEl.replaceChildren();
        const h1 = document.createElement("h1");
        h1.className = "chapter-heading serif";
        h1.textContent = sec.title;
        const body = document.createElement("div");
        body.className = "chapter-body";
        for (const p of sec.paragraphs) {
          const pEl = document.createElement("p");
          pEl.dataset.paraIdx = String(p.index);
          pEl.dataset.charStart = String(p.charStart);
          pEl.textContent = p.text;
          body.appendChild(pEl);
        }
        contentEl.append(h1, body);
      }
    }

    if (!this.reflow.settling) {
      this.activeAnchor = null;
      this.reflowOriginAnchor = null;
    }
    this.linePhaseOffset = 0;
    this.applyReflowLayout();

    if (targetFragment && this.scrollToFragment(targetFragment)) {
      // Positioned on requested EPUB #fragment anchor.
    } else if (jumpToLastPage) {
      this.scrollToPageIndex(this.totalPages - 1);
    } else if (initialPos) {
      const resolved = findAnchorNode(
        contentEl,
        initialPos,
        Boolean(this.openResult.contentChanged),
      );
      if (resolved) {
        const suppressed = this.scrollToResolvedAnchor(resolved);
        const hasPendingImages = typeof contentEl.querySelector === "function"
          ? Boolean(contentEl.querySelector("img.reader-image-pending"))
          : Array.from(contentEl.querySelectorAll?.(CHAPTER_IMAGES) ?? []).some(
              (el) => el.classList?.contains?.("reader-image-pending"),
            );
        if ((suppressed || hasPendingImages) && resolved.level === "exact-cfi") {
          this.reflowOriginAnchor = {
            paragraphIndex: initialPos.paragraphIndex ?? 0,
            charOffset: initialPos.charOffset ?? 0,
            globalCharOffset: initialPos.charOffset ?? 0,
            firstLineSnippet: initialPos.firstLineSnippet ?? "",
            epubCfi: initialPos.epubCfi ?? "",
          };
        }
        if (this.openResult.contentChanged) {
          this.recoveryBanner =
            resolved.level === "exact-cfi"
              ? "檔案內容已變更，但原 CFI 與首行文字仍符合，已回到原閱讀位置。"
              : resolved.level === "snippet-match"
                ? "檔案內容已變更，已依首行文字片段重新定位至相符段落。"
                : resolved.level === "offset-match"
                  ? "檔案內容已變更，未能比對原句，已依段落／字位偏移恢復鄰近位置。"
                  : "檔案內容變動較大，已回到該章節開頭。";
        }
      } else {
        this.scrollToPageIndex(0);
      }
    } else {
      this.scrollToPageIndex(0);
    }

    if (skipSave) {
      if (this.dom && this.openResult.format !== "pdf") {
        const captured = this.reflowOriginAnchor ?? captureFirstVisibleAnchor(
          this.dom.viewportEl,
          this.dom.contentEl,
          this.effectiveDirection(),
          this.spineIndex,
          this.isPairedNow && !this.hingeViewport,
        );
        if (captured) {
          this.activeAnchor = captured;
          this.reflow.capture(captured);
        }
      }
      const syncedPos = this.buildCurrentSourcePosition();
      if (syncedPos) {
        this.saves.markSaved({
          sourceId: this.openResult.source.sourceId,
          position: syncedPos,
          direction: this.directionPref,
          pageTurnDirection: this.pageTurnPref,
        });
      }
    } else {
      this.captureAndScheduleSave(true);
    }
    this.emitSnapshot();
    this.scheduleAdjacentPrefetch();
  }

  private loadCachedEpubChapter(sourceId: string, spineIndex: number): Promise<EpubChapterPayload> {
    return this.chapterCache.load(spineIndex, (idx) => ipc.loadEpubChapter(sourceId, idx));
  }

  private scheduleAdjacentPrefetch(): void {
    if (
      this.destroyed ||
      this.openResult?.format !== "epub" ||
      typeof window === "undefined" ||
      typeof window.setTimeout !== "function"
    ) {
      return;
    }
    const sourceId = this.openResult.source.sourceId;
    const spine = this.openResult.epub?.spine ?? [];
    if (spine.length <= 1) return;
    const activeIndices = this.pairedSpineIndices.length ? [...this.pairedSpineIndices] : [this.spineIndex];
    window.clearTimeout(this.prefetchTimer);
    this.prefetchTimer = window.setTimeout(() => {
      this.prefetchTimer = undefined;
      if (this.destroyed || this.openResult?.source.sourceId !== sourceId || this.pendingChapterLoad) {
        return;
      }
      const neighbors = computeAdjacentPrefetchIndices(
        activeIndices,
        spine.length,
        (idx) => Boolean(spine[idx]?.isImageOnly),
      );
      this.chapterCache.prefetch(neighbors, (idx) => ipc.loadEpubChapter(sourceId, idx));
    }, 80);
  }

  private applyReflowLayout(): void {
    if (!this.dom) return;
    const { stageEl, viewportEl, contentEl, spineLineEl } = this.dom;
    const dir = this.effectiveDirection();
    contentEl.style.fontFamily =
      this.settings.fontFamily === "sans" ? "var(--sans)" : "var(--serif)";
    const W = Math.max(300, stageEl.clientWidth);
    const H = Math.max(260, stageEl.clientHeight);

    const layout = this.applyHingeGeometry(viewportEl);
    this.isPairedNow = layout.paired;
    this.hingeViewport?.remove();
    this.hingeViewport = null;

    if (this.openResult?.format === "epub" && this.currentChapter?.isImageOnly) {
      viewportEl.dataset.dir = dir;
      viewportEl.dataset.paired = this.pairedSpineIndices.length === 2 ? "true" : "false";
      contentEl.dataset.dir = dir;
      spineLineEl.style.display = "none";

      viewportEl.style.width = `${W}px`;
      viewportEl.style.height = `${H}px`;
      viewportEl.style.writingMode = "horizontal-tb";
      viewportEl.scrollLeft = 0;

      contentEl.style.writingMode = "horizontal-tb";
      contentEl.style.width = `${W}px`;
      contentEl.style.minWidth = "";
      contentEl.style.height = `${H}px`;
      contentEl.style.columnWidth = "auto";
      contentEl.style.columnGap = "0";
      contentEl.style.padding = "0";
      const turnRtl = this.effectivePageTurnDirection() === "rtl";
      if (layout.segmented && this.pairedSpineIndices.length !== 2) {
        viewportEl.style.width = (turnRtl ? layout.rightWidth : layout.leftWidth) + "px";
        viewportEl.dataset.hingeSide = turnRtl ? "right" : "left";
        contentEl.style.width = "100%";
      }

      const spreadEl = contentEl.querySelector(".epub-image-spread");
      if (spreadEl) {
        spreadEl.classList.toggle("rtl", turnRtl);
        spreadEl.classList.toggle("ltr", !turnRtl);
      }

      this.pageStride = W;
      this.totalPages = 1;
      this.currentPage = 1;
      for (const idx of this.pairedSpineIndices) {
        this.pagination?.recordMeasuredPages(idx, 1);
      }
      this.computePageIndicator();
      this.emitSnapshot();
      return;
    }

    const gutter = this.isPairedNow ? 36 : 0;
    const marginX = Math.max(16, Math.min(44, Math.round(W * 0.04)));
    const marginY = Math.max(14, Math.min(34, Math.round(H * 0.04)));
    const linePitch = Math.round(this.fontSize * 1.85);
    this.linePitch = linePitch;
    this.linePhaseOffset = 0;
    const rtl = dir === "vertical-rl";
    const segmentedText = layout.segmented
      ? computeSegmentedTextLayout(layout, marginX, rtl, rtl ? linePitch : 1)
      : undefined;
    const rawPageW = this.isPairedNow
      ? Math.floor((W - marginX * 2 - gutter) / 2)
      : Math.floor(W - marginX * 2);
    const pageH = Math.max(200, H - marginY * 2);
    this.lastPageH = pageH;

    viewportEl.dataset.dir = dir;
    viewportEl.dataset.paired = this.isPairedNow ? "true" : "false";
    contentEl.dataset.dir = dir;
    spineLineEl.style.display = this.isPairedNow && !layout.segmented ? "block" : "none";

    const stageRect = stageEl.getBoundingClientRect();
    const stageCenter = (stageRect.left + stageRect.right) / 2;
    if (segmentedText) {
      const { primary, secondary, columnGap, pagesPerSpread } = segmentedText;
      this.isPairedNow = pagesPerSpread === 2;
      const right = !rtl && secondary ? secondary.right : primary.right;
      viewportEl.dataset.segmentedText = "true";
      viewportEl.style.setProperty("--segment-offset", `${(primary.left + right) / 2 - stageCenter}px`);
      viewportEl.style.setProperty("--hinge-gap", `${columnGap}px`);
    }

    if (dir === "vertical-rl") {
      const linesPerPage = Math.max(1, Math.floor(rawPageW / linePitch));
      this.pageStride = segmentedText?.pageWidth ?? linesPerPage * linePitch;
      const spreadStride = this.isPairedNow && !layout.segmented ? this.pageStride * 2 : this.pageStride;

      viewportEl.style.width = `${spreadStride}px`;
      viewportEl.style.height = `${pageH}px`;
      viewportEl.style.writingMode = "vertical-rl";

      contentEl.style.writingMode = "vertical-rl";
      contentEl.style.fontSize = `${this.fontSize}px`;
      contentEl.style.lineHeight = `${linePitch}px`;
      contentEl.style.setProperty("--line-pitch", `${linePitch}px`);
      contentEl.style.height = `${pageH}px`;
      contentEl.style.width = "auto";
      contentEl.style.minWidth = "";
      contentEl.style.columnWidth = "auto";
      contentEl.style.columnGap = "0";
      contentEl.style.padding = "0";

      layoutChapterImages(contentEl, this.pageStride, pageH, linePitch, true, 0);
      const sw = Math.max(this.pageStride, contentEl.scrollWidth);
      this.contentScrollWidth = sw;
      this.totalPages = Math.max(1, Math.ceil(sw / this.pageStride));
      // Pad the final page (plus phase/paired headroom) so scrollLeft can reach any line-aligned page cleanly.
      const totalSpanPages = this.isPairedNow ? this.totalPages + 2 : this.totalPages + 1;
      contentEl.style.minWidth = `${totalSpanPages * this.pageStride}px`;
      if (segmentedText) {
        viewportEl.style.setProperty("--last-page-end", `${totalSpanPages * this.pageStride}px`);
        if (segmentedText.secondary) {
          // Keep one scroll window per segment with identical vertical line breaks.
          const pane = viewportEl.cloneNode(false) as HTMLElement;
          const { left, right } = segmentedText.secondary;
          pane.classList.add("local-hinge-page");
          pane.style.setProperty("--segment-offset", `${(left + right) / 2 - stageCenter}px`);
          pane.inert = true;
          pane.setAttribute("aria-hidden", "true");
          pane.append(contentEl.cloneNode(true));
          stageEl.append(pane);
          pane.scrollLeft = -this.pageStride;
          pane.style.visibility = this.totalPages > 1 ? "visible" : "hidden";
          this.hingeViewport = pane;
        }
      }
    } else {
      const pageW = segmentedText?.pageWidth ?? Math.max(220, rawPageW);
      this.colGap = this.isPairedNow ? segmentedText?.columnGap ?? gutter : 36;
      this.pageStride = pageW + this.colGap;

      const vpWidth = this.isPairedNow ? pageW * 2 + this.colGap : pageW;
      viewportEl.style.width = `${vpWidth}px`;
      viewportEl.style.height = `${pageH}px`;
      viewportEl.style.writingMode = "horizontal-tb";

      contentEl.style.writingMode = "horizontal-tb";
      contentEl.style.fontSize = `${this.fontSize}px`;
      contentEl.style.lineHeight = "1.85";
      contentEl.style.height = `${pageH}px`;
      contentEl.style.width = `${vpWidth}px`;
      contentEl.style.minWidth = "";
      contentEl.style.columnWidth = `${pageW}px`;
      contentEl.style.columnGap = segmentedText && this.isPairedNow ? "var(--hinge-gap)" : `${this.colGap}px`;
      contentEl.style.columnFill = "auto";
      contentEl.style.padding = "0";

      layoutChapterImages(contentEl, pageW, pageH, linePitch, false, 0);
      const sw = Math.max(vpWidth, contentEl.scrollWidth);
      this.contentScrollWidth = sw;
      this.totalPages = Math.max(1, Math.round((sw + this.colGap) / this.pageStride));
      const padPages = this.isPairedNow ? this.totalPages + 1 : this.totalPages;
      if (padPages > 1) {
        viewportEl.dataset.padEnd = "true";
        viewportEl.style.setProperty("--last-page-end", `${(padPages - 1) * this.pageStride + pageW}px`);
      }
    }

    this.computePageIndicator();
    this.emitSnapshot();
  }

  private getFragmentPageZeroBased(fragment: string): number | null {
    if (!this.dom) return null;
    const { contentEl } = this.dom;
    let target: Element | null = null;
    for (const el of contentEl.querySelectorAll("[id], a[name]")) {
      if (el.getAttribute("id") === fragment || el.getAttribute("name") === fragment) {
        target = el;
        break;
      }
    }
    if (!target) return null;
    if (target.localName !== "img" && target.localName !== "svg" && (target.localName === "figure" || !target.textContent?.trim())) {
      target = target.querySelector("img, svg") ?? target;
    }
    return this.elementPage(target);
  }

  private elementPage(target: Element): number {
    const contentEl = this.dom!.contentEl;
    const targetRect = target.getBoundingClientRect();
    const contentRect = contentEl.getBoundingClientRect();
    const dir = this.effectiveDirection();
    if (dir === "vertical-rl") {
      const distFromRight = Math.max(0, contentRect.right - targetRect.right + imagePadding(target, "paddingRight"));
      // A negative index points into the chapter start hidden by the active line offset.
      return Math.floor((distFromRight - this.linePhaseOffset + 0.5) / this.pageStride);
    }
    const distFromLeft = Math.max(0, targetRect.left - contentRect.left);
    return Math.max(0, Math.floor(distFromLeft / this.pageStride));
  }

  private scrollToFragment(fragment: string): boolean {
    const pageIdx = this.getFragmentPageZeroBased(fragment);
    if (pageIdx === null) return false;
    this.scrollToPageIndex(pageIdx);
    return true;
  }

  private refreshVerticalScrollMetrics(): void {
    if (!this.dom) return;
    const { contentEl, viewportEl } = this.dom;
    // Clear trailing scroll headroom before measuring scrollWidth so old headroom is never counted as pages.
    if (contentEl.style) contentEl.style.minWidth = "";
    viewportEl.style?.removeProperty?.("--last-page-end");
    const measured = contentEl.scrollWidth;
    const sw = Number.isFinite(measured) && measured > 0
      ? Math.max(this.pageStride, measured)
      : this.contentScrollWidth;
    if (sw > 0) {
      this.contentScrollWidth = sw;
      this.totalPages = Math.max(
        1,
        Math.ceil(Math.max(this.pageStride, sw - this.linePhaseOffset) / this.pageStride),
      );
      if (this.pagination && this.openResult) {
        this.pagination.recordMeasuredPages(
          this.openResult.format === "txt" ? this.sectionIndex : this.spineIndex,
          this.totalPages,
        );
      }
      const minSpanWidth = `${(this.isPairedNow ? this.totalPages + 2 : this.totalPages + 1) * this.pageStride}px`;
      if (contentEl.style) contentEl.style.minWidth = minSpanWidth;
      if (this.hingeViewport) {
        viewportEl.style?.setProperty?.("--last-page-end", minSpanWidth);
        const hingeContent = this.hingeViewport.firstElementChild as HTMLElement | null;
        if (hingeContent) {
          if (hingeContent.style && contentEl.style) hingeContent.style.minWidth = minSpanWidth;
          const srcImgs = contentEl.querySelectorAll<HTMLImageElement | SVGSVGElement>(CHAPTER_IMAGES);
          const dstImgs = hingeContent.querySelectorAll<HTMLImageElement | SVGSVGElement>(CHAPTER_IMAGES);
          srcImgs.forEach((src, i) => {
            const dst = dstImgs[i];
            if (!dst) return;
            dst.style.display = src.style.display;
            dst.style.paddingRight = src.style.paddingRight;
            dst.style.paddingLeft = src.style.paddingLeft;
          });
        }
      }
    }
  }

  private syncVerticalImagePhase(startIndex = 0): boolean {
    if (!this.dom || this.effectiveDirection() !== "vertical-rl") return false;
    const { contentEl } = this.dom;
    const adjusted = layoutChapterImages(
      contentEl,
      this.pageStride,
      this.lastPageH,
      this.linePitch,
      true,
      this.linePhaseOffset,
      startIndex,
    );
    if (!adjusted) return false;
    this.refreshVerticalScrollMetrics();
    return true;
  }

  private scrollToResolvedAnchor(resolved: ResolvedAnchor): boolean {
    if (!this.dom) return false;
    if ("image" in resolved) {
      if (this.linePhaseOffset > 0) {
        this.linePhaseOffset = 0;
        if (!this.syncVerticalImagePhase() && this.contentScrollWidth > 0 && this.effectiveDirection() === "vertical-rl") {
          this.totalPages = Math.max(1, Math.ceil(this.contentScrollWidth / this.pageStride));
        }
      }
      this.scrollToPageIndex(this.elementPage(resolved.image));
      return false;
    }
    const { contentEl } = this.dom;
    const range = document.createRange();
    const off = Math.max(0, Math.min(resolved.node.data.length - 1, resolved.offset));
    range.setStart(resolved.node, off);
    range.setEnd(resolved.node, Math.min(resolved.node.data.length, off + 1));
    const charRect = range.getClientRects()[0] || range.getBoundingClientRect();
    const contentRect = contentEl.getBoundingClientRect();
    const dir = this.effectiveDirection();

    if (dir === "vertical-rl") {
      const pitch = Math.max(1, this.linePitch);
      const charCenterFromRight = Math.max(
        0,
        contentRect.right - (charRect.left + charRect.right) / 2,
      );
      // Headings and illustrations can shift columns off the chapter grid. Use the
      // enclosing block, since an inline link's bounds only describe its glyphs.
      const block = resolved.node.parentElement?.closest("p, div, li, blockquote, pre, h1, h2, h3, h4, h5, h6");
      const origin = block ? contentRect.right - block.getBoundingClientRect().right : 0;
      const measuredStart = charCenterFromRight - pitch / 2;
      const gridStart = origin + Math.round((measuredStart - origin) / pitch) * pitch;
      const glyphStart = contentRect.right - charRect.right;
      const glyphEnd = contentRect.right - charRect.left;
      const fitsColumn = gridStart <= glyphStart && glyphEnd <= gridStart + pitch;
      const exactOffsetFromRight = Math.max(
        0,
        Math.min(glyphStart, Math.round(fitsColumn ? gridStart : measuredStart)),
      );
      const rawPage = Math.max(0, Math.floor(exactOffsetFromRight / this.pageStride));
      const phase = Math.max(
        0,
        Math.min(this.pageStride - 1, exactOffsetFromRight - rawPage * this.pageStride),
      );
      this.linePhaseOffset = phase;
      let targetPage = rawPage;
      if (phase > 0 && this.syncVerticalImagePhase()) {
        // Re-measure the anchor in case an earlier illustration shifted under the new phase.
        const measureAnchorCenter = () => {
          const r = range.getClientRects()[0] || range.getBoundingClientRect();
          const cr = contentEl.getBoundingClientRect();
          return {
            contentRight: cr.right,
            center: Math.max(0, cr.right - (r.left + r.right) / 2),
          };
        };
        let measured = measureAnchorCenter();
        const shift = measured.center - charCenterFromRight;
        const newOffset = exactOffsetFromRight + shift;
        const residual = (((newOffset - phase) % this.pageStride) + this.pageStride) % this.pageStride;
        if (residual >= 0.5 && this.pageStride - residual >= 0.5) {
          const images = Array.from(contentEl.querySelectorAll<HTMLImageElement | SVGSVGElement>(CHAPTER_IMAGES));
          let lastEarlierIdx = -1;
          for (let i = 0; i < images.length; i++) {
            const img = images[i];
            if (img.style.display === "inline") continue;
            const r = img.getBoundingClientRect();
            if (!r.width) continue;
            const imgStart = measured.contentRight - r.right + imagePadding(img, "paddingRight");
            if (imgStart < newOffset) lastEarlierIdx = i;
          }
          if (lastEarlierIdx >= 0) {
            const earlier = images[lastEarlierIdx];
            const prevAfter = imagePadding(earlier, "paddingLeft");
            earlier.style.paddingLeft = `${prevAfter + (this.pageStride - residual)}px`;
            layoutChapterImages(
              contentEl,
              this.pageStride,
              this.lastPageH,
              this.linePitch,
              true,
              this.linePhaseOffset,
              lastEarlierIdx + 1,
            );
            this.refreshVerticalScrollMetrics();
            measured = measureAnchorCenter();
          }
        }
        targetPage = Math.max(0, Math.floor((measured.center - phase + 0.5) / this.pageStride));
      }
      if (this.contentScrollWidth > 0) {
        this.totalPages = Math.max(
          targetPage + 1,
          Math.ceil(
            Math.max(this.pageStride, this.contentScrollWidth - this.linePhaseOffset) / this.pageStride,
          ),
        );
      }
      this.scrollToPageIndex(targetPage);
      return false;
    } else {
      this.linePhaseOffset = 0;
      const distFromLeft = Math.max(0, charRect.left - contentRect.left);
      const rawPage = Math.max(0, Math.floor(distFromLeft / this.pageStride));
      this.scrollToPageIndex(rawPage);
      return false;
    }
  }

  private scrollToPageIndex(pageIdxZeroBased: number): void {
    if (!this.dom) return;
    const { viewportEl, contentEl } = this.dom;
    if (pageIdxZeroBased < 0 && this.linePhaseOffset > 0) {
      this.linePhaseOffset = 0;
      if (!this.syncVerticalImagePhase() && this.contentScrollWidth > 0) {
        this.totalPages = Math.max(1, Math.ceil(this.contentScrollWidth / this.pageStride));
      }
    }
    const clampedPage = Math.max(0, Math.min(this.totalPages - 1, pageIdxZeroBased));
    const alignedPage = clampedPage;
    const dir = this.effectiveDirection();
    const vpRect = viewportEl.getBoundingClientRect();
    const contentRect = contentEl.getBoundingClientRect();

    if (dir === "vertical-rl") {
      const targetOffsetFromRight = alignedPage * this.pageStride + this.linePhaseOffset;
      const desiredContentRight = vpRect.right + targetOffsetFromRight;
      const delta = contentRect.right - desiredContentRight;
      viewportEl.scrollLeft += delta;
    } else {
      const targetOffsetFromLeft = alignedPage * this.pageStride;
      const desiredContentLeft = vpRect.left - targetOffsetFromLeft;
      const delta = desiredContentLeft - contentRect.left;
      viewportEl.scrollLeft -= delta;
    }

    if (this.hingeViewport) {
      this.hingeViewport.style.visibility = alignedPage + 1 < this.totalPages ? "visible" : "hidden";
      this.hingeViewport.scrollLeft =
        dir === "vertical-rl"
          ? -((alignedPage + 1) * this.pageStride + this.linePhaseOffset)
          : (alignedPage + 1) * this.pageStride;
    }
    this.currentPage = alignedPage + 1;
    this.computePageIndicator();
    this.emitSnapshot();
  }

  private computePageIndicator(): void {
    if (!this.openResult) return;
    if (this.openResult.format === "pdf") {
      const rightPage =
        this.isPairedNow && this.pdfPage + 1 <= this.pdfNumPages
          ? `${this.pdfPage}–${this.pdfPage + 1}`
          : `${this.pdfPage}`;
      this.pageIndicator = `第 ${rightPage} / ${this.pdfNumPages} 頁`;
      return;
    }
    const pageLabel =
      this.isPairedNow && this.currentPage + 1 <= this.totalPages
        ? `${this.currentPage}–${this.currentPage + 1}`
        : `${this.currentPage}`;
    const itemIndex = this.openResult.format === "txt" ? this.sectionIndex : this.spineIndex;
    // Restoring or clearing a vertical offset can change the last page after layout.
    this.pagination?.recordMeasuredPages(itemIndex, this.totalPages);
    const spanPages =
      this.openResult.format === "epub" && this.currentChapter?.isImageOnly
        ? this.pairedSpineIndices.length
        : this.isPairedNow && this.currentPage < this.totalPages
          ? 2
          : 1;
    const range = this.pagination?.getBookPageRange(itemIndex, this.currentPage, spanPages);
    this.pageIndicator = range
      ? `第 ${range.bookStartPage}${range.bookEndPage !== range.bookStartPage ? `–${range.bookEndPage}` : ""} / ${range.bookTotalPages} 頁 · ${range.percent}%`
      : `${pageLabel} / ${this.totalPages}`;
  }

  private async turnPage(deltaSpreads: 1 | -1): Promise<void> {
    if (!this.openResult || this.destroyed) return;
    this.interactionEpoch++;
    await this.reflow.turn(deltaSpreads);
  }

  private async applyPageTurn(deltaSpreads: 1 | -1): Promise<void> {
    if (!this.openResult || this.destroyed) return;
    if (this.openResult.format === "pdf") {
      const prevPage = this.pdfPage;
      const step = this.isPairedNow ? 2 : 1;
      const next = Math.max(1, Math.min(this.pdfNumPages, this.pdfPage + deltaSpreads * step));
      if (next !== this.pdfPage) {
        this.pdfPage = this.alignPdfPage(next);
        this.pdfRatio = 0;
        this.pdfSnippet = "";
        this.updateSave();
        await this.renderPdfSpread();
        this.scheduleSave();
        if (deltaSpreads === 1 && this.pdfPage > prevPage) {
          this.callbacks.onForwardPageTurn?.({
            pagesDelta: Math.max(1, this.pdfPage - prevPage),
            reachedBookEnd: !this.computeCanTurnNext(),
          });
        }
      }
      return;
    }

    const curZero = Math.max(0, Math.min(this.totalPages - 1, this.currentPage - 1));
    const stepPages = this.isPairedNow ? 2 : 1;
    const nextZero = curZero + deltaSpreads * stepPages;
    this.reflowOriginAnchor = null;
    this.activeFragment = null;

    if (nextZero >= this.totalPages) {
      const pagesDelta = Math.max(1, this.totalPages - curZero);
      let advanced = false;
      if (this.openResult.format === "epub") {
        const totalSpine = this.openResult.epub?.spine.length ?? 1;
        const lastIdx =
          this.pairedSpineIndices[this.pairedSpineIndices.length - 1] ?? this.spineIndex;
        if (lastIdx + 1 < totalSpine) {
          await this.loadReflowableChapter(null, false, undefined, lastIdx + 1);
          advanced = true;
        }
      } else if (this.openResult.format === "txt") {
        const totalSecs = this.openResult.txt?.sections.length ?? 1;
        if (this.sectionIndex + 1 < totalSecs) {
          this.sectionIndex += 1;
          await this.loadReflowableChapter(null, false);
          advanced = true;
        }
      }
      if (advanced && deltaSpreads === 1 && !this.destroyed) {
        this.callbacks.onForwardPageTurn?.({
          pagesDelta,
          reachedBookEnd: !this.computeCanTurnNext(),
        });
      }
      return;
    }

    if (nextZero < 0) {
      if (curZero > 0 || this.linePhaseOffset > 0) {
        this.scrollToPageIndex(nextZero);
        this.captureAndScheduleSave(false);
        return;
      }
      if (this.openResult.format === "epub") {
        const firstIdx = this.pairedSpineIndices[0] ?? this.spineIndex;
        if (firstIdx > 0) {
          await this.loadReflowableChapter(null, true, undefined, firstIdx - 1);
          return;
        }
      }
      if (this.openResult.format === "txt" && this.sectionIndex > 0) {
        this.sectionIndex -= 1;
        await this.loadReflowableChapter(null, true);
      } else {
        this.scrollToPageIndex(0);
        this.captureAndScheduleSave(false);
      }
      return;
    }

    this.scrollToPageIndex(nextZero);
    this.captureAndScheduleSave(false);
    if (deltaSpreads === 1 && nextZero > curZero) {
      this.callbacks.onForwardPageTurn?.({
        pagesDelta: Math.max(1, nextZero - curZero),
        reachedBookEnd: !this.computeCanTurnNext(),
      });
    }
  }

  private async waitForFontsAndLayout(): Promise<void> {
    if (typeof document !== "undefined" && document.fonts?.ready) {
      await document.fonts.ready;
    }
    if (typeof requestAnimationFrame === "function") {
      await settleReaderLayout();
    }
  }

  private async handleReflowResize(chapterOnly = false): Promise<void> {
    if (!this.openResult || !this.dom || this.destroyed) return;
    if (this.pendingChapterLoad) {
      if (chapterOnly) this.pendingImageLayout = true;
      else this.pendingResizeAfterLoad = true;
      return;
    }
    if (!chapterOnly && this.openResult.format !== "pdf" && !this.currentChapter?.isImageOnly) {
      this.pagination?.resetMeasurements();
    }
    await this.reflow.reflow(async (current) => {
      await this.waitForFontsAndLayout();
      if (!current() || !this.dom || this.destroyed) return;
      if (this.openResult?.format === "pdf") {
        await this.renderPdfSpread(current);
      } else if (this.currentChapter?.isImageOnly) {
        const next = resolvePairedImageSpread(this.openResult?.epub?.spine ?? [], this.spineIndex, this.computePairedState());
        if (next.join(",") !== this.pairedSpineIndices.join(",")) await this.loadReflowableChapter(null, false, current);
        else this.applyReflowLayout();
      } else {
        this.applyReflowLayout();
        await this.waitForFontsAndLayout();
      }
    }, (anchor) => {
      if (!this.dom || this.openResult?.format === "pdf" || this.currentChapter?.isImageOnly) return;
      const targetAnchor = this.reflowOriginAnchor ?? anchor;
      this.reflowOriginAnchor = targetAnchor;
      const resolved = findAnchorNode(this.dom.contentEl, this.anchorToTempPosition(targetAnchor), false);
      if (resolved) this.scrollToResolvedAnchor(resolved);
    });
  }

  private anchorToTempPosition(anchor: AnchorCapture): SourcePosition {
    const isTxt = this.openResult?.format === "txt";
    return {
      chapterId: String(isTxt ? this.sectionIndex : this.spineIndex),
      chapterTitle: null,
      url: this.openResult?.source.url ?? null,
      paragraphIndex: anchor.paragraphIndex,
      charOffset: isTxt ? anchor.globalCharOffset : anchor.charOffset,
      firstLineSnippet: anchor.firstLineSnippet,
      epubCfi: isTxt ? null : anchor.epubCfi,
      precision: isTxt ? "txt-offset" : "epub-cfi",
      direction: this.effectiveDirection(),
      spreadMode: this.isPairedNow ? "paired" : "single",
      updatedAt: new Date().toISOString(),
    };
  }

  private captureAndScheduleSave(immediate: boolean): void {
    if (!this.dom || !this.openResult || this.reflow.settling) return;
    if (this.openResult.format === "pdf") {
      if (immediate) {
        this.updateSave();
        void this.persistCurrentPosition();
      }
      else this.scheduleSave();
      return;
    }
    const captured = this.reflowOriginAnchor ?? captureFirstVisibleAnchor(
      this.dom.viewportEl,
      this.dom.contentEl,
      this.effectiveDirection(),
      this.spineIndex,
      this.isPairedNow && !this.hingeViewport,
    );
    if (captured) {
      this.activeAnchor = captured;
      this.reflow.capture(captured);
      this.emitSnapshot();
    }
    if (immediate) {
      this.updateSave();
      void this.persistCurrentPosition();
    } else {
      this.scheduleSave();
    }
  }

  private scheduleSave(): void {
    this.updateSave();
    window.clearTimeout(this.saveTimer);
    this.saveTimer = window.setTimeout(() => {
      void this.persistCurrentPosition();
    }, 320);
  }

  private buildCurrentSourcePosition(): SourcePosition | null {
    if (!this.openResult) return null;
    const nowIso = new Date().toISOString();
    const dir = this.effectiveDirection();
    const spreadMode: SpreadMode = this.isPairedNow ? "paired" : "single";
    const contentHash = this.openResult.currentHash ?? this.openResult.source.fileHash ?? null;

    if (this.openResult.format === "pdf") {
      return {
        chapterId: String(this.pdfPage),
        chapterTitle: `第 ${this.pdfPage} 頁`,
        url: this.openResult.source.url,
        firstLineSnippet: this.pdfSnippet || null,
        pageNumber: this.pdfPage,
        pageRatio: this.pdfRatio,
        contentHash,
        precision: "pdf-page",
        direction: dir,
        spreadMode,
        updatedAt: nowIso,
      };
    }

    const isTxt = this.openResult.format === "txt";
    const anchor = this.activeAnchor;
    return {
      chapterId: String(isTxt ? this.sectionIndex : this.spineIndex),
      chapterTitle: isTxt
        ? this.openResult.txt?.sections[this.sectionIndex]?.title ?? null
        : this.currentChapter?.title ?? null,
      url: this.openResult.source.url,
      paragraphIndex: anchor?.paragraphIndex ?? 0,
      charOffset: isTxt ? (anchor?.globalCharOffset ?? 0) : (anchor?.charOffset ?? 0),
      firstLineSnippet: anchor?.firstLineSnippet ?? null,
      epubCfi: isTxt ? null : (anchor?.epubCfi ?? null),
      contentHash,
      precision: isTxt ? "txt-offset" : "epub-cfi",
      direction: dir,
      spreadMode,
      updatedAt: nowIso,
    };
  }

  private updateSave(): void {
    if (!this.openResult || this.destroyed || this.reflow.settling) return;
    const position = this.buildCurrentSourcePosition();
    if (position) {
      this.saves.update({
        sourceId: this.openResult.source.sourceId,
        position,
        direction: this.directionPref,
        pageTurnDirection: this.pageTurnPref,
      });
    }
  }

  private async persistCurrentPosition(): Promise<void> {
    await this.saves.flush().catch(console.error);
  }

  // -----------------------------------------------------------------------------------------------
  // PDF Renderer (pdfjs-dist)
  // -----------------------------------------------------------------------------------------------

  private async initPdfReader(savedPos: SourcePosition | null): Promise<void> {
    if (!this.openResult) return;
    this.chapterLabel = this.openResult.source.title;

    const bytes = await ipc.readLocalBookBytes(this.openResult.source.sourceId);
    if (this.destroyed) return;

    if (bytes.byteLength === 0) {
      this.pdfNumPages = this.openResult.pdfPageCount ?? 1;
      this.pdfPage = Math.max(1, Math.min(this.pdfNumPages, savedPos?.pageNumber ?? 1));
      this.pdfRatio = savedPos?.pageRatio ?? 0;
      await this.renderPdfSpread();
      return;
    }

    const [pdfjs, worker] = await Promise.all([
      import("pdfjs-dist"), import("pdfjs-dist/build/pdf.worker.min.mjs?url"),
    ]);
    if (this.destroyed) return;
    pdfjs.GlobalWorkerOptions.workerSrc = worker.default;
    const loadingTask = pdfjs.getDocument({ data: new Uint8Array(bytes) });
    const doc = await this.loadPdfDocument(loadingTask);
    if (!doc || this.destroyed) return;

    this.pdfNumPages = Math.max(1, doc.numPages);
    const requestedPage = savedPos?.pageNumber ?? 1;
    if (this.openResult.contentChanged && requestedPage > this.pdfNumPages) {
      this.recoveryBanner = `檔案頁數變更（原第 ${requestedPage} 頁，現共 ${this.pdfNumPages} 頁），已移至最後一頁。`;
    }
    this.pdfPage = Math.max(1, Math.min(this.pdfNumPages, requestedPage));
    this.pdfRatio = savedPos?.pageRatio ?? 0;

    await this.renderPdfSpread();
    if (this.destroyed) return;
    void this.ensurePdfCoverThumbnail();
    this.scheduleSave();
  }

  private async loadPdfDocument(loadingTask: PDFDocumentLoadingTask): Promise<PDFDocumentProxy | null> {
    this.pdfLoadingTask = loadingTask;
    const doc = await loadingTask.promise;
    if (this.destroyed) {
      void doc.loadingTask.destroy().catch(console.error);
      return null;
    }
    this.pdfLoadingTask = null;
    this.pdfDoc = doc;
    return doc;
  }

  private async ensurePdfCoverThumbnail(): Promise<void> {
    if (!this.pdfDoc || !this.openResult || workCoverSrc(this.openResult.work) || this.destroyed) {
      return;
    }
    try {
      const dataUrl = await renderPdfPageThumbnail(this.pdfDoc);
      if (this.destroyed || !this.openResult || !dataUrl) return;
      const works = await ipc.saveWorkCover(this.openResult.work.workId, dataUrl);
      const updatedWork = works.find((item) => item.workId === this.openResult?.work.workId);
      this.openResult = {
        ...this.openResult,
        work: updatedWork ?? { ...this.openResult.work, coverDataUrl: dataUrl },
      };
      this.callbacks.onWorksUpdated(works);
    } catch {
      // Best-effort thumbnail generation; never interrupt PDF reading.
    }
  }

  private alignPdfPage(page: number): number {
    return this.isPairedNow ? page - ((page - 1) % 2) : page;
  }

  private async renderPdfSpread(current: () => boolean = () => true): Promise<void> {
    if (!this.dom) return;
    const { stageEl, viewportEl, contentEl, spineLineEl } = this.dom;
    const token = ++this.pdfRenderToken;
    const W = Math.max(300, stageEl.clientWidth);
    const H = Math.max(260, stageEl.clientHeight);
    const layout = this.applyHingeGeometry(viewportEl);
    this.isPairedNow = layout.paired;
    this.pdfPage = this.alignPdfPage(this.pdfPage);

    const dir = this.effectiveDirection();
    const pagesToShow =
      this.isPairedNow && this.pdfPage + 1 <= this.pdfNumPages
        ? [this.pdfPage, this.pdfPage + 1]
        : [this.pdfPage];

    const rtl = this.effectivePageTurnDirection() === "rtl";
    const segmentWidth = rtl ? layout.rightWidth : layout.leftWidth;
    viewportEl.style.width = W + "px";
    if (layout.segmented && pagesToShow.length === 1) {
      viewportEl.style.width = segmentWidth + "px";
      viewportEl.dataset.hingeSide = rtl ? "right" : "left";
    }
    viewportEl.style.height = H + "px";
    viewportEl.style.writingMode = "horizontal-tb";
    viewportEl.dataset.dir = dir;
    viewportEl.dataset.paired = pagesToShow.length > 1 ? "true" : "false";

    contentEl.style.writingMode = "horizontal-tb";
    contentEl.style.width = "100%";
    contentEl.style.minWidth = "";
    contentEl.style.height = "100%";
    contentEl.style.columnWidth = "auto";
    contentEl.replaceChildren();
    spineLineEl.style.display = "none";

    const spreadRow = document.createElement("div");
    spreadRow.className = `pdf-spread ${rtl ? "rtl" : "ltr"}`;
    contentEl.appendChild(spreadRow);

    if (!this.pdfDoc) {
      for (const pNum of pagesToShow) {
        const box = document.createElement("div");
        box.className = "panel pdf-mock-page";
        const h3 = document.createElement("h3");
        h3.className = "serif";
        h3.textContent = `PDF 預覽第 ${pNum} 頁`;
        const p = document.createElement("p");
        p.className = "meta";
        p.textContent = "（正式版 Tauri 視窗內由離線 PDF.js 渲染實際頁面）";
        box.append(h3, p);
        spreadRow.appendChild(box);
      }
      this.computePageIndicator();
      this.emitSnapshot();
      return;
    }

    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const paired = pagesToShow.length === 2;
    const slotW = layout.segmented
      ? Math.max(1, (paired ? Math.min(layout.leftWidth, layout.rightWidth) : segmentWidth) - 24)
      : Math.max(180, (W - 48 - (paired ? 20 : 0)) / pagesToShow.length);
    const slotH = Math.max(200, H - 24);

    const isCurrent = () => current() && token === this.pdfRenderToken && !this.destroyed;
    for (let i = 0; i < pagesToShow.length; i++) {
      const pNum = pagesToShow[i];
      const page = await this.pdfDoc.getPage(pNum);
      if (!isCurrent()) return;

      const baseVp = page.getViewport({ scale: 1 });
      const scale = Math.min(slotW / baseVp.width, slotH / baseVp.height);
      const vp = page.getViewport({ scale });

      const canvas = document.createElement("canvas");
      canvas.className = "pdf-page-canvas";
      canvas.width = Math.floor(vp.width * dpr);
      canvas.height = Math.floor(vp.height * dpr);
      canvas.style.width = `${Math.floor(vp.width)}px`;
      canvas.style.height = `${Math.floor(vp.height)}px`;

      const ctx2d = canvas.getContext("2d");
      if (ctx2d) {
        await page.render({
          canvasContext: ctx2d,
          canvas,
          viewport: vp,
          transform: dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined,
        }).promise;
      }

      if (i === 0) {
        try {
          const textContent = await page.getTextContent();
          if (!isCurrent()) return;
          const joined = textContent.items
            .map((it) => ("str" in it ? it.str : ""))
            .join("")
            .replace(/\s+/g, " ")
            .trim();
          this.pdfSnippet = Array.from(joined).slice(0, 24).join("");
        } catch {
          if (!isCurrent()) return;
          this.pdfSnippet = "";
        }
      }
      if (!isCurrent()) return;
      spreadRow.appendChild(canvas);
    }

    this.computePageIndicator();
    this.emitSnapshot();
  }

  private onKeyDown = (e: KeyboardEvent): void => {
    if (this.callbacks.isToolsDialogOpen()) return;
    if (
      e.target instanceof HTMLInputElement ||
      e.target instanceof HTMLTextAreaElement ||
      e.target instanceof HTMLSelectElement
    ) {
      return;
    }
    const turnDir = this.effectivePageTurnDirection();
    if (e.key === "ArrowLeft") {
      e.preventDefault();
      void this.turnPage(visualSideToDelta("left", turnDir));
    } else if (e.key === "ArrowRight") {
      e.preventDefault();
      void this.turnPage(visualSideToDelta("right", turnDir));
    } else if (e.key === "PageDown" || e.key === " ") {
      e.preventDefault();
      void this.turnPage(1);
    } else if (e.key === "PageUp") {
      e.preventDefault();
      void this.turnPage(-1);
    }
  };

  private async recomputeWithReflow(
    mutate: () => void,
    options: { save?: boolean } = {},
  ): Promise<void> {
    if (!this.openResult) return;
    const shouldSave = options.save !== false;
    const resizePending = this.reflow.settling;
    this.reflow.cancel();
    if (this.openResult.format === "pdf") {
      mutate();
      await this.renderPdfSpread();
      if (shouldSave) {
        this.updateSave();
        await this.persistCurrentPosition();
      }
      await this.reflow.drainTurns();
      return;
    }

    if (!this.reflowOriginAnchor) {
      this.reflowOriginAnchor =
        this.dom && !this.currentChapter?.isImageOnly && !resizePending
          ? captureFirstVisibleAnchor(
              this.dom.viewportEl,
              this.dom.contentEl,
              this.effectiveDirection(),
              this.spineIndex,
              this.isPairedNow && !this.hingeViewport,
            ) ?? this.activeAnchor
          : this.activeAnchor;
    }
    const preAnchor = this.reflowOriginAnchor;

    mutate();

    if (this.openResult.format === "epub" && this.currentChapter?.isImageOnly) {
      const nextPaired = this.computePairedState();
      const nextIndices = resolvePairedImageSpread(
        this.openResult.epub?.spine ?? [],
        this.spineIndex,
        nextPaired,
      );
      if (nextIndices.join(",") !== this.pairedSpineIndices.join(",")) {
        await this.loadReflowableChapter(null, false, undefined, this.spineIndex, null, !shouldSave);
        await this.reflow.drainTurns();
        return;
      }
      this.applyReflowLayout();
      if (shouldSave) this.captureAndScheduleSave(true);
      await this.reflow.drainTurns();
      return;
    }

    if (preAnchor) {
      this.reflow.capture(preAnchor);
    }

    await this.reflow.reflow(
      async (current) => {
        this.pagination?.resetMeasurements();
        this.applyReflowLayout();
        await this.waitForFontsAndLayout();
        if (!current() || !this.dom || this.destroyed) return;
        this.pagination?.resetMeasurements();
        this.applyReflowLayout();
      },
      (anchor) => {
        const targetAnchor = preAnchor ?? anchor;
        if (targetAnchor && this.dom) {
          const resolved = findAnchorNode(
            this.dom.contentEl,
            this.anchorToTempPosition(targetAnchor),
            false,
          );
          if (resolved) {
            this.scrollToResolvedAnchor(resolved);
          }
          this.activeAnchor = targetAnchor;
        }
      },
    );

    if (this.destroyed) return;
    if (preAnchor) {
      this.activeAnchor = preAnchor;
      this.reflow.capture(preAnchor);
    } else if (this.dom && !this.currentChapter?.isImageOnly) {
      const captured = this.reflowOriginAnchor ?? captureFirstVisibleAnchor(
        this.dom.viewportEl,
        this.dom.contentEl,
        this.effectiveDirection(),
        this.spineIndex,
        this.isPairedNow && !this.hingeViewport,
      );
      if (captured) {
        this.activeAnchor = captured;
        this.reflow.capture(captured);
      }
    }
    if (shouldSave) {
      this.updateSave();
      await this.persistCurrentPosition();
    }
    this.emitSnapshot();
  }

  private buildTocMeta(): {
    items: LocalTocItem[];
    countLabel: string;
    activeIndex: number;
    activeKey: string;
  } {
    const res = this.openResult;
    if (!res) return { items: [], countLabel: "0 節", activeIndex: 0, activeKey: "0" };

    if (res.format === "epub" && res.epub) {
      const validToc = res.epub.toc.filter(
        (entry): entry is typeof entry & { spineIndex: number } =>
          typeof entry.spineIndex === "number",
      );
      if (this.cachedTocSource !== res) {
        this.cachedTocSource = res;
        if (validToc.length > 0) {
          this.cachedTocItems = validToc.map((entry, idx) => ({
            tocKey: `toc-${idx}`,
            index: entry.spineIndex,
            title: entry.title,
            href: entry.href,
          }));
          this.cachedTocCountLabel = `${validToc.length} 章`;
        } else {
          this.cachedTocItems = res.epub.spine.map((sp) => ({
            tocKey: `spine-${sp.index}`,
            index: sp.index,
            title: sp.title,
            href: sp.href,
          }));
          this.cachedTocCountLabel = `${res.epub.spine.length} 節`;
        }
      }
      if (validToc.length > 0) {
        const sameSpineIndices: number[] = [];
        let fallbackBeforeIdx = 0;
        for (let i = 0; i < validToc.length; i++) {
          const sp = validToc[i]!.spineIndex;
          if (sp === this.spineIndex) {
            sameSpineIndices.push(i);
          } else if (sp < this.spineIndex) {
            fallbackBeforeIdx = i;
          }
        }
        let bestIdx = sameSpineIndices[0] ?? fallbackBeforeIdx;
        if (sameSpineIndices.length > 1) {
          let matchedByFrag = false;
          if (this.activeFragment) {
            for (const idx of sameSpineIndices) {
              const frag = splitHrefFragment(validToc[idx]!.href).fragment;
              if (frag && frag === this.activeFragment) {
                bestIdx = idx;
                matchedByFrag = true;
                break;
              }
            }
          }
          if (!matchedByFrag && this.dom) {
            const curZero = Math.max(0, this.currentPage - 1);
            for (const idx of sameSpineIndices) {
              const frag = splitHrefFragment(validToc[idx]!.href).fragment;
              const pageIdx = frag ? this.getFragmentPageZeroBased(frag) : 0;
              if (pageIdx !== null && pageIdx <= curZero) {
                bestIdx = idx;
              }
            }
          }
        }
        return {
          items: this.cachedTocItems,
          countLabel: this.cachedTocCountLabel,
          activeIndex: validToc[bestIdx]!.spineIndex,
          activeKey: `toc-${bestIdx}`,
        };
      }
      return {
        items: this.cachedTocItems,
        countLabel: this.cachedTocCountLabel,
        activeIndex: this.spineIndex,
        activeKey: `spine-${this.spineIndex}`,
      };
    }

    if (res.format === "txt" && res.txt) {
      if (this.cachedTocSource !== res) {
        this.cachedTocSource = res;
        this.cachedTocItems = res.txt.sections.map((sec) => ({
          tocKey: `sec-${sec.index}`,
          index: sec.index,
          title: sec.title,
        }));
        this.cachedTocCountLabel = `${res.txt.sections.length} 節`;
      }
      return {
        items: this.cachedTocItems,
        countLabel: this.cachedTocCountLabel,
        activeIndex: this.sectionIndex,
        activeKey: `sec-${this.sectionIndex}`,
      };
    }

    return { items: [], countLabel: "0 節", activeIndex: 0, activeKey: "0" };
  }

  private computeCanTurnNext(): boolean {
    if (!this.openResult || this.phase !== "ready") return false;
    const step = this.isPairedNow ? 2 : 1;
    if (this.openResult.format === "pdf") {
      return this.pdfPage + step <= this.pdfNumPages;
    }
    if (this.currentPage - 1 + step < this.totalPages) return true;
    if (this.openResult.format === "epub") {
      const totalSpine = this.openResult.epub?.spine.length ?? 1;
      const lastIdx = this.pairedSpineIndices[this.pairedSpineIndices.length - 1] ?? this.spineIndex;
      return lastIdx + 1 < totalSpine;
    }
    const totalSecs = this.openResult.txt?.sections.length ?? 1;
    return this.sectionIndex + 1 < totalSecs;
  }

  private emitSnapshot(): void {
    const toc = this.buildTocMeta();
    const localPageDesc =
      this.openResult && this.openResult.format !== "pdf"
        ? `${this.currentPage}${
            this.isPairedNow && !this.currentChapter?.isImageOnly && this.currentPage < this.totalPages
              ? `–${this.currentPage + 1}`
              : ""
          } / ${this.totalPages}`
        : "";

    const canTurnPrev = (() => {
      if (!this.openResult || this.phase !== "ready") return false;
      if (this.openResult.format === "pdf") return this.pdfPage > 1;
      if (this.currentPage > 1 || this.linePhaseOffset > 0) return true;
      if (this.openResult.format === "epub") {
        return (this.pairedSpineIndices[0] ?? this.spineIndex) > 0;
      }
      return this.sectionIndex > 0;
    })();

    const canTurnNext = this.computeCanTurnNext();

    let chapterRemainingPages = 0;
    let bookRemainingPages = 0;
    if (this.openResult && this.phase === "ready") {
      if (this.openResult.format === "pdf") {
        const endPdf = Math.min(this.pdfNumPages, this.pdfPage + (this.isPairedNow ? 1 : 0));
        chapterRemainingPages = Math.max(0, this.pdfNumPages - endPdf);
        bookRemainingPages = chapterRemainingPages;
      } else {
        const spanPages =
          this.isPairedNow && !this.currentChapter?.isImageOnly && this.currentPage < this.totalPages
            ? 2
            : 1;
        const endInChapter = Math.min(this.totalPages, this.currentPage + spanPages - 1);
        chapterRemainingPages = Math.max(0, this.totalPages - endInChapter);
        const itemIndex = this.openResult.format === "txt" ? this.sectionIndex : this.spineIndex;
        const range = this.pagination?.getBookPageRange(itemIndex, this.currentPage, spanPages);
        bookRemainingPages = range
          ? Math.max(0, range.bookTotalPages - range.bookEndPage)
          : chapterRemainingPages;
      }
    }

    this.callbacks.onSnapshot({
      phase: this.phase,
      errorMessage: this.errorMessage,
      openResult: this.openResult,
      chapterLabel: this.chapterLabel,
      pageIndicator: this.pageIndicator,
      localPageDesc,
      recoveryBanner: this.recoveryBanner,
      directionPref: this.directionPref,
      effectiveDirection: this.effectiveDirection(),
      pageTurnPref: this.pageTurnPref,
      effectivePageTurnDirection: this.effectivePageTurnDirection(),
      spreadPref: this.spreadPref,
      isPairedNow: this.isPairedNow,
      fontSize: this.fontSize,
      fontFamily: this.settings.fontFamily,
      pdfPage: this.pdfPage,
      pdfNumPages: this.pdfNumPages,
      tocItems: toc.items,
      tocCountLabel: toc.countLabel,
      activeTocIndex: toc.activeIndex,
      activeTocKey: toc.activeKey,
      currentPosition: this.buildCurrentSourcePosition(),
      canTurnPrev,
      canTurnNext,
      chapterRemainingPages,
      bookRemainingPages,
    });
  }
}
