import type { AppEvents } from "./ipc";
// In-memory mock of the Stage 1 host. Loaded ONLY outside the Tauri runtime
// (`!("__TAURI_INTERNALS__" in window)`), so `vite dev` / `vite preview` can be inspected.
// Never used inside Tauri: src/ipc.ts always invokes the real commands there.

import bilinovelProfile from "../site-profiles/bilinovel.json" with { type: "json" };
import kindleProfile from "../site-profiles/kindle-jp.json" with { type: "json" };
import { DEV_CHECKS_ENABLED } from "./devChecks.ts";
import { createMockStage3, deduplicateMockPlaceholder, enrichMockPlaceholder, mockRecoveryPreview, removeMockSource } from "./mock-stage3.ts";
import { normalizeShelfTags } from "./shelfTags.ts";
import { validateProfileDraft } from "./stage4-helpers.ts";
import type {
  BatteryStatus,
  DavBinding,
  DebugFeedbackRecord,
  BootstrapState,
  CandidateMatch,
  EditionSummary,
  EpubChapterPayload,
  ExternalReaderNavigatedPayload,
  LocalBookOpenResult,
  LocalInspectionResponse,
  ProbeResult,
  ReadingDirection,
  RestoreOutcome,
  SiteProfileSummary,
  SourcePosition,
  SourceRecord,
  Stage1CheckRecord,
  SyncNowResponse,
  TxtDocumentPayload,
  UpdateCheckResult,
  UpsertSourceInput,
  WorkStatus,
  WorkSummary,
} from "./types";

const now = () => new Date().toISOString();
const SAMPLE_TIME = "2026-12-02T12:00:00.000Z";
let seq = 100;
const id = (prefix: string) => `${prefix}-${(++seq).toString(36)}`;

function summarize(rawJson: string): SiteProfileSummary {
  const p = JSON.parse(rawJson) as { id?: unknown; name?: unknown; hosts?: unknown };
  if (typeof p.id !== "string" || !p.id) throw new Error("規則缺少 id");
  if (typeof p.name !== "string") throw new Error("規則缺少 name");
  if (!Array.isArray(p.hosts) || !p.hosts.every((h) => typeof h === "string")) throw new Error("hosts 必須是字串陣列");
  return { id: p.id, name: p.name, hosts: p.hosts as string[], rawJson };
}

const samplePosition = (over: Partial<SourcePosition>): SourcePosition => ({
  precision: "chapter-only",
  direction: "vertical-rl",
  spreadMode: "unknown",
  updatedAt: SAMPLE_TIME,
  ...over,
});

const state: BootstrapState = {
  appVersion: "0.1.0",
  platform: "browser-preview",
  arch: globalThis.navigator?.userAgent.includes("arm") ? "arm64" : "unknown",
  portable: false,
  dataDir: "（瀏覽器預覽 · 記憶體模擬，重新整理即重設）",
  profiles: [
    summarize(JSON.stringify(bilinovelProfile, null, 2)),
    summarize(JSON.stringify(kindleProfile, null, 2)),
  ],
  stage1Checks: [],
  spreadAcceptances: [],
  debugFeedback: [],
  settings: {
    fontSize: 19,
    fontFamily: "serif",
    hudEnabled: true,
    hudMetrics: ["clock", "continuousTime"],
    remindersEnabled: true,
    restReminderMinutes: 45,
  },
  works: [
    {
      workId: "w-sample-local-epub",
      title: "沿岸夜車",
      author: "夏目遙",
      status: "reading",
      lastReadSourceId: "s-sample-local-epub",
      lastReadAt: SAMPLE_TIME,
      editions: [
        {
          editionId: "e-sample-local-epub",
          workId: "w-sample-local-epub",
          label: "繁體中文版",
          sources: [
            {
              sourceId: "s-sample-local-epub",
              editionId: "e-sample-local-epub",
              workId: "w-sample-local-epub",
              providerId: "local-epub",
              identityKey: "isbn:9789860000012",
              title: "沿岸夜車",
              author: "夏目遙",
              url: "sample://coastal-night-train.epub",
              language: "zh-Hant",
              fileHash: "mock-hash-epub-1",
              fileSize: 24576,
              editionLabel: "繁體中文版",
              detectedDirection: "vertical-rl",
              directionPref: "vertical-rl",
              position: samplePosition({
                chapterId: "0",
                chapterTitle: "第一章　燈塔後的站牌",
                paragraphIndex: 0,
                charOffset: 0,
                firstLineSnippet: "海風在十一點過後變得安靜，站牌下的影子被月光拉得很長。",
                precision: "epub-cfi",
                contentHash: "mock-hash-epub-1",
              }),
            },
          ],
        },
      ],
    },
    {
      workId: "w-sample-bili",
      title: "樣本 · Bilinovel 作品 9",
      author: "樣本作者",
      status: "reading",
      lastReadSourceId: "s-sample-bili",
      lastReadAt: SAMPLE_TIME,
      editions: [
        {
          editionId: "e-sample-bili",
          workId: "w-sample-bili",
          label: "原版",
          sources: [
            {
              sourceId: "s-sample-bili",
              editionId: "e-sample-bili",
              workId: "w-sample-bili",
              providerId: "bilinovel",
              identityKey: "site:bilinovel:9",
              title: "樣本 · Bilinovel 作品 9",
              author: "樣本作者",
              url: "https://www.bilinovel.net/novel/9.html",
              language: "zh-Hant",
              directionPref: "vertical-rl",
              position: samplePosition({
                chapterId: "2041",
                chapterTitle: "第一章",
                url: "https://www.bilinovel.net/novel/9/2041.html",
                paragraphIndex: 12,
                charOffset: 0,
                firstLineSnippet: "船靠岸時，來接她的只有一隻灰鳥。",
                precision: "first-line",
              }),
            },
          ],
        },
      ],
    },
    {
      workId: "w-sample-kindle",
      title: "サンプル · Kindle 作品",
      author: "サンプル著者",
      status: "unread",
      lastReadSourceId: null,
      lastReadAt: null,
      editions: [
        {
          editionId: "e-sample-kindle",
          workId: "w-sample-kindle",
          label: "日文版",
          sources: [
            {
              sourceId: "s-sample-kindle",
              editionId: "e-sample-kindle",
              workId: "w-sample-kindle",
              providerId: "kindle-jp",
              identityKey: "kindle-jp:B0SAMPLE01",
              title: "サンプル · Kindle 作品",
              author: "サンプル著者",
              url: "https://read.amazon.co.jp/?asin=B0SAMPLE01",
              language: "ja",
              directionPref: "vertical-rl",
              position: samplePosition({
                kindleLocation: "1234",
                precision: "kindle-location",
                spreadMode: "paired",
                url: "https://read.amazon.co.jp/?asin=B0SAMPLE01",
              }),
            },
          ],
        },
      ],
    },
  ],
};

const profileHistory = new Map<string, { version: number; savedAt: string; rawJson: string }[]>();
let currentUrl = "";
const listeners = new Set<(p: ExternalReaderNavigatedPayload) => void>();

function emitNavigated(url: string, pageTitle: string | null) {
  for (const cb of listeners) cb({ url, pageTitle });
}

export function mockListen(cb: (p: ExternalReaderNavigatedPayload) => void): () => void {
  listeners.add(cb);
  return () => listeners.delete(cb);
}

const clone = <T>(v: T): T => structuredClone(v);
const allSources = () => state.works.flatMap((w) => w.editions.flatMap((e) => e.sources));
const findSource = (sourceId: string) => allSources().find((s) => s.sourceId === sourceId);
const findWork = (workId: string) => state.works.find((w) => w.workId === workId);
const seriesById = new Map<string, { name: string; tags: string[] }>();

function findSeriesByName(name: string): string | undefined {
  const clean = name.trim();
  for (const [sid, entry] of seriesById.entries()) {
    if (entry.name === clean) return sid;
  }
  return undefined;
}

function syncSeriesViews() {
  for (const member of state.works) {
    if (member.seriesId && seriesById.has(member.seriesId)) {
      const entry = seriesById.get(member.seriesId)!;
      member.seriesName = entry.name;
      member.seriesTags = entry.tags.length ? [...entry.tags] : undefined;
    } else {
      member.seriesId = null;
      member.seriesTags = undefined;
    }
  }
}

function pruneMockSeries(seriesId: string | null | undefined) {
  if (!seriesId) return;
  if (!state.works.some((w) => w.seriesId === seriesId)) {
    seriesById.delete(seriesId);
  }
}

function assignMockWorkSeries(work: WorkSummary, rawSeriesName: string) {
  const clean = rawSeriesName.trim();
  const oldSid = work.seriesId ?? null;
  if (!clean) {
    work.seriesId = null;
    work.seriesName = null;
    work.seriesTags = undefined;
    pruneMockSeries(oldSid);
    return;
  }
  const existingSid = findSeriesByName(clean);
  if (existingSid) {
    work.seriesId = existingSid;
    work.seriesName = clean;
    if (oldSid && oldSid !== existingSid) pruneMockSeries(oldSid);
    syncSeriesViews();
    return;
  }
  if (oldSid && state.works.filter((w) => w.seriesId === oldSid).length === 1) {
    const entry = seriesById.get(oldSid);
    if (entry) {
      entry.name = clean;
      syncSeriesViews();
      return;
    }
  }
  const newSid = id("series");
  seriesById.set(newSid, { name: clean, tags: [] });
  work.seriesId = newSid;
  work.seriesName = clean;
  pruneMockSeries(oldSid);
  syncSeriesViews();
}

const stage3 = createMockStage3(() => state.works, async (path) => {
  const response = await mockInvoke("inspect_local_file", { path }) as LocalInspectionResponse;
  response.candidates = await mockInvoke("match_local_candidates", response.inspection) as CandidateMatch[];
  return response;
}, () => state.settings, (next) => { state.settings = clone(next); });
export const mockListenBookCacheProgress = stage3.listen;
export const mockSetRemotePosition = stage3.setRemotePosition;

const missingSample = clone(findSource("s-sample-local-epub")!);
Object.assign(missingSample, {
  sourceId: "s-sample-missing", title: "遠端 · 沿岸夜車", url: "",
  contentMissing: true, davHref: "coastal-night-train.epub",
});
newWorkFor(missingSample, "reading");
newWorkFor({
  ...clone(missingSample),
  sourceId: "s-sample-missing-local",
  title: "遠端 · 待連結書檔",
  davHref: null,
}, "reading");

function newWorkFor(src: SourceRecord, status: WorkStatus): WorkSummary {
  const workId = id("w");
  const editionId = id("e");
  src.workId = workId;
  src.editionId = editionId;
  const work: WorkSummary = {
    workId,
    title: src.title,
    author: src.author,
    status,
    editions: [{ editionId, workId, label: src.language ? `原版 · ${src.language}` : "原版", sources: [src] }],
    lastReadSourceId: src.position ? src.sourceId : null,
    lastReadAt: src.position?.updatedAt ?? null,
  };
  state.works.push(work);
  return work;
}

const RANK: Record<WorkStatus, number> = { unread: 0, reading: 1, read: 2 };

function upsert(input: UpsertSourceInput): WorkSummary[] {
  let src = (input.sourceId && findSource(input.sourceId)) || allSources().find((s) => s.identityKey === input.identityKey);
  const prevStatus: WorkStatus = (src && findWork(src.workId)?.status) || "unread";
    if (!src) {
    src = {
      sourceId: id("s"),
      editionId: "",
      workId: "",
      providerId: input.providerId,
      identityKey: input.identityKey,
      title: input.title,
      author: input.author,
      url: input.url,
      language: input.language ?? null,
      fileHash: input.fileHash ?? null,
      fileSize: input.fileSize ?? null,
      editionLabel: input.editionLabel ?? null,
      detectedDirection: input.detectedDirection ?? null,
      directionPref: input.directionPref ?? "vertical-rl",
      pageTurnDirection: input.pageTurnDirection ?? "auto",
      position: input.position ?? null,
    };
  } else {
    Object.assign(src, {
      providerId: input.providerId,
      identityKey: input.identityKey,
      title: input.title || src.title,
      author: input.author || src.author,
      url: input.url || src.url,
      language: input.language ?? src.language,
      fileHash: input.fileHash ?? src.fileHash,
      fileSize: input.fileSize ?? src.fileSize,
      editionLabel: input.editionLabel ?? src.editionLabel,
      detectedDirection: input.detectedDirection ?? src.detectedDirection,
      directionPref: input.directionPref ?? src.directionPref,
      pageTurnDirection: input.pageTurnDirection ?? src.pageTurnDirection ?? "auto",
      position: input.position ?? src.position,
    });
  }

  const target = input.targetWorkId ? findWork(input.targetWorkId) : undefined;
  const relocate = !!target && !!input.relation && input.relation !== "separate" && target.workId !== src.workId;
  if (!src.workId || relocate) {
    if (src.workId) removeMockSource(state.works, src, target);
    if (target && input.relation && input.relation !== "separate") {
      const status = RANK[target.status] >= RANK[prevStatus] ? target.status : prevStatus;
      target.status = status;
      src.workId = target.workId;
      if (input.relation === "same-edition") {
        const edition = target.editions[0]!;
        src.editionId = edition.editionId;
        edition.sources.push(src);
      } else {
        const edition: EditionSummary = {
          editionId: id("e"),
          workId: target.workId,
          label: src.language ? `譯本 · ${src.language}` : `另一版本 · ${src.providerId}`,
          sources: [src],
        };
        src.editionId = edition.editionId;
        target.editions.push(edition);
      }
    } else {
      newWorkFor(src, prevStatus);
    }
  }
  const work = findWork(src.workId)!;
  if (input.seriesName?.trim() && !work.seriesId) {
    assignMockWorkSeries(work, input.seriesName);
  }
  if (input.volumeNumber?.trim()) work.volumeNumber = input.volumeNumber.trim();
  if (work.status === "unread") work.status = "reading";
  if (src.position) {
    work.lastReadSourceId = src.sourceId;
    work.lastReadAt = src.position.updatedAt;
  }
  return clone(state.works);
}

// --- Minimal rule evaluator (mock of reader-core rules::evaluate_html) -------------------------

interface FieldRule {
  method?: string;
  selector?: string;
  attribute?: string;
  many?: boolean;
  required?: boolean;
  value?: string;
  pattern?: string;
  capture?: string;
  transforms?: { transform: string; separator?: string; pattern?: string; value?: string }[];
}
interface PageRule {
  id: string;
  support?: string;
  pattern?: string;
  fields?: Record<string, FieldRule>;
  conditions?: { selector: string; pattern: string; message?: string }[];
}

function evaluate(profileJson: string, url: string, html: string): ProbeResult {
  const validation = validateProfileDraft(profileJson);
  if (!validation.valid) throw new Error(validation.errors.join("\n"));
  const profile = JSON.parse(profileJson) as { id: string; enabled?: boolean; hosts: string[]; pages?: PageRule[] };
  const u = new URL(url);

  const doc = new DOMParser().parseFromString(html, "text/html");
  let captures: Record<string, string> = {};
  const host = u.hostname.replace(/^www\./, "");
  const supported = profile.enabled !== false && (profile.hosts.some((item) => item.trim().toLowerCase().replace(/^www\./, "") === host)
    || (profile.id === "bilinovel" && host === "bilinovel.com"));
  const page = supported ? (profile.pages ?? []).find((p) => {
    if (!p.pattern || p.support === "unsupported") return false;
    const m = new RegExp(p.pattern).exec(url);
    if (m) captures = { ...(m.groups ?? {}) };
    return !!m;
  }) : undefined;
  const base: ProbeResult = {
    status: "positionUnavailable", missingFields: [], canPersistPosition: false,
    url,
    pageTitle: doc.title || "",
    matchedPageId: page?.id ?? null,
    position: samplePosition({ url, precision: "chapter-only" }),
  };
  if (/\/(login|signin|sign-in)(?:\/|$)/i.test(u.pathname)
    || doc.querySelector("form#ap_signin_form, #challenge-form, #captcha-form, form[action*='/login']")) {
    return { ...base, status: "authRequired", diagnosticMessage: "Sign-in or browser verification is required." };
  }
  if (supported && profile.id === "kindle-jp" && host === "read.amazon.co.jp") {
    const asin = (u.searchParams.get("asin") ?? u.searchParams.get("ASIN")
      ?? doc.querySelector("[data-asin]")?.getAttribute("data-asin") ?? "").toUpperCase();
    const identity = /^[A-Z0-9]{10}$/.test(asin) ? "kindle-jp:" + asin : null;
    const text = doc.body.textContent ?? "";
    const match = /(?:Location|Loc\.?|位置(?:\s*No\.?)?)\s*(\d+)(?:\s*(?:of|\/|／)\s*(\d+))?/i.exec(text);
    const percent = Number(/\b(\d{1,3})\s*%/.exec(text)?.[1]);
    const mode = doc.querySelector("[data-spread]")?.getAttribute("data-spread");
    const columns = doc.querySelectorAll(".kr-column, .kindleReader_page, .page-column").length;
    const spreadMode = ["paired", "two-page", "2"].includes(mode ?? "") ? "paired"
      : ["single", "one-page", "1"].includes(mode ?? "") ? "single"
      : columns > 1 ? "paired" : columns === 1 ? "single" : "unknown";
    const ready = !!identity && !!match?.[1];
    return {
      ...base, matchedPageId: "reader", identityKey: identity, workIdFromSite: identity ? asin : null,
      title: doc.querySelector("#kindleReader_bookTitle, [data-testid='book-title']")?.textContent?.trim() || doc.title,
      author: doc.querySelector("#kindleReader_bookAuthor, [data-testid='book-author']")?.textContent?.trim(),
      status: ready ? "ready" : "positionUnavailable", canPersistPosition: ready,
      locationTotal: match?.[2] ? Number(match[2]) : null, progressPercent: percent <= 100 ? percent : null,
      position: samplePosition({ url, kindleLocation: match?.[1], spreadMode, precision: ready ? "kindle-location" : "chapter-only" }),
    };
  }
  if (!page) return { ...base, status: "unmatchedUrl", diagnosticMessage: "No page rule matched the URL." };
  const vars: Record<string, string> = { scheme: u.protocol.replace(":", ""), host: u.host, path: u.pathname, ...captures };
  const out: Record<string, string> = {};
  const missingFields: string[] = [];
  const fields = Object.entries(page.fields ?? {}).sort(([, a], [, b]) =>
    Number(a.method === "template") - Number(b.method === "template"));
  for (const [name, rule] of fields) {
    let values: string[] = [];
    if (rule.method === "css" && rule.selector) {
      const nodes = rule.many ? Array.from(doc.querySelectorAll(rule.selector)) : [doc.querySelector(rule.selector)].filter(Boolean);
      values = nodes.map((n) => (rule.attribute ? n!.getAttribute(rule.attribute) ?? "" : n!.textContent ?? ""));
    } else if (rule.method === "template" && rule.value) {
      values = [rule.value.replace(/\{(\w+)\}/g, (_, k: string) => vars[k] ?? "")];
    } else if (rule.method === "url" && rule.pattern) {
      const m = new RegExp(rule.pattern).exec(url);
      const v = m?.groups?.[rule.capture ?? ""] ?? m?.[1];
      values = v ? [v] : [];
    }
    for (const t of rule.transforms ?? []) {
      if (t.transform === "trim") values = values.map((v) => v.trim());
      else if (t.transform === "split") values = values.flatMap((v) => v.split(t.separator ?? ","));
      else if (t.transform === "replace" && t.pattern) values = values.map((v) => v.replace(new RegExp(t.pattern!), t.value ?? ""));
      else if (t.transform === "resolveUrl") values = values.map((v) => new URL(v, url).href);
    }
    values = values.filter((v) => v !== "");
    if (rule.required && values.length === 0) missingFields.push(name);
    if (values.length) vars[name] = out[name] = values.join("、");
  }
  let restrictedMessage: string | null = null;
  for (const c of page.conditions ?? []) {
    const text = doc.querySelector(c.selector)?.textContent ?? "";
    if (new RegExp(c.pattern).test(text)) restrictedMessage = c.message ?? "受限頁面";
  }
  const workId = out.workId ?? out.productId ?? captures.workId ?? captures.productId ?? null;
  if (page.id === "detail" || page.id === "chapter") {
    if (!workId) missingFields.push("identityKey");
    if (!out.title) missingFields.push("title");
  }
  const snippet = page.id === "chapter"
    ? doc.querySelector("#acontent p, .chapter-content p, #nr1 p, article p")?.textContent?.trim() : null;
  const chapterId = out.chapterId ?? captures.chapterId ?? null;
  const status = restrictedMessage ? "authRequired" : missingFields.length ? "missingFields"
    : snippet && chapterId ? "ready" : "positionUnavailable";
  return {
    ...base, status, canPersistPosition: status === "ready",
    missingFields: status === "missingFields" ? [...new Set(missingFields)].sort() : [],
    diagnosticMessage: restrictedMessage,
    restrictedMessage,
    workIdFromSite: workId,
    identityKey: workId ? (profile.id === "kindle-jp" ? `kindle-jp:${workId}` : `site:${profile.id}:${workId}`) : null,
    title: out.title ?? null,
    author: out.author ?? null,
    position: samplePosition({
      url,
      chapterId,
      paragraphIndex: snippet ? 0 : null,
      charOffset: snippet ? 0 : null,
      firstLineSnippet: snippet ? [...snippet].slice(0, 24).join("") : null,
      spreadMode: snippet ? "single" : "unknown",
      chapterTitle: page.id === "chapter" ? out.title ?? null : null,
      precision: "chapter-only",
    }),
  };
}

function currentHtml() {
  const url = new URL(currentUrl || "about:blank");
  if (url.hostname === "read.amazon.co.jp") {
    const spread = url.searchParams.get("spread") === "single" ? "single" : "paired";
    return '<title>Kindle Cloud Reader</title><main data-spread="' + spread
      + '"><h1 id="kindleReader_bookTitle">サンプル · Kindle 作品</h1>'
      + (url.searchParams.has("noLocation") ? "" : "<footer>Location 1240 of 3800 ? 32%</footer>") + "</main>";
  }
  if (url.searchParams.has("missing")) return "<title>樣本</title>";
  if (/\/novel\/\d+\/\d+\.html/.test(url.pathname)) {
    return '<h1 id="atitle">第一章</h1><article id="acontent"><p>船靠岸時，來接她的只有一隻灰鳥。</p></article>';
  }
  if (/\/novel\/\d+\.html/.test(url.pathname)) {
    return '<h1 class="book-title">Bilinovel 樣本</h1><span class="authorname">樣本作者</span>';
  }
  if (/\/(dp|gp\/product)\//.test(url.pathname)) return '<h1 id="productTitle">Kindle 樣本</h1>';
  return "<title>外部頁面（模擬）</title>";
}

function probeCurrent(providerId: string): ProbeResult {
  const profile = state.profiles.find((item) => item.id === providerId);
  const url = currentUrl || "about:blank";
  if (profile) return evaluate(profile.rawJson, url, currentHtml());
  return {
    url, pageTitle: "外部頁面（模擬）", status: "unmatchedUrl",
    missingFields: [], canPersistPosition: false, position: samplePosition({ url }),
  };
}

function restore(sourceId: string): RestoreOutcome {
  const src = findSource(sourceId);
  if (!src) throw new Error(`找不到來源 ${sourceId}`);
  const pos = src.position;
  const targetUrl = pos?.url || src.url;
  if (currentUrl !== targetUrl) {
    currentUrl = targetUrl;
    emitNavigated(targetUrl, src.title);
  }
  if (!pos) return { restored: false, method: "url-only", targetUrl, detail: "未有已存位置，只開啟來源網址。" };
  if (pos.kindleLocation) {
    return { restored: false, method: "manual-prompt", targetUrl, kindleLocation: pos.kindleLocation, detail: `Kindle 頁面未接受自動跳轉，請在 Kindle 選單手動前往 Location ${pos.kindleLocation}。` };
  }
  if (pos.firstLineSnippet) return { restored: true, method: "first-line-dom", verifiedSnippet: true, targetUrl, detail: `已捲到首行「${pos.firstLineSnippet.slice(0, 16)}」。` };
  return { restored: true, method: "url-only", targetUrl, detail: "已開啟章節網址。" };
}

function mockPdfBytes(): ArrayBuffer {
  const stream = "BT /F1 22 Tf 48 720 Td (Shuyu - WebDAV sample) Tj ET\n";
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    `<< /Length ${stream.length} >>\nstream\n${stream}endstream`,
  ];
  let pdf = "%PDF-1.4\n";
  const offsets = objects.map((body, index) => {
    const offset = pdf.length;
    pdf += `${index + 1} 0 obj\n${body}\nendobj\n`;
    return offset;
  });
  const xref = pdf.length;
  pdf += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  for (const offset of offsets) pdf += `${String(offset).padStart(10, "0")} 00000 n \n`;
  pdf += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return new TextEncoder().encode(pdf).buffer;
}

let mockFeedbackAll: DebugFeedbackRecord[] = [];
let mockFeedbackSeq = 0;

function activeMockFeedback(): DebugFeedbackRecord[] {
  return clone(
    mockFeedbackAll
      .filter((item) => !item.deletedAt)
      .sort((a, b) => a.createdAt.localeCompare(b.createdAt) || a.id.localeCompare(b.id)),
  );
}

function nextMockIso(): string {
  mockFeedbackSeq += 1;
  return new Date(Date.now() + mockFeedbackSeq).toISOString();
}

export async function mockInvoke(cmd: string, args: any): Promise<unknown> {
  await new Promise((r) => setTimeout(r, 60));
  switch (cmd) {
    case "list_webdav_configs": return stage3.listAccounts(args?.purpose);
    case "get_webdav_config": return stage3.getAccount(args.accountId);
    case "save_webdav_config": return stage3.saveAccount(args.input);
    case "test_webdav_connection": return stage3.testConnection(args.accountId);
    case "list_webdav_directory": return stage3.listDirectory(args.accountId, args.href);
    case "get_cached_webdav_directory": return stage3.getCachedDirectory(args.accountId, args.href);
    case "batch_import_webdav_records": return stage3.batchImport(args.accountId, args.dirHref, args.entries, args.expectedGeneration);
    case "cache_webdav_book": return stage3.cacheBook(args);
    case "get_book_cache_status": return stage3.getBookCacheStatus();
    case "set_book_cache_limit": return stage3.setBookCacheLimit(args.maxBytes ?? null, args.activeSourceId ?? null);
    case "clear_book_cache_entry": return stage3.clearBookCacheEntry(args.accountId, args.href, args.activeSourceId ?? null);
    case "clear_all_book_cache": return stage3.clearAllBookCache(args.activeSourceId ?? null);
    case "clear_source_cache": return stage3.clearSourceCache(args.sourceId, args.activeSourceId ?? null);
    case "delete_source": return stage3.deleteSource(args.sourceId, args.activeSourceId ?? null);
    case "delete_work": return stage3.deleteWork(args.workId, args.activeSourceId ?? null);
    case "get_sync_state": return stage3.summary(args.targetId);
    case "set_sync_offline": return stage3.setOffline(args.offline, args.targetId ?? undefined);
    case "set_sync_schema_version": return stage3.setSchemaVersion(args.schemaVersion, args.targetId ?? undefined);
    case "sync_now": {
      const response: SyncNowResponse = stage3.sync(args);
      if (DEV_CHECKS_ENABLED) {
        try {
          const checksOutcome = stage3.syncManualChecks(args, state.stage1Checks, state.spreadAcceptances);
          state.stage1Checks = clone(checksOutcome.stage1Checks);
          state.spreadAcceptances = clone(checksOutcome.spreadAcceptances);
          response.stage1Checks = clone(checksOutcome.stage1Checks);
          response.spreadAcceptances = clone(checksOutcome.spreadAcceptances);
          response.manualChecksSync = {
            remotePath: checksOutcome.remotePath,
            revision: checksOutcome.revision,
            syncedAt: checksOutcome.syncedAt,
            uploaded: checksOutcome.uploaded,
          };
        } catch {
          // Dev sidecar sync failure never blocks core progress sync.
        }
        try {
          const fbOutcome = stage3.syncDebugFeedback(args, mockFeedbackAll);
          mockFeedbackAll = stage3.getMergedDebugFeedbackAll(args);
          state.debugFeedback = clone(fbOutcome.items);
          response.debugFeedback = clone(fbOutcome.items);
          response.feedbackSync = {
            remotePath: fbOutcome.remotePath,
            revision: fbOutcome.revision,
            syncedAt: fbOutcome.syncedAt,
            uploaded: fbOutcome.uploaded,
          };
        } catch {
          // Dev sidecar sync failure never blocks core progress sync.
        }
      }
      return response;
    }
    case "upgrade_sync_schema_v2": return stage3.upgradeSchemaV2(args);
    case "sync_manual_checks": {
      const outcome = stage3.syncManualChecks(args, state.stage1Checks, state.spreadAcceptances);
      state.stage1Checks = clone(outcome.stage1Checks);
      state.spreadAcceptances = clone(outcome.spreadAcceptances);
      return outcome;
    }
    case "add_debug_feedback": {
      const text = String(args.text ?? "").trim();
      if (text) {
        const now = nextMockIso();
        const id = (typeof args.id === "string" && args.id.trim()) || `fb-${Date.now()}-${mockFeedbackSeq}`;
        if (!mockFeedbackAll.some((item) => item.id === id)) {
          mockFeedbackAll.push({ id, text, createdAt: now, updatedAt: now, deletedAt: null });
        }
      }
      state.debugFeedback = activeMockFeedback();
      return clone(state.debugFeedback);
    }
    case "remove_debug_feedback": {
      const id = String(args.id ?? "").trim();
      const now = nextMockIso();
      for (const item of mockFeedbackAll) {
        if (item.id === id && !item.deletedAt) {
          item.deletedAt = now;
          item.updatedAt = now;
        }
      }
      state.debugFeedback = activeMockFeedback();
      return clone(state.debugFeedback);
    }
    case "clear_debug_feedback": {
      const targetIds = Array.isArray(args.ids) ? new Set(args.ids.map(String)) : null;
      const now = nextMockIso();
      for (const item of mockFeedbackAll) {
        if (!item.deletedAt && (!targetIds || targetIds.has(item.id))) {
          item.deletedAt = now;
          item.updatedAt = now;
        }
      }
      state.debugFeedback = activeMockFeedback();
      return clone(state.debugFeedback);
    }
    case "sync_debug_feedback": {
      const outcome = stage3.syncDebugFeedback(args, mockFeedbackAll);
      mockFeedbackAll = stage3.getMergedDebugFeedbackAll(args);
      state.debugFeedback = clone(outcome.items);
      return outcome;
    }
    case "resolve_sync_conflict": return stage3.resolve(args.targetId, args.conflictId, args.revision, args.choice);
    case "get_bootstrap_state":
      return clone(state);
    case "save_reader_settings": {
      const raw = args.settings;
      const deduped: NonNullable<typeof raw.hudMetrics> = [];
      for (const m of raw.hudMetrics ?? ["clock", "continuousTime"]) {
        if (!deduped.includes(m)) {
          deduped.push(m);
          if (deduped.length === 2) break;
        }
      }
      state.settings = {
        ...raw,
        fontSize: Math.max(14, Math.min(28, raw.fontSize)),
        hudEnabled: raw.hudEnabled ?? true,
        hudMetrics: deduped,
        remindersEnabled: raw.remindersEnabled ?? true,
        restReminderMinutes: Math.max(0, Math.min(180, raw.restReminderMinutes ?? 45)),
      };
      return clone(state);
    }
    case "get_battery_status": {
      const nav = globalThis.navigator as (Navigator & {
        getBattery?: () => Promise<{ level: number; charging: boolean }>;
      }) | undefined;
      if (typeof nav?.getBattery === "function") {
        try {
          const b = await nav.getBattery();
          const result: BatteryStatus = {
            levelPercent: Number.isFinite(b.level) ? Math.max(0, Math.min(100, Math.round(b.level * 100))) : null,
            charging: typeof b.charging === "boolean" ? b.charging : null,
          };
          return result;
        } catch {
          // Fall through to unavailable
        }
      }
      return { levelPercent: null, charging: null } satisfies BatteryStatus;
    }
    case "save_work_cover": {
      const work = state.works.find((item) => item.workId === args.workId);
      if (work) work.coverDataUrl = args.coverDataUrl;
      return clone(state.works);
    }
    case "validate_site_profile": return validateProfileDraft(args.profileJson);
    case "export_site_profile": {
      const profile = state.profiles.find((item) => item.id === args.profileId);
      if (!profile) throw new Error("找不到網站規則");
      const history = (profileHistory.get(profile.id) ?? []).map(({ version, savedAt }) => ({ version, savedAt }));
      return { profileId: profile.id, name: profile.name, rawJson: profile.rawJson, version: history.length + 1, history };
    }
    case "test_live_site_profile":
      if (!currentUrl) throw new Error("未開啟外部閱讀器");
      return evaluate(args.profileJson, currentUrl, currentHtml());
    case "set_provider_spread_acceptance": {
      const { providerId, platform, mode, accepted } = args;
      const remaining = state.spreadAcceptances.filter((entry) =>
        entry.providerId !== providerId || entry.platform !== platform || entry.mode !== mode);
      state.spreadAcceptances = [...remaining, { providerId, platform, mode, accepted, updatedAt: SAMPLE_TIME }];
      return clone(state.spreadAcceptances);
    }
    case "save_site_profile": {
      const validation = validateProfileDraft(args.profileJson);
      if (!validation.valid) throw new Error(validation.errors.join("\n"));
      const summary = summarize(args.profileJson);
      const previous = state.profiles.find((item) => item.id === summary.id);
      if (previous && previous.rawJson !== summary.rawJson) {
        const history = profileHistory.get(summary.id) ?? [];
        profileHistory.set(summary.id, [...history, { version: history.length + 1, savedAt: SAMPLE_TIME, rawJson: previous.rawJson }]);
      }
      state.profiles = [...state.profiles.filter((p) => p.id !== summary.id), summary];
      return clone(summary);
    }
    case "test_site_profile":
      return evaluate(args.profileJson, args.url, args.html);
    case "open_external_reader":
      currentUrl = args.url;
      setTimeout(() => { if (currentUrl === args.url) emitNavigated(args.url, null); }, 200);
      return { activeUrl: args.url };
    case "set_external_reader_visible":
      console.debug("[mock] set_external_reader_visible", args);
      return undefined;
    case "external_reader_back":
      return { handled: mockBackHistory.shift() ?? false };
    case "finish_system_back":
      return;
    case "finish_app_close":
      return;
    case "set_reading_mode":
      return;
    case "take_pending_open_file":
      return null;
    case "close_external_reader":
      currentUrl = "";
      return undefined;
    case "probe_external_page":
      return probeCurrent(args.providerId);
    case "upsert_source_and_position": {
      const input = args.input as UpsertSourceInput;
      const binding = args.davBinding as DavBinding | undefined;
      const result = upsert(input);
      if (!binding) return result;
      const source = allSources().find((item) => item.sourceId === input.sourceId)
        ?? allSources().find((item) => item.identityKey === input.identityKey && item.providerId === input.providerId)
        ?? allSources().find((item) => item.url === input.url && item.providerId === input.providerId);
      if (!source) throw new Error("[notFound] 找不到來源。");
      Object.assign(source, { davAccountId: binding.accountId, davHref: binding.href, contentMissing: false });
      return clone(state.works);
    }
    case "restore_external_position":
      return restore(args.sourceId);
    case "update_work_details": {
      const title = String(args.title ?? "").trim();
      if (!title) throw new Error("Work title must not be blank");
      const work = findWork(args.workId);
      if (!work) throw new Error("找不到作品");
      if (args.status !== undefined && args.status !== null) {
        if (!["unread", "reading", "read"].includes(args.status)) {
          throw new Error(`Invalid enum value '${String(args.status)}' for WorkStatus`);
        }
        work.status = args.status;
      }
      work.title = title;
      work.author = String(args.author ?? "").trim();
      assignMockWorkSeries(work, String(args.seriesName ?? ""));
      work.volumeNumber = String(args.volumeNumber ?? "").trim() || null;
      return clone(state.works);
    }
    case "rename_series": {
      const sid = String(args.seriesId ?? "").trim();
      const newName = String(args.name ?? "").trim();
      if (!newName) throw new Error("[blankSeriesName] Series name must not be blank");
      const entry = seriesById.get(sid);
      if (!entry) throw new Error("找不到系列");
      const existingTarget = findSeriesByName(newName);
      if (existingTarget && existingTarget !== sid) {
        const target = seriesById.get(existingTarget)!;
        target.tags = normalizeShelfTags([...target.tags, ...entry.tags]);
        for (const member of state.works) {
          if (member.seriesId === sid) member.seriesId = existingTarget;
        }
        seriesById.delete(sid);
      } else {
        entry.name = newName;
      }
      syncSeriesViews();
      return clone(state.works);
    }
    case "set_shelf_tags": {
      const work = findWork(args.workId);
      if (!work) throw new Error("找不到作品");
      const tags = normalizeShelfTags(args.tags);
      if (typeof args.scope?.seriesId === "string") {
        const sid = args.scope.seriesId.trim();
        const entry = seriesById.get(sid);
        if (!entry || work.seriesId !== sid) throw new Error("找不到系列");
        entry.tags = tags;
        syncSeriesViews();
      } else if (args.scope === "volume") {
        work.volumeTags = tags.length ? tags : undefined;
      } else {
        throw new Error("無效的標籤範圍");
      }
      return clone(state.works);
    }
    case "set_work_status": {
      const w = findWork(args.workId);
      if (!w) throw new Error("找不到作品");
      w.status = args.status;
      return clone(state.works);
    }
    case "detach_source": {
      const src = findSource(args.sourceId);
      if (!src) throw new Error("找不到來源");
      const oldWork = findWork(src.workId);
      const status = oldWork?.status ?? "unread";
      const oldSid = oldWork?.seriesId;
      const replacement = newWorkFor({ ...src }, status);
      const detachedSrc = replacement.editions[0]!.sources[0]!;
      removeMockSource(state.works, src, replacement);
      detachedSrc.workId = replacement.workId;
      detachedSrc.editionId = replacement.editions[0]!.editionId;
      pruneMockSeries(oldSid);
      return clone(state.works);
    }
    case "save_stage1_check": {
      const rec: Stage1CheckRecord = { ...args, observedAt: now() };
      state.stage1Checks = [
        ...state.stage1Checks.filter(
          (c) => !(c.platform === rec.platform && c.providerId === rec.providerId && c.capability === rec.capability),
        ),
        rec,
      ];
      return clone(state.stage1Checks);
    }
    case "pick_local_book_file":
      return null;
    case "import_local_file_bytes":
    case "inspect_local_file": {
      const fileName = String(args.displayName || args.fileName || args.path || "sample.txt").split(/[\\/]/).pop() || "sample.txt";
      const ext = fileName.split(".").pop()?.toLowerCase() || "txt";
      if (ext !== "epub" && ext !== "pdf" && ext !== "txt") {
        throw new Error("[unsupportedFormat] 請選擇 EPUB、PDF 或 TXT。");
      }
      const format = ext;
      const resp: LocalInspectionResponse = {
        inspection: {
          format,
          providerId: `local-${format}`,
          filePath: args.path || `mock://${fileName}`,
          fileName,
          fileHash: `mock-hash-${fileName}`,
          fileSize: 12345,
          title: format === "txt" ? null : fileName.replace(/\.[^.]+$/, ""),
          author: format === "txt" ? null : "樣本作者",
          language: format === "epub" ? "zh-Hant" : null,
          editionLabel: null,
          identityKey: format === "epub" ? "isbn:9789860000012" : null,
          identifierQuality: format === "epub" ? "isbn" : format === "txt" ? "manual" : "none",
          rawIdentifiers: format === "epub" ? ["9789860000012"] : [],
          detectedDirection: format === "epub" ? "vertical-rl" : null,
          metadataIncomplete: format !== "epub",
          encoding: format === "txt" ? "UTF-8" : null,
          pageCount: format === "pdf" ? 1 : null,
          chapterCount: format === "epub" ? 2 : null,
          totalChars: format === "txt" ? 1200 : null,
        },
        candidates: [],
      };
      return resp;
    }
    case "match_local_candidates": {
      const norm = (s: string) => s.trim().toLowerCase();
      const needle = norm(String(args.title || ""));
      const matches: CandidateMatch[] = [];
      for (const src of allSources()) {
        if (src.providerId !== args.providerId) continue;
        const exactHash = args.fileHash && src.fileHash === args.fileHash;
        if (!exactHash && (!args.identityKey || src.identityKey !== args.identityKey)) continue;
        matches.push({
          kind: exactHash ? "exact-source-hash" : "exact-identity-key",
          workId: src.workId, workTitle: src.title, workAuthor: src.author,
          editionId: src.editionId, editionLabel: src.editionLabel,
          sourceId: src.sourceId, sourceProviderId: src.providerId, sourceUrl: src.url,
          contentChanged: Boolean(src.fileHash && args.fileHash && src.fileHash !== args.fileHash),
          reason: exactHash ? "內容雜湊相符" : "書籍識別相符",
        });
      }
      for (const w of state.works) {
        if ((args.identityKey && w.editions.some((e) => e.sources.some((s) => s.identityKey === args.identityKey))) || (needle && norm(w.title) === needle)) {
          matches.push({
            kind: "same-title-author",
            workId: w.workId,
            workTitle: w.title,
            workAuthor: w.author,
            editionId: w.editions[0]?.editionId ?? null,
            editionLabel: w.editions[0]?.label ?? null,
            sourceId: w.editions[0]?.sources[0]?.sourceId ?? null,
            sourceProviderId: w.editions[0]?.sources[0]?.providerId ?? null,
            sourceUrl: w.editions[0]?.sources[0]?.url ?? null,
            contentChanged: false,
            reason: "書名相符（預覽模擬）",
          });
        }
      }
      return matches;
    }
    case "open_local_book":
    case "relink_local_source_file": {
      let src = findSource(args.sourceId);
      if (!src) throw new Error("找不到來源");
      let work = findWork(src.workId)!;
      const fmt = src.providerId === "local-epub" ? "epub" : src.providerId === "local-pdf" ? "pdf" : "txt";
      const previousHash = src.position?.contentHash ?? src.fileHash ?? null;
      let contentChanged = Boolean(previousHash && src.fileHash && previousHash !== src.fileHash);
      if (cmd === "relink_local_source_file") {
        const { inspection } = await mockInvoke("inspect_local_file", { path: args.newPath }) as LocalInspectionResponse;
        if (inspection.format !== fmt) throw new Error("[unsupportedFormat] 檔案格式與來源不符。");
        const recovery = mockRecoveryPreview(src, inspection, args, true);
        contentChanged ||= recovery.contentChanged;
        if (recovery.confirmationRequired) {
          return {
            ...recovery, source: clone(src), work: clone(work), format: fmt, previousHash, contentChanged,
            fileMissing: true,
            currentHash: inspection.fileHash,
          } satisfies LocalBookOpenResult;
        }
        const duplicate = deduplicateMockPlaceholder(state.works, src, inspection, inspection.filePath);
        if (duplicate) {
          src = duplicate;
          work = findWork(src.workId)!;
        } else {
          Object.assign(src, {
            url: inspection.filePath, fileHash: inspection.fileHash, fileSize: inspection.fileSize,
            contentMissing: false, davEtag: null,
          });
          enrichMockPlaceholder(src, inspection, work);
        }
      }
      if (!src.contentMissing && work.status === "unread") work.status = "reading";
      if (!src.contentMissing && src.url) stage3.touchCacheByPath(src.url);
      const sampleTxt: TxtDocumentPayload | null =
        fmt === "txt"
          ? {
              encoding: "UTF-8",
              totalChars: 420,
              sections: [
                {
                  index: 0,
                  title: "正文",
                  charStart: 0,
                  charEnd: 420,
                  paragraphs: [
                    { index: 0, charStart: 0, text: "海風在十一點過後變得安靜，站牌下的影子被月光拉得很長。" },
                    { index: 1, charStart: 30, text: "遠處防波堤的燈號每七秒閃爍一次，像是在計算誰還沒有上車。" },
                    { index: 2, charStart: 62, text: "她將車票夾進書頁裡，紙緣還帶著一點車站自動販賣機旁潮濕的鹹味。" },
                  ],
                },
              ],
            }
          : null;
      const res: LocalBookOpenResult = {
        source: clone(src),
        work: clone(work),
        format: fmt,
        fileMissing: src.contentMissing ?? false,
        confirmationRequired: false,
        contentChanged,
        previousHash,
        currentHash: src.fileHash ?? null,
        epub:
          fmt === "epub"
            ? {
                title: src.title,
                author: src.author,
                detectedDirection: "vertical-rl",
                totalChars: 1500,
                spine: ([
                  { index: 0, idref: "ch1", href: "ch1.xhtml", title: "第一章　燈塔後的站牌" },
                  { index: 1, idref: "ch2", href: "ch2.xhtml", title: "第二章　末班車窗外" },
                ]).map((item, index) => ({ ...item, charCount: index === 0 ? 900 : 600, isImageOnly: false })),
                toc: [
                  { title: "第一章　燈塔後的站牌", href: "ch1.xhtml", spineIndex: 0, level: 0 },
                  { title: "第二章　末班車窗外", href: "ch2.xhtml", spineIndex: 1, level: 0 },
                ],
              }
            : null,
        txt: sampleTxt,
        pdfPageCount: fmt === "pdf" ? 1 : null,
        detectedDirection: fmt === "epub" ? "vertical-rl" : null,
      };
      return res;
    }
    case "load_epub_chapter": {
      const idx = Number(args.spineIndex) || 0;
      const bodies = [
        `<p>海風在十一點過後變得安靜，站牌下的影子被月光拉得很長。鐵軌旁沒有其他候車的人，只有潮水拍打防波堤的規律聲響。</p><p>她打開隨身帶著的舊筆記本，第一頁夾著去年冬天在另一座港口買下的車票。墨水已經有些褪色，但仍看得清站名。</p><p>車頭燈從山崖轉角探出來時，整條海岸線彷彿被輕輕推醒。她收好本子，站起身往黃線邊跨了一步。</p><p>列車停穩後，車門打開的聲音比想像中輕柔得多，像翻開一本厚紙書的扉頁。車廂內亮著溫暖的橘色燈泡，座位上散落著幾張未折的報紙。</p>`,
        `<p>車廂搖晃得很慢，窗外的海面幾乎與月台同高。偶爾幾點漁火浮起，又迅速退進黑暗裡。</p><p>列車員走過身邊時只點了點頭，沒有急著驗票。前排靠窗的老人正把一本平裝小說折起一角，閉上眼睛休息。</p>`,
      ];
      const payload: EpubChapterPayload = {
        spineIndex: idx,
        href: `ch${idx + 1}.xhtml`,
        title: idx === 0 ? "第一章　燈塔後的站牌" : "第二章　末班車窗外",
        html: bodies[idx % bodies.length]!,
        detectedDirection: "vertical-rl",
        plainTextLen: 180,
        charCount: 900,
        isImageOnly: false,
      };
      return payload;
    }
    case "read_local_book_bytes": {
      const source = findSource(args.sourceId);
      if (source?.providerId === "local-pdf") return mockPdfBytes();
      throw new Error("[notFound] 找不到書檔。");
    }
    case "save_local_position": {
      const src = findSource(args.sourceId);
      if (!src) throw new Error("找不到來源");
      src.position = clone(args.position);
      if (args.directionPref) src.directionPref = args.directionPref as ReadingDirection;
      if (args.pageTurnDirection) src.pageTurnDirection = args.pageTurnDirection;
      const w = findWork(src.workId);
      if (w) {
        if (w.status === "unread") w.status = "reading";
        w.lastReadSourceId = src.sourceId;
        w.lastReadAt = src.position?.updatedAt ?? now();
      }
      return clone(state.works);
    }
    case "check_for_update": {
      const res: UpdateCheckResult = {
        status: "noRelease",
        currentVersion: state.appVersion,
        latestVersion: null,
        releaseName: null,
        releaseUrl: "https://github.com/phillui-37/shuyu/releases",
        publishedAt: null,
        notes: null,
        matchedAsset: null,
        checkedAt: now(),
        fromCache: false,
      };
      return res;
    }
    case "open_external_url": {
      const url = String(args?.url ?? "");
      if (!url.startsWith("https://")) throw new Error("[updateCheck] 只允許開啟 HTTPS 連結");
      if (typeof window !== "undefined") {
        window.open(url, "_blank", "noopener,noreferrer");
      }
      return undefined;
    }
    default:
      throw new Error(`[mock] 未知指令 ${cmd}`);
  }
}

const mockBackHistory: boolean[] = [];
const appEvents = new EventTarget();

export function mockQueueExternalBack(...results: boolean[]) {
  mockBackHistory.push(...results);
}

export function mockEmitAppEvent<K extends keyof AppEvents>(name: K, payload: AppEvents[K]) {
  appEvents.dispatchEvent(new CustomEvent(name, { detail: payload }));
}

export function mockListenAppEvent<K extends keyof AppEvents>(name: K, callback: (payload: AppEvents[K]) => void) {
  const listener = (event: Event) => callback((event as CustomEvent<AppEvents[K]>).detail);
  appEvents.addEventListener(name, listener);
  return () => appEvents.removeEventListener(name, listener);
}
