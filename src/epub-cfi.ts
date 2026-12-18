import type { ReadingDirection, SourcePosition } from "./types.ts";

export interface AnchorCapture {
  paragraphIndex: number;
  charOffset: number;
  globalCharOffset: number;
  firstLineSnippet: string;
  epubCfi: string;
}

export type ResolvedAnchor = { image: Element; level: "exact-cfi" } | {
  node: Text;
  offset: number;
  paragraphIndex: number;
  level: "exact-cfi" | "snippet-match" | "offset-match" | "chapter-start";
}

function getBodyParagraphs(contentEl: HTMLElement): HTMLElement[] {
  const candidates = Array.from(
    contentEl.querySelectorAll<HTMLElement>("p, div.p, li, blockquote, pre, h2, h3, h4"),
  ).filter((el) => !el.closest("[data-reader-chrome]") && !el.classList.contains("chapter-heading"));
  if (candidates.length > 0) {
    return candidates.filter((el) => (el.textContent ?? "").trim().length > 0);
  }
  return (contentEl.textContent ?? "").trim().length > 0 ? [contentEl] : [];
}

function collectTextNodes(el: Node): Text[] {
  const nodes: Text[] = [];
  const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
  let cur: Node | null;
  while ((cur = walker.nextNode())) {
    if (cur.nodeType === Node.TEXT_NODE && (cur as Text).data.length > 0) {
      nodes.push(cur as Text);
    }
  }
  return nodes;
}

export function buildEpubCfi(
  spineIndex: number,
  rootEl: HTMLElement,
  textNode: Text,
  charOffset: number,
): string {
  const spineStep = (spineIndex + 1) * 2;
  const parent = textNode.parentElement;
  if (!parent || !rootEl.contains(textNode)) {
    return `epubcfi(/6/${spineStep}!/4/1:0)`;
  }

  // Text node step (1-based odd step among logical text/element children)
  let textStep = 1;
  let elemBefore = 0;
  for (let child = parent.firstChild; child; child = child.nextSibling) {
    if (child === textNode) {
      textStep = elemBefore * 2 + 1;
      break;
    }
    if (child.nodeType === Node.ELEMENT_NODE) {
      elemBefore += 1;
    }
  }

  return `epubcfi(/6/${spineStep}!/4${elementPath(rootEl, parent)}/${textStep}:${Math.max(0, charOffset)})`;
}

function elementPath(rootEl: HTMLElement, element: Element): string {
  const steps: string[] = [];
  let cur: Element | null = element;
  while (cur && cur !== rootEl && cur.parentElement) {
    const p: HTMLElement = cur.parentElement;
    const siblings = Array.from(p.children);
    const idx = siblings.indexOf(cur);
    const idAttr = cur.getAttribute("id");
    const stepNum = (idx + 1) * 2;
    steps.unshift(idAttr ? `/${stepNum}[${idAttr}]` : `/${stepNum}`);
    cur = p;
  }

  return steps.join("");
}

export function parseEpubCfiSpineIndex(cfi?: string | null): number | null {
  if (!cfi) return null;
  const m = /^epubcfi\(\/6\/(\d+)!/.exec(cfi.trim());
  if (!m) return null;
  const step = Number.parseInt(m[1], 10);
  if (!Number.isFinite(step) || step < 2) return null;
  return Math.floor(step / 2) - 1;
}

export function resolveEpubCfi(
  cfi: string,
  rootEl: HTMLElement,
): { spineIndex: number; node: Text; offset: number } | null {
  const m = /^epubcfi\(\/6\/(\d+)!([^:)]+)(?::(\d+))?\)$/.exec(cfi.trim());
  if (!m) return null;
  const spineStep = Number.parseInt(m[1], 10);
  const spineIndex = Math.max(0, Math.floor(spineStep / 2) - 1);
  let path = m[2];
  const charOffset = m[3] ? Number.parseInt(m[3], 10) : 0;

  if (path.startsWith("/4")) {
    path = path.slice(2);
  }
  const segs = path.split("/").filter(Boolean);
  if (segs.length === 0) return null;

  let cur: Element = rootEl;
  for (let i = 0; i < segs.length - 1; i++) {
    const seg = segs[i];
    const segMatch = /^(\d+)(?:\[([^\]]+)\])?$/.exec(seg);
    if (!segMatch) return null;
    const step = Number.parseInt(segMatch[1], 10);
    const targetId = segMatch[2];
    if (targetId) {
      const byId = rootEl.querySelector(`[id="${CSS.escape(targetId)}"]`);
      if (byId) {
        cur = byId;
        continue;
      }
    }
    const elemIdx = Math.floor(step / 2) - 1;
    const child = cur.children[elemIdx];
    if (!child) return null;
    cur = child;
  }

  const lastSeg = /^(\d+)/.exec(segs[segs.length - 1]);
  if (!lastSeg) return null;
  const lastStep = Number.parseInt(lastSeg[1], 10);
  if (lastStep % 2 === 1) {
    const targetElemIndex = Math.floor((lastStep - 1) / 2);
    let elemCount = 0;
    for (let child = cur.firstChild; child; child = child.nextSibling) {
      if (child.nodeType === Node.TEXT_NODE && elemCount === targetElemIndex) {
        const tn = child as Text;
        return {
          spineIndex,
          node: tn,
          offset: Math.max(0, Math.min(tn.data.length - 1, charOffset)),
        };
      }
      if (child.nodeType === Node.ELEMENT_NODE) {
        elemCount += 1;
      }
    }
  }

  const fallbackText = collectTextNodes(cur)[0];
  if (!fallbackText) return null;
  return {
    spineIndex,
    node: fallbackText,
    offset: Math.max(0, Math.min(fallbackText.data.length - 1, charOffset)),
  };
}

export function captureFirstVisibleAnchor(
  viewportEl: HTMLElement,
  contentEl: HTMLElement,
  direction: Exclude<ReadingDirection, "auto">,
  spineIndex: number,
  isPaired: boolean,
): AnchorCapture | null {
  const vp = viewportEl.getBoundingClientRect();
  if (vp.width <= 0 || vp.height <= 0) return null;

  const pad = 2;
  const vpLeft = vp.left + pad;
  const vpRight = vp.right - pad;
  const vpTop = vp.top + pad;
  const vpBottom = vp.bottom - pad;
  const vpMidX = (vp.left + vp.right) / 2;

  function visibleImage(leadingOnly = false): AnchorCapture | null {
    for (const image of contentEl.querySelectorAll<HTMLImageElement | SVGSVGElement>(".chapter-body :is(img, svg):not(svg svg)")) {
      const r = image.getBoundingClientRect();
      const right = r.right - (parseFloat(image.style.paddingRight) || 0);
      const left = r.left + (parseFloat(image.style.paddingLeft) || 0);
      if (leadingOnly && (direction === "vertical-rl" ? right <= vpMidX : left >= vpMidX)) continue;
      if (right > vpLeft && left < vpRight && r.bottom > vpTop && r.top < vpBottom) {
        return { paragraphIndex: 0, charOffset: 0, globalCharOffset: 0, firstLineSnippet: "",
          epubCfi: `epubcfi(/6/${(spineIndex + 1) * 2}!/4${elementPath(contentEl, image)})` };
      }
    }
    return null;
  }
  const paragraphs = getBodyParagraphs(contentEl);
  if (paragraphs.length === 0) return visibleImage();

  const cs = window.getComputedStyle(contentEl);
  const fontSize = Number.parseFloat(cs.fontSize || "18") || 18;
  const lineTol = Math.max(6, fontSize * 0.55);

  const visibleParas: { idx: number; el: HTMLElement; rect: DOMRect }[] = [];
  for (let i = 0; i < paragraphs.length; i++) {
    const el = paragraphs[i];
    const r = el.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) continue;
    if (r.right > vpLeft && r.left < vpRight && r.bottom > vpTop && r.top < vpBottom) {
      visibleParas.push({ idx: i, el, rect: r });
    }
  }
  if (visibleParas.length === 0) return visibleImage();

  const range = document.createRange();
  let bestScore: {
    pageBucket: number;
    primary: number;
    secondary: number;
    paraIdx: number;
    paraEl: HTMLElement;
    node: Text;
    nodeOffset: number;
    paraOffset: number;
  } | null = null;

  for (const item of visibleParas) {
    const textNodes = collectTextNodes(item.el);
    let paraOffsetBase = 0;
    for (const tn of textNodes) {
      const len = tn.data.length;
      range.selectNodeContents(tn);
      const nr = range.getBoundingClientRect();
      if (
        nr.width <= 0 ||
        nr.height <= 0 ||
        nr.right <= vpLeft ||
        nr.left >= vpRight ||
        nr.bottom <= vpTop ||
        nr.top >= vpBottom
      ) {
        paraOffsetBase += len;
        continue;
      }

      for (let i = 0; i < len; i++) {
        const ch = tn.data[i];
        if (!ch || /\s/.test(ch)) continue;
        range.setStart(tn, i);
        range.setEnd(tn, i + 1);
        const rects = range.getClientRects();
        const cr = rects[0];
        if (!cr || cr.width <= 0 || cr.height <= 0) continue;
        const cx = (cr.left + cr.right) / 2;
        const cy = (cr.top + cr.bottom) / 2;
        if (cx < vp.left || cx > vp.right || cy < vp.top || cy > vp.bottom) continue;

        let pageBucket = 0;
        let primary = 0;
        let secondary = 0;
        if (direction === "vertical-rl") {
          pageBucket = isPaired ? (cx >= vpMidX ? 0 : 1) : 0;
          primary = -cr.right; // smaller means further right
          secondary = cr.top;
        } else {
          pageBucket = isPaired ? (cx < vpMidX ? 0 : 1) : 0;
          primary = cr.top; // smaller means higher
          secondary = cr.left;
        }

        const isBetter =
          !bestScore ||
          pageBucket < bestScore.pageBucket ||
          (pageBucket === bestScore.pageBucket &&
            (primary < bestScore.primary - lineTol ||
              (Math.abs(primary - bestScore.primary) <= lineTol && secondary < bestScore.secondary)));

        if (isBetter) {
          bestScore = {
            pageBucket,
            primary,
            secondary,
            paraIdx: item.idx,
            paraEl: item.el,
            node: tn,
            nodeOffset: i,
            paraOffset: paraOffsetBase + i,
          };
        }
      }
      paraOffsetBase += len;
    }
    // Once we have a clean leading match inside the first visible page bucket, stop scanning far paragraphs.
    if (bestScore && bestScore.pageBucket === 0 && visibleParas.length > 4) {
      const idxInVisible = visibleParas.indexOf(item);
      if (idxInVisible >= 2) break;
    }
  }

  if (!bestScore) return visibleImage();
  if (bestScore.pageBucket > 0) {
    const image = visibleImage(true);
    if (image) return image;
  }

  const fullParaText = bestScore.paraEl.textContent ?? "";
  const tail = fullParaText.slice(bestScore.paraOffset).replace(/\s+/g, " ").trim();
  const firstLineSnippet = Array.from(tail).slice(0, 24).join("");
  const charStartAttr = bestScore.paraEl.dataset.charStart;
  const globalCharOffset = charStartAttr
    ? Number.parseInt(charStartAttr, 10) + bestScore.paraOffset
    : bestScore.paraOffset;

  return {
    paragraphIndex: bestScore.paraIdx,
    charOffset: bestScore.paraOffset,
    globalCharOffset,
    firstLineSnippet,
    epubCfi: buildEpubCfi(spineIndex, contentEl, bestScore.node, bestScore.nodeOffset),
  };
}

export function findAnchorNode(
  contentEl: HTMLElement,
  position: SourcePosition,
  preferSnippetVerification: boolean,
): ResolvedAnchor | null {
  const elementCfi = /^epubcfi\(\/6\/\d+!\/4((?:\/\d+(?:\[[^\]]*\])?)+)\)$/.exec(position.epubCfi ?? "");
  if (elementCfi) {
    for (const image of contentEl.querySelectorAll(".chapter-body :is(img, svg):not(svg svg)")) {
      const assertedId = /\[([^\]]+)\]$/.exec(elementCfi[1])?.[1];
      if ((assertedId && image.id === assertedId) || elementPath(contentEl, image) === elementCfi[1]) return { image, level: "exact-cfi" };
    }
  }
  const paragraphs = getBodyParagraphs(contentEl);
  if (paragraphs.length === 0) return null;

  const snippetNeedle = (position.firstLineSnippet ?? "").replace(/\s+/g, "").slice(0, 12);

  if (!elementCfi && position.epubCfi && !preferSnippetVerification) {
    const resolved = resolveEpubCfi(position.epubCfi, contentEl);
    if (resolved) {
      const pIdx = paragraphs.findIndex((p) => p.contains(resolved.node));
      return {
        node: resolved.node,
        offset: resolved.offset,
        paragraphIndex: pIdx >= 0 ? pIdx : position.paragraphIndex ?? 0,
        level: "exact-cfi",
      };
    }
  }

  if (!elementCfi && position.epubCfi && preferSnippetVerification) {
    const resolved = resolveEpubCfi(position.epubCfi, contentEl);
    if (resolved) {
      const after = resolved.node.data.slice(resolved.offset).replace(/\s+/g, "");
      if (!snippetNeedle || after.startsWith(snippetNeedle.slice(0, 6))) {
        const pIdx = paragraphs.findIndex((p) => p.contains(resolved.node));
        return {
          node: resolved.node,
          offset: resolved.offset,
          paragraphIndex: pIdx >= 0 ? pIdx : position.paragraphIndex ?? 0,
          level: "exact-cfi",
        };
      }
    }
  }

  // Fallback / content-changed snippet match across paragraphs
  if (snippetNeedle.length >= 4) {
    for (let i = 0; i < paragraphs.length; i++) {
      const para = paragraphs[i];
      const compact = (para.textContent ?? "").replace(/\s+/g, "");
      const compactIdx = compact.indexOf(snippetNeedle);
      if (compactIdx >= 0) {
        const target = mapCompactIndexToTextNode(para, compactIdx);
        if (target) {
          return {
            node: target.node,
            offset: target.offset,
            paragraphIndex: i,
            level: "snippet-match",
          };
        }
      }
    }
  }

  // TXT global char offset lookup
  if (position.precision === "txt-offset" && typeof position.charOffset === "number") {
    const targetGlobal = position.charOffset;
    for (let i = 0; i < paragraphs.length; i++) {
      const para = paragraphs[i];
      const startAttr = para.dataset.charStart;
      if (!startAttr) continue;
      const start = Number.parseInt(startAttr, 10);
      const len = (para.textContent ?? "").length;
      if (targetGlobal >= start && targetGlobal <= start + len + 1) {
        const localOffset = Math.max(0, Math.min(len - 1, targetGlobal - start));
        const target = mapParaOffsetToTextNode(para, localOffset);
        if (target) {
          return {
            node: target.node,
            offset: target.offset,
            paragraphIndex: i,
            level: "offset-match",
          };
        }
      }
    }
  }

  // Paragraph index + local char offset fallback
  if (typeof position.paragraphIndex === "number" && position.paragraphIndex >= 0) {
    const clampedIdx = Math.min(paragraphs.length - 1, position.paragraphIndex);
    const para = paragraphs[clampedIdx];
    const target = mapParaOffsetToTextNode(para, Math.max(0, position.charOffset ?? 0));
    if (target) {
      return {
        node: target.node,
        offset: target.offset,
        paragraphIndex: clampedIdx,
        level: "offset-match",
      };
    }
  }

  const firstText = collectTextNodes(paragraphs[0])[0];
  return firstText
    ? { node: firstText, offset: 0, paragraphIndex: 0, level: "chapter-start" }
    : null;
}

function mapParaOffsetToTextNode(
  para: HTMLElement,
  charOffset: number,
): { node: Text; offset: number } | null {
  const nodes = collectTextNodes(para);
  if (nodes.length === 0) return null;
  let remaining = charOffset;
  for (const tn of nodes) {
    if (remaining < tn.data.length) {
      return { node: tn, offset: Math.max(0, remaining) };
    }
    remaining -= tn.data.length;
  }
  const last = nodes[nodes.length - 1];
  return { node: last, offset: Math.max(0, last.data.length - 1) };
}

function mapCompactIndexToTextNode(
  para: HTMLElement,
  compactIdx: number,
): { node: Text; offset: number } | null {
  const nodes = collectTextNodes(para);
  let seen = 0;
  for (const tn of nodes) {
    for (let i = 0; i < tn.data.length; i++) {
      if (/\s/.test(tn.data[i])) continue;
      if (seen === compactIdx) {
        return { node: tn, offset: i };
      }
      seen += 1;
    }
  }
  return nodes[0] ? { node: nodes[0], offset: 0 } : null;
}
