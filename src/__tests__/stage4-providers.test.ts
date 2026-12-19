import assert from "node:assert/strict";
import test from "node:test";
import { mockInvoke } from "../mock.ts";
import {
  createNavigationGuard, findSpreadAcceptance, importProfileDraft, kindleAsinFromUrl, observationMessage,
  persistablePosition, retainedPosition, spreadLabel, validateProfileDraft,
} from "../stage4-helpers.ts";
import { SOURCE_PRESETS } from "../presets.ts";
import type { BootstrapState, ExportedSiteProfile, ProbeResult, ProviderObservationStatus, RestoreOutcome } from "../types.ts";

const raw = JSON.stringify({
  id: "stage4-test", name: "Stage 4 Sample", hosts: ["example.com"], pages: [
    { id: "chapter", pattern: "/novel/([0-9]+)", fields: {
      title: { method: "css", selector: "h1", transforms: [{ transform: "trim" }] },
    } },
  ],
}, null, 2);

test("profile validation catches malformed JSON, regex, CSS and unsupported transforms", async () => {
  for (const [input, cause] of [
    ["{", /JSON|property/i],
    [raw.replace("/novel/([0-9]+)", "("), /regex/],
    [raw.replace('"h1"', '"h1["'), /CSS selector/],
    [raw.replace('"trim"', '"unsupported"'), /unsupported transform/],
  ] as const) {
    const result = validateProfileDraft(input);
    assert.equal(result.valid, false);
    assert.match(result.errors.join(" "), cause);
    await assert.rejects(mockInvoke("save_site_profile", { profileJson: input }), cause);
  }
  assert.equal(validateProfileDraft(raw).valid, true);
  assert.equal(importProfileDraft("\uFEFF" + raw), raw);
});

test("profile export preserves exact JSON and reports prior versions", async () => {
  await mockInvoke("save_site_profile", { profileJson: raw });
  const update = " " + raw.replace("Stage 4 Sample", "Updated sample") + "\n";
  await mockInvoke("save_site_profile", { profileJson: update });
  await mockInvoke("save_site_profile", { profileJson: update });
  const result = await mockInvoke("export_site_profile", { profileId: "stage4-test" }) as ExportedSiteProfile;
  assert.equal(result.rawJson, update);
  assert.equal(result.version, 2);
  assert.deepEqual(result.history.map((entry) => entry.version), [1]);
  assert.equal(validateProfileDraft(result.rawJson).valid, true);
});

const anchor: ProbeResult["position"] = {
  chapterId: "2041", paragraphIndex: 8, charOffset: 3, firstLineSnippet: "Saved line",
  precision: "first-line", direction: "vertical-rl", spreadMode: "single", updatedAt: "2026-12-02T12:00:00Z",
};
const observation = (status: ProviderObservationStatus, pageId = "chapter"): ProbeResult => ({
  status, missingFields: status === "missingFields" ? ["title", "identityKey"] : [],
  canPersistPosition: status === "ready",
  matchedPageId: pageId, url: "https://tw.linovelib.com/novel/9/2041.html",
  pageTitle: "Test", position: anchor,
});

test("all observation statuses expose save eligibility and preserve the previous position on non-reading pages", () => {
  assert.equal(persistablePosition(observation("ready")), anchor);
  assert.match(observationMessage(observation("ready")), /已取得閱讀位置/);
  const cases = [
    ["unmatchedUrl", /網址/], ["missingFields", /title、identityKey/],
    ["authRequired", /登入/], ["positionUnavailable", /無法取得/],
  ] as const;
  for (const [status, message] of cases) {
    const probe = observation(status);
    assert.match(observationMessage(probe), message);
    assert.ok(observationMessage(probe).includes(retainedPosition));
    assert.equal(persistablePosition(probe), undefined);
    const previous = { ...anchor, paragraphIndex: 2 };
    assert.deepEqual(persistablePosition(probe) ?? previous, previous);
  }
  for (const page of ["detail", "catalog"]) {
    const probe = observation("ready", page);
    assert.equal(persistablePosition(probe), undefined);
    assert.ok(observationMessage(probe).includes(retainedPosition));
  }
});

test("a spread decision persists and is scoped to provider, platform and observed mode", async () => {
  const input = { providerId: "kindle-jp", platform: "windows", mode: "paired", accepted: true };
  await mockInvoke("set_provider_spread_acceptance", input);
  const boot = await mockInvoke("get_bootstrap_state", undefined) as BootstrapState;
  assert.equal(findSpreadAcceptance(boot.spreadAcceptances, "kindle-jp", "windows", "paired")?.accepted, true);
  assert.equal(findSpreadAcceptance(boot.spreadAcceptances, "kindle-jp", "windows", "single"), undefined);
  assert.equal(findSpreadAcceptance(boot.spreadAcceptances, "kindle-jp", "android", "paired"), undefined);
  assert.equal(spreadLabel("paired"), "雙頁");
  await mockInvoke("set_provider_spread_acceptance", { ...input, accepted: false });
  const updated = await mockInvoke("get_bootstrap_state", undefined) as BootstrapState;
  assert.equal(findSpreadAcceptance(updated.spreadAcceptances, "kindle-jp", "windows", "paired")?.accepted, false);
});

test("late probe and restore results are discarded across navigation and source changes", async () => {
  const guard = createNavigationGuard();
  const token = guard.capture("book-a");
  let release = () => {};
  const result = new Promise<void>((resolve) => { release = resolve; })
    .then(() => guard.isCurrent(token, "book-a"));
  assert.equal(guard.isCurrent(token, "book-a"), true);
  assert.equal(guard.isCurrent(token, "book-b"), false);
  guard.advance();
  release();
  assert.equal(await result, false);
  assert.equal(guard.isCurrent(guard.capture("book-b"), "book-b"), true);
  const rawSession = guard.capture();
  guard.advance();
  assert.equal(guard.isCurrent(rawSession), false);
});

test("Kindle manual restore carries the saved Location and leaves the previous anchor intact", async () => {
  const source = async () => (await mockInvoke("get_bootstrap_state", undefined) as BootstrapState)
    .works.flatMap((work) => work.editions.flatMap((edition) => edition.sources))
    .find((item) => item.providerId === "kindle-jp")!;
  const before = await source();
  const outcome = await mockInvoke("restore_external_position", { sourceId: before.sourceId }) as RestoreOutcome;
  assert.equal(outcome.method, "manual-prompt");
  assert.equal(outcome.restored, false);
  assert.equal(outcome.kindleLocation, before.position?.kindleLocation);
  assert.deepEqual((await source()).position, before.position);
  const manual = { ...before.position!, kindleLocation: "1800", precision: "manual-location" } as const;
  await mockInvoke("upsert_source_and_position", { input: { ...before, position: manual } });
  const saved = await source();
  assert.equal(saved.title, before.title);
  assert.equal(saved.position?.kindleLocation, "1800");
  assert.equal(saved.position?.precision, "manual-location");
});

test("a valid Kindle-only Location probe is persistable", () => {
  const position = {
    kindleLocation: "1550", precision: "kindle-location", direction: "horizontal-tb",
    spreadMode: "paired", updatedAt: anchor.updatedAt,
  } satisfies ProbeResult["position"];
  const probe = { ...observation("ready", "reader"), position };
  assert.equal(persistablePosition(probe), position);
  for (const kindleLocation of ["", "0", "000", "1550a", " 1550", "\\ddd"]) {
    assert.equal(persistablePosition({ ...probe, position: { ...position, kindleLocation } }), undefined);
  }
});

test("manual Kindle identity requires a complete ASIN in a designated URL token", () => {
  for (const path of ["/?AsIn=b012345678", "/dp/b012345678", "/gp/product/b012345678", "/ebook/b012345678/x"]) {
    assert.equal(kindleAsinFromUrl(new URL(path, "https://read.amazon.co.jp")), "B012345678");
  }
  for (const path of ["/?asin=INVALID", "/?asin=B012345678EXTRA", "/?asin=B012345678%0A",
    "/?redirect=B012345678", "/manga/B012345678", "/dp/B012345678EXTRA"]) {
    assert.equal(kindleAsinFromUrl(new URL(path, "https://read.amazon.co.jp")), undefined);
  }
});

test("detail page metadata observation reports extracted title and author while keeping retained position note", () => {
  const detailProbe: ProbeResult = {
    ...observation("positionUnavailable", "detail"),
    identityKey: "site:bilinovel:2600",
    title: "藥師少女的獨語",
    author: "日向夏",
  };
  const msg = observationMessage(detailProbe);
  assert.match(msg, /已擷取書籍資料：《藥師少女的獨語》（日向夏）/);
  assert.ok(msg.includes(retainedPosition));
  assert.ok(SOURCE_PRESETS.some((p) => p.url === "https://tw.linovelib.com"));
  assert.ok(!SOURCE_PRESETS.some((p) => p.url.includes("m.bilinovel.com")));
});
