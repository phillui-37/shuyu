import type { EpubSpineItem, WorkSummary } from "./types.ts";

export interface SpineWeight {
  index: number;
  charCount: number;
  isImageOnly: boolean;
}

export function resolvePairedImageSpread(
  spine: Pick<EpubSpineItem, "index" | "isImageOnly" | "spreadProperty">[],
  index: number,
  isPairedNow: boolean,
): number[] {
  const cur = spine[index];
  if (!cur) return [Math.max(0, index)];
  if (!isPairedNow || !cur.isImageOnly) return [index];

  if (cur.spreadProperty === "page-spread-right") {
    const next = spine[index + 1];
    if (next && next.isImageOnly && next.spreadProperty === "page-spread-left") {
      return [index, index + 1];
    }
  }
  if (cur.spreadProperty === "page-spread-left") {
    const prev = spine[index - 1];
    if (prev && prev.isImageOnly && prev.spreadProperty === "page-spread-right") {
      return [index - 1, index];
    }
  }
  return [index];
}

export function groupWorksBySeries(
  works: WorkSummary[],
): Array<{ seriesId: string | null; seriesName: string | null; works: WorkSummary[] }> {
  const groups = new Map<string, { seriesId: string | null; seriesName: string; works: WorkSummary[] }>();
  const keyFor = (work: WorkSummary): { key: string; seriesId: string | null; seriesName: string } | null => {
    const name = work.seriesName?.trim() || "";
    const sid = work.seriesId?.trim() || null;
    if (!name && !sid) return null;
    return { key: sid ?? `name:${name}`, seriesId: sid, seriesName: name || sid! };
  };
  for (const work of works) {
    const info = keyFor(work);
    if (!info) continue;
    const existing = groups.get(info.key);
    if (existing) {
      existing.works.push(work);
    } else {
      groups.set(info.key, { seriesId: info.seriesId, seriesName: info.seriesName, works: [work] });
    }
  }
  const emitted = new Set<string>();
  const result: Array<{ seriesId: string | null; seriesName: string | null; works: WorkSummary[] }> = [];
  for (const work of works) {
    const info = keyFor(work);
    if (info) {
      if (!emitted.has(info.key)) {
        emitted.add(info.key);
        const group = groups.get(info.key)!;
        const sorted = group.works.slice().sort((a, b) => {
          const av = Number(a.volumeNumber);
          const bv = Number(b.volumeNumber);
          const an = Boolean(a.volumeNumber?.trim()) && Number.isFinite(av);
          const bn = Boolean(b.volumeNumber?.trim()) && Number.isFinite(bv);
          return an && bn
            ? av - bv
            : an
              ? -1
              : bn
                ? 1
                : (a.volumeNumber ?? "").localeCompare(b.volumeNumber ?? "", undefined, { numeric: true });
        });
        result.push({ seriesId: group.seriesId, seriesName: group.seriesName, works: sorted });
      }
    } else {
      result.push({ seriesId: null, seriesName: null, works: [work] });
    }
  }
  return result;
}

export class BookPaginationModel {
  readonly measuredPages = new Map<number, number>();
  charsPerPage: number;
  readonly items: SpineWeight[];

  constructor(items: SpineWeight[], charsPerPage = 520) {
    this.items = items;
    this.charsPerPage = charsPerPage;
  }

  resetMeasurements(): void {
    this.measuredPages.clear();
  }

  recordMeasuredPages(index: number, actualPages: number): void {
    this.measuredPages.set(index, Math.max(1, actualPages));
    const item = this.items.find((entry) => entry.index === index);
    if (item && !item.isImageOnly && item.charCount >= 100 && actualPages >= 1) {
      this.charsPerPage = Math.max(120, Math.min(2400, Math.round(item.charCount / actualPages)));
    }
  }

  pagesForItem(index: number): number {
    const item = this.items.find((entry) => entry.index === index);
    if (!item) return 1;
    if (item.isImageOnly) return 1;
    return this.measuredPages.get(index) ?? Math.max(1, Math.ceil(item.charCount / this.charsPerPage));
  }

  getBookPageRange(
    spineIndex: number,
    localPageOneBased: number,
    spanPages: number,
  ): { bookStartPage: number; bookEndPage: number; bookTotalPages: number; percent: number } {
    const bookTotalPages = Math.max(
      1,
      this.items.reduce((sum, item) => sum + this.pagesForItem(item.index), 0),
    );
    const before = this.items
      .filter((item) => item.index < spineIndex)
      .reduce((sum, item) => sum + this.pagesForItem(item.index), 0);
    const bookStartPage = Math.min(bookTotalPages, before + Math.max(1, localPageOneBased));
    const bookEndPage = Math.min(bookTotalPages, bookStartPage + Math.max(1, spanPages) - 1);
    return {
      bookStartPage,
      bookEndPage,
      bookTotalPages,
      percent: Math.round((bookEndPage / bookTotalPages) * 100),
    };
  }
}
