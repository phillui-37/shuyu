import assert from "node:assert/strict";
import test from "node:test";
import { addFeedback, formatFeedback, loadFeedback, removeFeedback } from "../feedback.ts";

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

test("two overlapping appends with the same sequence both persist", () => {
  const storage = makeStorage();
  const write = storage.setItem;
  storage.setItem = (key, value) => {
    storage.setItem = write;
    addFeedback(storage, "second");
    write(key, value);
  };
  addFeedback(storage, "first");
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

test("invalid persisted feedback surfaces a read error", () => {
  const storage = makeStorage();
  for (const raw of ["invalid", "null", "[1]"]) {
    storage.setItem("shuyu.debug.feedback.v1", raw);
    assert.throws(() => loadFeedback(storage));
  }
});
