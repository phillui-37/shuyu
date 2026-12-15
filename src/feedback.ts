const STORAGE_KEY = "shuyu.debug.feedback.v1";

export function loadFeedback(storage: Storage): string[] {
  const raw = storage.getItem(STORAGE_KEY);
  if (raw === null) return [];
  const entries: unknown = JSON.parse(raw);
  if (!Array.isArray(entries) || !entries.every((text) => typeof text === "string")) {
    throw new Error("問題清單格式錯誤");
  }
  return entries;
}

export function saveFeedback(storage: Storage, entries: string[]) {
  storage.setItem(STORAGE_KEY, JSON.stringify(entries));
}

export function formatFeedback(entries: string[]) {
  return entries.map((text, index) => `${index + 1}. ${text}`).join("\n\n");
}
