import type { WorkSummary } from "./types.ts";

// Spaces are not permitted inside tags: any whitespace or comma/enumeration separator splits into a new tag.
const TAG_SEPARATOR_RE = /[\s\uFEFF,，、]+/u;
const HAS_TAG_SEPARATOR_RE = /[\s\uFEFF,，、]/u;

export function normalizeShelfTags(tags: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const raw of tags) {
    for (const part of raw.split(TAG_SEPARATOR_RE)) {
      if (part && !seen.has(part)) {
        seen.add(part);
        out.push(part);
      }
    }
  }
  return out;
}

export function parseShelfTags(text: string): string[] {
  return normalizeShelfTags([text]);
}

export function commitTagDraft(
  existing: readonly string[],
  draft: string,
): { tags: string[]; remainder: string; committed: boolean } {
  if (!HAS_TAG_SEPARATOR_RE.test(draft)) {
    return { tags: [...existing], remainder: draft, committed: false };
  }
  const parts = draft.split(TAG_SEPARATOR_RE);
  const remainder = parts.pop() ?? "";
  const tags = normalizeShelfTags([...existing, ...parts]);
  return { tags, remainder, committed: true };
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
