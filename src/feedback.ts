const LEGACY_KEY = "shuyu.debug.feedback.v1";
const ENTRY_PREFIX = "shuyu.debug.feedback.v2.";

interface FeedbackEntry {
  id: string;
  text: string;
}

export function isFeedbackKey(key: string | null) {
  return key === null || key === LEGACY_KEY || key.startsWith(ENTRY_PREFIX);
}

export function loadFeedback(storage: Storage): FeedbackEntry[] {
  const legacy: unknown = JSON.parse(storage.getItem(LEGACY_KEY) ?? "[]");
  if (!Array.isArray(legacy) || !legacy.every((text) => typeof text === "string")) {
    throw new Error("問題清單格式錯誤");
  }
  // Older lists have immutable positions. A per-position marker removes a legacy
  // item without rewriting the shared array or racing a migration in another tab.
  const entries = legacy.map((text, i) => ({ id: `legacy-${i}`, text }))
    .filter(({ id }) => storage.getItem(ENTRY_PREFIX + id) === null);
  const added: FeedbackEntry[] = [];
  for (let i = 0; i < storage.length; i++) {
    const key = storage.key(i);
    if (!key?.startsWith(ENTRY_PREFIX + "note-")) continue;
    const text = storage.getItem(key);
    if (text !== null) added.push({ id: key.slice(ENTRY_PREFIX.length), text });
  }
  return entries.concat(added.sort((a, b) => a.id.localeCompare(b.id)));
}

export function addFeedback(storage: Storage, text: string) {
  const last = loadFeedback(storage).at(-1)?.id;
  const sequence = last?.startsWith("note-") ? Number(last.split("-")[1]) + 1 : 1;
  // Unlike randomUUID, getRandomValues is available over LAN HTTP.
  const suffix = crypto.getRandomValues(new Uint32Array(4)).join("-");
  const id = `note-${String(sequence).padStart(16, "0")}-${suffix}`;
  storage.setItem(ENTRY_PREFIX + id, text);
}

export function removeFeedback(storage: Storage, id: string) {
  if (id.startsWith("legacy-")) storage.setItem(ENTRY_PREFIX + id, "");
  else storage.removeItem(ENTRY_PREFIX + id);
}

export function formatFeedback(entries: FeedbackEntry[]) {
  return entries.map(({ text }, index) => `${index + 1}. ${text}`).join("\n\n");
}

// Return the same export for manual copying if the browser cannot write it.
export async function copyFeedback(entries: FeedbackEntry[], clipboard: Pick<Clipboard, "writeText"> | undefined) {
  const text = formatFeedback(entries);
  if (!clipboard) return text;
  try {
    await clipboard.writeText(text);
    return null;
  } catch {
    return text;
  }
}
