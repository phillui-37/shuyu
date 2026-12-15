import assert from "node:assert/strict";
import test from "node:test";
import { addFeedback, copyFeedback, formatFeedback, loadFeedback, removeFeedback } from "../feedback.ts";

function makeStorage(): Storage {
  const data = new Map<string, string>();
  return {
    get length() { return data.size; },
    key: (i) => [...data.keys()][i] ?? null,
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => { data.set(key, value); },
    removeItem: (key) => { data.delete(key); },
    clear: () => data.clear(),
  };
}

test("stale writers append independently and remove only their selected duplicate", () => {
  const storage = makeStorage();
  addFeedback(storage, "note");
  const [selected] = loadFeedback(storage);
  addFeedback(storage, "<b>detail</b>\nnext line");
  addFeedback(storage, "note");
  const duplicate = loadFeedback(storage)[2];
  assert.notEqual(duplicate.id, selected.id);
  removeFeedback(storage, selected.id);
  removeFeedback(storage, selected.id);
  assert.deepEqual(loadFeedback(storage).at(-1), duplicate);
  assert.equal(formatFeedback(loadFeedback(storage)), "1. <b>detail</b>\nnext line\n\n2. note");
});

test("overlapping appends with the same sequence both persist without randomUUID", () => {
  const storage = makeStorage();
  const write = storage.setItem;
  storage.setItem = (key, value) => {
    storage.setItem = write;
    addFeedback(storage, "second");
    write(key, value);
  };
  Object.defineProperty(crypto, "randomUUID", { configurable: true, value: undefined });
  try {
    addFeedback(storage, "first");
  } finally {
    Reflect.deleteProperty(crypto, "randomUUID");
  }
  assert.deepEqual(loadFeedback(storage).map(({ text }) => text).sort(), ["first", "second"]);
});

test("existing feedback keeps its order and duplicate identities across removals", () => {
  const storage = makeStorage();
  storage.setItem("shuyu.debug.feedback.v1", JSON.stringify(["note", "middle", "note"]));
  const [first, , last] = loadFeedback(storage);
  addFeedback(storage, "new");
  removeFeedback(storage, first.id);
  assert.deepEqual(loadFeedback(storage)[1], last);
  removeFeedback(storage, last.id);
  assert.equal(formatFeedback(loadFeedback(storage)), "1. middle\n\n2. new");
});

test("manual copy preserves the full export when the clipboard is missing or rejects writes", async () => {
  const storage = makeStorage();
  addFeedback(storage, "first\nsecond line");
  addFeedback(storage, "last");
  const entries = loadFeedback(storage);
  const expected = "1. first\nsecond line\n\n2. last";
  assert.equal(await copyFeedback(entries, undefined), expected);
  const denied = { writeText: async () => { throw new Error("denied"); } };
  assert.equal(await copyFeedback(entries, denied), expected);
});

test("a successful clipboard write needs no manual copy", async () => {
  const writes: string[] = [];
  const clipboard = { writeText: async (text: string) => { writes.push(text); } };
  const entries = [{ id: "a", text: "one" }, { id: "b", text: "two" }];
  assert.equal(await copyFeedback(entries, clipboard), null);
  assert.deepEqual(writes, ["1. one\n\n2. two"]);
});

test("invalid persisted feedback surfaces a read error", () => {
  const storage = makeStorage();
  for (const raw of ["invalid", "null", "[1]"]) {
    storage.setItem("shuyu.debug.feedback.v1", raw);
    assert.throws(() => loadFeedback(storage), /SyntaxError|問題清單格式錯誤/);
  }
});
