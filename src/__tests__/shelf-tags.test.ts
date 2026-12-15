import test from "node:test";
import assert from "node:assert/strict";
import { ipc, saveShelfTags, type WorkSummary } from "../ipc.ts";
import { groupWorksBySeries } from "../pagination.ts";
import { filterWorksByTag, parseShelfTags, shelfTagOptions } from "../shelfTags.ts";

test("shelf tags ignore empty and duplicate entries and preserve multi-word names", () => {
  assert.deepEqual(parseShelfTags("  夜讀， sci fi,夜讀、 ,　散文　"), ["夜讀", "sci fi", "散文"]);
  assert.deepEqual(parseShelfTags("  ，, "), []);
});

test("a tag matches whole series and individual volumes without duplicates", () => {
  const work = (workId: string, props: Partial<WorkSummary>): WorkSummary => ({
    workId, title: workId, author: "", status: "unread", editions: [], ...props,
  });
  const works = [
    work("second", { seriesName: "\uFEFF　Saga \uFEFF", seriesTags: ["A"], volumeNumber: "2", volumeTags: ["B", "A"] }),
    work("first", { seriesName: "Saga", seriesTags: ["A"], volumeNumber: "1" }),
    work("single", { volumeTags: ["A"] }),
    work("other", { seriesName: "\u0085Saga", seriesTags: ["B"] }),
    work("untagged", {}),
  ];
  assert.deepEqual(shelfTagOptions(works), ["A", "B"]);
  assert.deepEqual(filterWorksByTag(works, ""), works);
  const a = groupWorksBySeries(filterWorksByTag(works, "A"));
  assert.deepEqual(a.map((g) => g.works.map((w) => w.workId)), [["first", "second"], ["single"]]);
  const b = groupWorksBySeries(filterWorksByTag(works, "B"));
  assert.deepEqual(b.map((g) => g.seriesName), ["Saga", "\u0085Saga"]);
  assert.deepEqual(b.flatMap((g) => g.works.map((w) => w.workId)), ["second", "other"]);
  assert.deepEqual(filterWorksByTag(works, "missing"), []);
});

test("preview IPC edits and removes each tag scope independently as series membership changes", async () => {
  const [first, second, single] = (await ipc.getBootstrapState()).works;
  const move = (w: WorkSummary, seriesName: string) => ipc.updateWorkDetails({
    workId: w.workId, title: w.title, author: w.author, volumeNumber: w.volumeNumber ?? "", seriesName,
  });
  await move(first, "  旅途 ");
  const series = { series: "旅途" };
  await ipc.setShelfTags(first.workId, series, ["風景"], []);
  await ipc.setShelfTags(second.workId, "volume", ["重讀"], []);
  const joined = await move(second, "旅途");
  assert.equal(filterWorksByTag(joined, "風景").length, 2);
  const edited = await ipc.setShelfTags(second.workId, series, [" 散文 ", "散文", " "], ["風景"]);
  assert.deepEqual(shelfTagOptions(edited).sort(), ["散文", "重讀"]);
  assert.deepEqual(edited.find((w) => w.workId === first.workId)?.seriesTags, ["散文"]);
  await assert.rejects(ipc.setShelfTags(first.workId, series, ["風景"], ["風景"]), /標籤已變更/);
  await assert.rejects(ipc.setShelfTags(second.workId, "volume", [], []), /標籤已變更/);
  const moved = await move(second, "另一系列");
  await assert.rejects(ipc.setShelfTags(second.workId, series, ["stale"], []), /系列/);
  assert.equal(filterWorksByTag(moved, "散文").length, 1);
  assert.equal(filterWorksByTag(moved, "重讀")[0].workId, second.workId);
  await ipc.setShelfTags(second.workId, "volume", ["最愛"], ["重讀"]);
  await ipc.setShelfTags(first.workId, series, [], ["散文"]);
  assert.deepEqual(shelfTagOptions((await ipc.getBootstrapState()).works), ["最愛"]);
  const cleared = await ipc.setShelfTags(second.workId, "volume", [], ["最愛"]);
  assert.deepEqual(shelfTagOptions(cleared), []);
  await assert.rejects(ipc.setShelfTags(single.workId, series, ["x"], []), /系列/);
  await assert.rejects(ipc.setShelfTags("missing", "volume", [], []), /作品/);
});

test("a stale editor refreshes the shelf so reopening can save the latest tags", async () => {
  let shelf = (await ipc.getBootstrapState()).works;
  const id = shelf[0].workId;
  const open = () => [...(shelf.find((work) => work.workId === id)?.volumeTags ?? [])];
  const update = (works: WorkSummary[]) => { shelf = works; };
  const original = open();
  await ipc.setShelfTags(id, "volume", ["external"], original);
  await assert.rejects(saveShelfTags(id, "volume", [], original, update), /標籤已變更/);
  assert.deepEqual(open(), ["external"]);
  await saveShelfTags(id, "volume", original, open(), update);
  assert.deepEqual(open(), original);
});
