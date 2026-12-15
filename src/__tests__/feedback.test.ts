import assert from "node:assert/strict";
import test from "node:test";
import { formatFeedback, loadFeedback, saveFeedback } from "../feedback.ts";

test("feedback persists in order and exports duplicates and multiline text intact", () => {
  const data = new Map<string, string>();
  const storage = {
    getItem: (key: string) => data.get(key) ?? null,
    setItem: (key: string, value: string) => data.set(key, value),
  } as Storage;
  assert.deepEqual(loadFeedback(storage), []);
  for (const text of ["note", "<b>detail</b>\nnext line", "note"]) {
    saveFeedback(storage, [...loadFeedback(storage), text]);
  }
  const entries = loadFeedback(storage);
  assert.deepEqual(entries, ["note", "<b>detail</b>\nnext line", "note"]);
  saveFeedback(storage, entries.slice(1));
  assert.equal(formatFeedback(loadFeedback(storage)), "1. <b>detail</b>\nnext line\n\n2. note");
});

test("invalid persisted feedback surfaces a read error", () => {
  for (const raw of ["invalid", "null", "[1]"]) {
    assert.throws(() => loadFeedback({ getItem: () => raw } as Storage));
  }
});
