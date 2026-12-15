import test from "node:test";
import assert from "node:assert/strict";
import { ipc, type WorkSummary } from "../ipc.ts";
import { groupWorksBySeries } from "../pagination.ts";
import { commitTagDraft, filterWorksByTag, parseShelfTags, shelfTagOptions } from "../shelfTags.ts";

test("shelf tags disallow spaces, split on whitespace/separators, and deduplicate", () => {
  assert.deepEqual(parseShelfTags("  夜讀， sci fi,夜讀、 ,　散文　"), ["夜讀", "sci", "fi", "散文"]);
  assert.deepEqual(parseShelfTags("  ，, 　"), []);
  const step1 = commitTagDraft(["舊標籤"], "奇幻 ");
  assert.equal(step1.committed, true);
  assert.deepEqual(step1.tags, ["舊標籤", "奇幻"]);
  assert.equal(step1.remainder, "");
  const step2 = commitTagDraft(step1.tags, "冒險 精");
  assert.equal(step2.committed, true);
  assert.deepEqual(step2.tags, ["舊標籤", "奇幻", "冒險"]);
  assert.equal(step2.remainder, "精");
  const step3 = commitTagDraft(step2.tags, "未完成");
  assert.equal(step3.committed, false);
  assert.equal(step3.remainder, "未完成");
});

test("a tag matches whole series and individual volumes without duplicates", () => {
  const work = (workId: string, props: Partial<WorkSummary>): WorkSummary => ({
    workId, title: workId, author: "", status: "unread", editions: [], ...props,
  });
  const series = { seriesId: "s-saga", seriesName: " Saga ", seriesTags: ["A"] };
  const works = [
    work("second", { ...series, volumeNumber: "2", volumeTags: ["B", "A"] }),
    work("first", { ...series, volumeNumber: "1" }),
    work("single", { volumeTags: ["A"] }),
    work("other", { seriesId: "s-other", seriesName: "Other", seriesTags: ["B"] }),
    work("untagged", {}),
  ];
  assert.deepEqual(shelfTagOptions(works), ["A", "B"]);
  assert.deepEqual(filterWorksByTag(works, ""), works);
  const a = groupWorksBySeries(filterWorksByTag(works, "A"));
  assert.deepEqual(a.map((g) => g.works.map((w) => w.workId)), [["first", "second"], ["single"]]);
  assert.equal(a[0]!.seriesId, "s-saga");
  const b = groupWorksBySeries(filterWorksByTag(works, "B"));
  assert.deepEqual(b.map((g) => g.seriesName), ["Saga", "Other"]);
  assert.deepEqual(b.flatMap((g) => g.works.map((w) => w.workId)), ["second", "other"]);
  assert.deepEqual(filterWorksByTag(works, "missing"), []);
});

test("preview IPC supports series rename carrying tags, clearing all, space splitting, and single-source detach", async () => {
  const [first, second, single] = (await ipc.getBootstrapState()).works;
  const move = (w: WorkSummary, seriesName: string) => ipc.updateWorkDetails({
    workId: w.workId, title: w.title, author: w.author, volumeNumber: w.volumeNumber ?? "", seriesName,
  });
  const withSeries = await move(first, "  旅途 ");
  const seriesId = withSeries.find((w) => w.workId === first.workId)?.seriesId;
  assert.ok(seriesId);
  const seriesScope = { seriesId };
  await ipc.setShelfTags(first.workId, seriesScope, ["風景 奇幻"]);
  await ipc.setShelfTags(second.workId, "volume", ["重讀"]);
  const joined = await move(second, "旅途");
  assert.equal(filterWorksByTag(joined, "風景").length, 2);
  assert.equal(filterWorksByTag(joined, "奇幻").length, 2);

  // Renaming the series carries all series tags automatically to every member volume.
  const renamed = await ipc.renameSeries(seriesId, "旅途（文庫版）");
  assert.equal(renamed.find((w) => w.workId === first.workId)?.seriesName, "旅途（文庫版）");
  assert.equal(renamed.find((w) => w.workId === second.workId)?.seriesId, seriesId);
  assert.deepEqual(renamed.find((w) => w.workId === second.workId)?.seriesTags, ["風景", "奇幻"]);

  const edited = await ipc.setShelfTags(second.workId, seriesScope, [" 散文 ", "散文", " "]);
  assert.deepEqual(shelfTagOptions(edited).sort(), ["散文", "重讀"]);
  assert.deepEqual(edited.find((w) => w.workId === first.workId)?.seriesTags, ["散文"]);
  const moved = await move(second, "另一系列");
  await assert.rejects(ipc.setShelfTags(second.workId, seriesScope, ["stale"]), /系列/);
  assert.equal(filterWorksByTag(moved, "散文").length, 1);
  assert.equal(filterWorksByTag(moved, "重讀")[0].workId, second.workId);
  await ipc.setShelfTags(second.workId, "volume", ["最愛"]);
  await ipc.setShelfTags(first.workId, seriesScope, []);
  assert.deepEqual(shelfTagOptions((await ipc.getBootstrapState()).works), ["最愛"]);
  const cleared = await ipc.setShelfTags(second.workId, "volume", []);
  assert.deepEqual(shelfTagOptions(cleared), []);
  await assert.rejects(ipc.setShelfTags(single.workId, seriesScope, ["x"]), /系列/);
  await assert.rejects(ipc.setShelfTags("missing", "volume", []), /作品/);
});
