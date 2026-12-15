import type { WorkSummary } from "./types.ts";

export function normalizeShelfTags(tags: string[]): string[] {
  return [...new Set(tags.map((tag) => tag.trim()).filter(Boolean))];
}

export function parseShelfTags(text: string): string[] {
  return normalizeShelfTags(text.split(/[,，、]/));
}

export function shelfTagOptions(works: WorkSummary[]): string[] {
  const tags = new Set<string>();
  for (const work of works) {
    for (const tag of work.seriesTags ?? []) tags.add(tag);
    for (const tag of work.volumeTags ?? []) tags.add(tag);
  }
  return [...tags].sort((a, b) => a.localeCompare(b));
}

export function filterWorksByTag(works: WorkSummary[], tag: string): WorkSummary[] {
  if (!tag) return works;
  return works.filter((work) => work.seriesTags?.includes(tag) || work.volumeTags?.includes(tag));
}
