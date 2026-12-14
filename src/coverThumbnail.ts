import type { PDFDocumentProxy } from "pdfjs-dist";
import { ipc, type WorkSummary } from "./ipc.ts";

export const THUMBNAIL_MAX_WIDTH = 240;
export const THUMBNAIL_MAX_HEIGHT = 360;
export const THUMBNAIL_JPEG_QUALITY = 0.78;
const THUMBNAIL_PASSTHROUGH_BYTES = 24 * 1024;

const inFlightPdfCovers = new Set<string>();

export function workCoverSrc(
  work: Pick<WorkSummary, "coverUrl" | "coverDataUrl"> | null | undefined,
): string | null {
  if (!work) return null;
  return work.coverUrl || work.coverDataUrl || null;
}

export function computeThumbnailDimensions(
  width: number,
  height: number,
  maxWidth = THUMBNAIL_MAX_WIDTH,
  maxHeight = THUMBNAIL_MAX_HEIGHT,
): { width: number; height: number } {
  const safeW = Number.isFinite(width) && width > 0 ? width : 1;
  const safeH = Number.isFinite(height) && height > 0 ? height : 1;
  const scale = Math.min(1, maxWidth / safeW, maxHeight / safeH);
  return {
    width: Math.max(1, Math.round(safeW * scale)),
    height: Math.max(1, Math.round(safeH * scale)),
  };
}

function estimateBase64Bytes(dataUrl: string): number {
  const marker = ";base64,";
  const idx = dataUrl.indexOf(marker);
  if (idx < 0) return dataUrl.length;
  const encodedLen = dataUrl.length - idx - marker.length;
  return Math.floor((encodedLen * 3) / 4);
}

/**
 * Downscales large cover images (e.g. raw EPUB covers) into a compact JPEG thumbnail
 * suitable for local disk caching and cross-device sidecar sync.
 */
export async function downscaleCoverDataUrl(
  dataUrl: string | null | undefined,
): Promise<string | null> {
  if (!dataUrl) return null;
  if (
    !dataUrl.startsWith("data:image/") ||
    typeof document === "undefined" ||
    typeof Image === "undefined"
  ) {
    return dataUrl;
  }

  const originalBytes = estimateBase64Bytes(dataUrl);
  try {
    const img = await new Promise<HTMLImageElement>((resolve, reject) => {
      const el = new Image();
      el.onload = () => resolve(el);
      el.onerror = () => reject(new Error("Failed to decode cover image"));
      el.src = dataUrl;
    });
    const naturalW = img.naturalWidth || img.width;
    const naturalH = img.naturalHeight || img.height;
    if (!naturalW || !naturalH) return dataUrl;

    const target = computeThumbnailDimensions(naturalW, naturalH);
    const resized = target.width < naturalW || target.height < naturalH;
    if (!resized && originalBytes <= THUMBNAIL_PASSTHROUGH_BYTES) {
      return dataUrl;
    }

    const canvas = document.createElement("canvas");
    canvas.width = target.width;
    canvas.height = target.height;
    const ctx = canvas.getContext("2d");
    if (!ctx) return dataUrl;

    ctx.fillStyle = "#ffffff";
    ctx.fillRect(0, 0, target.width, target.height);
    ctx.drawImage(img, 0, 0, target.width, target.height);
    const compact = canvas.toDataURL("image/jpeg", THUMBNAIL_JPEG_QUALITY);
    if (!compact.startsWith("data:image/")) return dataUrl;
    if (!resized && compact.length >= dataUrl.length) {
      return dataUrl;
    }
    return compact;
  } catch {
    return dataUrl;
  }
}

export async function renderPdfPageThumbnail(
  pdfDoc: PDFDocumentProxy,
): Promise<string | null> {
  if (typeof document === "undefined") return null;
  const page1 = await pdfDoc.getPage(1);
  const baseVp = page1.getViewport({ scale: 1 });
  const scale = Math.min(1.5, THUMBNAIL_MAX_WIDTH / Math.max(1, baseVp.width));
  const vp = page1.getViewport({ scale });
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.floor(vp.width));
  canvas.height = Math.max(1, Math.floor(vp.height));
  const ctx2d = canvas.getContext("2d");
  if (!ctx2d) return null;
  await page1.render({ canvasContext: ctx2d, canvas, viewport: vp }).promise;
  return canvas.toDataURL("image/jpeg", THUMBNAIL_JPEG_QUALITY);
}

export async function renderPdfCoverFromBytes(
  bytes: ArrayBuffer,
): Promise<string | null> {
  if (typeof document === "undefined" || bytes.byteLength === 0) return null;
  const [pdfjs, worker] = await Promise.all([
    import("pdfjs-dist"),
    import("pdfjs-dist/build/pdf.worker.min.mjs?url"),
  ]);
  pdfjs.GlobalWorkerOptions.workerSrc = worker.default;
  const loadingTask = pdfjs.getDocument({ data: new Uint8Array(bytes) });
  const doc = await loadingTask.promise;
  try {
    return await renderPdfPageThumbnail(doc);
  } finally {
    await doc.loadingTask.destroy().catch(() => {});
  }
}

/**
 * Generates and caches a page-1 thumbnail for a newly imported local PDF in the
 * background so the bookshelf shows its cover immediately without waiting for first open.
 */
export async function ensurePdfCoverThumbnailForSource(
  sourceId: string,
  workId: string,
  onWorksUpdated: (works: WorkSummary[]) => void,
): Promise<void> {
  if (typeof document === "undefined" || inFlightPdfCovers.has(workId)) {
    return;
  }
  inFlightPdfCovers.add(workId);
  try {
    const bytes = await ipc.readLocalBookBytes(sourceId);
    const dataUrl = await renderPdfCoverFromBytes(bytes);
    if (!dataUrl) return;
    const works = await ipc.saveWorkCover(workId, dataUrl);
    onWorksUpdated(works);
  } catch {
    // Best-effort thumbnail generation; never interrupt book import or reading.
  } finally {
    inFlightPdfCovers.delete(workId);
  }
}
