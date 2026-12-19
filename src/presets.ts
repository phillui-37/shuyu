// Presets, labels, HTML escaping, position formatting, and Stage 1 report exporters.

import type {
  BootstrapState,
  CheckStatus,
  ReadingDirection,
  SourcePosition,
  SourceRecord,
  SourceRelation,
  SpreadMode,
  Stage1Capability,
  Stage1CheckRecord,
  WorkStatus,
  WorkSummary,
} from "./types.ts";
import { STAGE1_CAPABILITIES, STAGE1_PLATFORMS, STAGE1_PROVIDERS } from "./types.ts";
export { STAGE1_CAPABILITIES, STAGE1_PLATFORMS, STAGE1_PROVIDERS };

export interface SourcePreset {
  id: string;
  label: string;
  providerId: "kindle-jp" | "bilinovel";
  url: string;
  note: string;
}

export const SOURCE_PRESETS: readonly SourcePreset[] = [
  {
    id: "kindle-cloud",
    label: "Kindle JP Cloud Reader",
    providerId: "kindle-jp",
    url: "https://read.amazon.co.jp",
    note: "登入 Amazon.co.jp、開啟已購書籍、實測雙頁與 Location 讀寫",
  },
  {
    id: "amazon-jp-store",
    label: "Amazon JP Store",
    providerId: "kindle-jp",
    url: "https://www.amazon.co.jp/s?k=ライトノベル&i=digital-text",
    note: "搜尋日文輕小說商品頁，驗證 ASIN、書名與作者擷取規則",
  },
  {
    id: "bilinovel-tw",
    label: "Bilinovel · 繁體站 (tw.linovelib)",
    providerId: "bilinovel",
    url: "https://tw.linovelib.com",
    note: "繁體中文站點，驗證登入狀態、作品詳情、目錄與章節正文首行 anchor 定位",
  },
  {
    id: "bilinovel-desktop",
    label: "Bilinovel · 簡體／通用站",
    providerId: "bilinovel",
    url: "https://www.bilinovel.net",
    note: "驗證作品詳情、目錄與章節正文首行 anchor 定位",
  },
];

export interface ProfileFixture {
  label: string;
  profileId: "bilinovel" | "kindle-jp";
  url: string;
  html: string;
}

export const PROFILE_FIXTURES: readonly ProfileFixture[] = [
  {
    label: "Bilinovel · 書籍詳情頁 (/novel/9.html)",
    profileId: "bilinovel",
    url: "https://www.bilinovel.net/novel/9.html",
    html: `<article>
  <h1 class="book-title">島的另一面</h1>
  <span class="authorname">余霖</span>
  <div id="bookSummary">船靠岸時，來接她的只有一隻灰鳥。</div>
  <span class="bkname-body">島の向こう側｜The Far Shore</span>
  <span class="tag-small-group"><a>旅途</a><a>海島</a></span>
</article>`,
  },
  {
    label: "Bilinovel · 章節閱讀頁 (/novel/9/2041.html)",
    profileId: "bilinovel",
    url: "https://www.bilinovel.net/novel/9/2041.html",
    html: `<article>
  <h1 id="atitle">第一章　登岸</h1>
  <div id="acontent">
    <p>船靠岸時，來接她的只有一隻灰鳥。</p>
    <p>山徑兩旁的樹向同一邊傾斜。</p>
  </div>
</article>`,
  },
  {
    label: "Kindle JP · 商品詳情頁 (/dp/B00EXAMPLE)",
    profileId: "kindle-jp",
    url: "https://www.amazon.co.jp/dp/B00EXAMPLE",
    html: `<main>
  <span id="productTitle">街角の書店</span>
  <div id="bylineInfo">
    <span class="author"><a class="a-link-normal">田中葵</a></span>
  </div>
</main>`,
  },
];

export const WORK_STATUS_LABELS: Record<WorkStatus, string> = {
  unread: "未讀 · unread",
  reading: "閱讀中 · reading",
  read: "已讀 · read",
};

export const DIRECTION_LABELS: Record<ReadingDirection, string> = {
  "vertical-rl": "直排 · vertical-rl（預設）",
  "horizontal-tb": "橫排 · horizontal-tb",
  auto: "自動 · auto",
};

export const SPREAD_LABELS: Record<SpreadMode, string> = {
  paired: "對頁 · paired",
  single: "單頁 · single",
  unknown: "未定 · unknown",
};

export const RELATION_LABELS: Record<SourceRelation, string> = {
  separate: "獨立成書 · separate",
  "same-edition": "同一版本，另加來源 · same-edition",
  translation: "同一作品，另一譯本／版本 · translation",
};

export const CAPABILITY_LABELS: Record<Stage1Capability, { zh: string; short: string }> = {
  login: { zh: "登入帳戶與驗證", short: "登入" },
  session_persist: { zh: "重啟保留登入狀態", short: "保留登入" },
  open_book: { zh: "開啟指定書籍／章節", short: "開書" },
  extract_metadata: { zh: "擷取書名、作者與識別鍵", short: "Metadata" },
  read_position: { zh: "讀出首行／Location 位置", short: "讀位置" },
  restore_position: { zh: "從已存位置恢復續讀", short: "恢復位置" },
};

export const CHECK_STATUS_META: Record<CheckStatus, { glyph: string; label: string }> = {
  untested: { glyph: "—", label: "未測 · untested" },
  pass: { glyph: "✓", label: "通過 · pass" },
  partial: { glyph: "△", label: "部分／備援 · partial" },
  fail: { glyph: "✕", label: "失敗 · fail" },
};

export const PLATFORM_LABELS: Record<string, string> = {
  windows: "Windows (WebView2)",
  macos: "macOS (WKWebView)",
  linux: "Linux (WebKitGTK)",
  android: "Android (android.webkit)",
};

export const PROVIDER_LABELS: Record<string, string> = {
  bilinovel: "Bilinovel",
  "kindle-jp": "Kindle JP",
  "local-epub": "本機 EPUB",
  "local-pdf": "本機 PDF",
  "local-txt": "本機 TXT",
  "custom-web": "自訂網站",
};

export const LANGUAGE_LABELS: Record<string, string> = {
  ja: "日本語",
  "zh-Hant": "繁體中文",
  "zh-Hans": "简体中文",
  en: "English",
  ko: "한국어",
};

export const IDENTIFIER_QUALITY_LABELS: Record<string, string> = {
  isbn: "ISBN（已驗證）",
  "publisher-id": "出版識別碼",
  "pdf-id": "PDF 文件 ID（弱識別）",
  manual: "手動輸入",
  none: "缺少可信識別碼",
};

export function inferProviderFromUrl(rawUrl: string): string {
  try {
    const host = new URL(rawUrl).hostname.toLowerCase();
    if (host.includes("amazon.co.jp")) return "kindle-jp";
    if (host.includes("bilinovel") || host.includes("linovelib")) return "bilinovel";
  } catch {
    // ignore malformed URL until submit
  }
  return "custom-web";
}

export function normalizeUrlInput(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  if (/^https?:\/\//i.test(trimmed)) return trimmed;
  return `https://${trimmed}`;
}

export function normalizeStage1Platform(runtimePlatform: string): (typeof STAGE1_PLATFORMS)[number] {
  const p = runtimePlatform.toLowerCase();
  if (p.includes("win")) return "windows";
  if (p.includes("mac") || p.includes("darwin") || p.includes("ios")) return "macos";
  if (p.includes("android")) return "android";
  if (p.includes("linux")) return "linux";
  return "windows";
}

export function formatPositionSummary(pos?: SourcePosition | null): string {
  if (!pos) return "尚未記錄位置";
  const parts: string[] = [];
  if (pos.kindleLocation) {
    parts.push(
      pos.precision === "manual-location"
        ? `手動 Location ${pos.kindleLocation}`
        : `Kindle Location ${pos.kindleLocation}`,
    );
  } else if (typeof pos.pageNumber === "number" && pos.pageNumber > 0) {
    const ratioPct =
      typeof pos.pageRatio === "number" && pos.pageRatio > 0.01
        ? ` (${Math.round(pos.pageRatio * 100)}%)`
        : "";
    parts.push(`第 ${pos.pageNumber} 頁${ratioPct}`);
    if (pos.firstLineSnippet) {
      const snippet = pos.firstLineSnippet.trim();
      parts.push(`「${snippet.length > 22 ? `${snippet.slice(0, 22)}…` : snippet}」`);
    }
  } else {
    if (pos.chapterTitle) parts.push(pos.chapterTitle);
    else if (pos.chapterId) parts.push(`章節 ${pos.chapterId}`);
    if (pos.precision === "txt-offset" && typeof pos.charOffset === "number") {
      parts.push(`字位 ${pos.charOffset}`);
    } else if (typeof pos.paragraphIndex === "number") {
      const charPart = typeof pos.charOffset === "number" && pos.charOffset > 0 ? `:${pos.charOffset}` : "";
      parts.push(`段 ${pos.paragraphIndex + 1}${charPart}`);
    }
    if (pos.firstLineSnippet) {
      const snippet = pos.firstLineSnippet.trim();
      parts.push(`「${snippet.length > 26 ? `${snippet.slice(0, 26)}…` : snippet}」`);
    }
  }
  if (parts.length === 0) {
    parts.push(pos.url ? `章節網址 (${pos.precision})` : `已存 (${pos.precision})`);
  }
  return parts.join(" · ");
}

export function effectiveDirection(source: SourceRecord): ReadingDirection {
  const posDir = source.position?.direction;
  if (posDir && posDir !== "auto") return posDir;
  if (source.directionPref && source.directionPref !== "auto") return source.directionPref;
  if (source.detectedDirection && source.detectedDirection !== "auto") return source.detectedDirection;
  return "vertical-rl";
}

export function pickHeroEntry(works: WorkSummary[]): { work: WorkSummary; editionLabel: string; source: SourceRecord } | null {
  let best: { work: WorkSummary; editionLabel: string; source: SourceRecord; ts: string } | null = null;
  for (const work of works) {
    const flat = work.editions.flatMap((ed) => ed.sources.map((source) => ({ editionLabel: ed.label, source })));
    if (flat.length === 0) continue;
    const preferred =
      (work.lastReadSourceId && flat.find((x) => x.source.sourceId === work.lastReadSourceId)) ||
      flat
        .slice()
        .sort((a, b) => (b.source.position?.updatedAt ?? "").localeCompare(a.source.position?.updatedAt ?? ""))[0]!;
    const ts = work.lastReadAt || preferred.source.position?.updatedAt || "";
    if (!best || ts.localeCompare(best.ts) > 0) {
      best = { work, editionLabel: preferred.editionLabel, source: preferred.source, ts };
    }
  }
  return best ? { work: best.work, editionLabel: best.editionLabel, source: best.source } : null;
}

export function findCheck(
  checks: Stage1CheckRecord[],
  platform: string,
  providerId: string,
  capability: Stage1Capability,
): Stage1CheckRecord | undefined {
  return checks.find((c) => c.platform === platform && c.providerId === providerId && c.capability === capability);
}

export function buildStage1MarkdownReport(boot: BootstrapState): string {
  const generatedAt = new Date().toISOString();
  const lines: string[] = [
    "# Shuyu · Stage 1 WebView 驗收報告",
    "",
    `- 匯出時間：\`${generatedAt}\``,
    `- 執行環境：\`${boot.platform}\` / \`${boot.arch}\` · ${boot.portable ? "Portable 免安裝模式" : "標準安裝模式"}`,
    `- 資料目錄：\`${boot.dataDir}\``,
    "",
    "## 總覽矩陣",
    "",
    `| 平台 | 提供方 | ${STAGE1_CAPABILITIES.map((c) => CAPABILITY_LABELS[c].short).join(" | ")} |`,
    `| --- | --- | ${STAGE1_CAPABILITIES.map(() => ":---:").join(" | ")} |`,
  ];

  for (const platform of STAGE1_PLATFORMS) {
    for (const providerId of STAGE1_PROVIDERS) {
      const cells = STAGE1_CAPABILITIES.map((cap) => {
        const st = findCheck(boot.stage1Checks, platform, providerId, cap)?.status ?? "untested";
        return `${CHECK_STATUS_META[st].glyph} \`${st}\``;
      });
      lines.push(`| ${platform} | ${providerId} | ${cells.join(" | ")} |`);
    }
  }

  lines.push("", "## 逐項實測記錄", "", "| 平台 | 提供方 | 能力項 | 狀態 | 觀測時間 | 備註 |", "| --- | --- | --- | --- | --- | --- |");
  for (const platform of STAGE1_PLATFORMS) {
    for (const providerId of STAGE1_PROVIDERS) {
      for (const capability of STAGE1_CAPABILITIES) {
        const rec = findCheck(boot.stage1Checks, platform, providerId, capability);
        const status = rec?.status ?? "untested";
        const notes = (rec?.notes ?? "").replace(/\|/g, "\\|").replace(/\r?\n/g, " ");
        lines.push(`| ${platform} | ${providerId} | ${capability} | ${status} | ${rec?.observedAt ?? "—"} | ${notes || "—"} |`);
      }
    }
  }
  return lines.join("\n") + "\n";
}

export function buildStage1JsonReport(boot: BootstrapState): string {
  const matrix = STAGE1_PLATFORMS.flatMap((platform) =>
    STAGE1_PROVIDERS.flatMap((providerId) =>
      STAGE1_CAPABILITIES.map((capability) => {
        const rec = findCheck(boot.stage1Checks, platform, providerId, capability);
        return {
          platform,
          providerId,
          capability,
          status: rec?.status ?? "untested",
          notes: rec?.notes ?? "",
          observedAt: rec?.observedAt ?? null,
        };
      }),
    ),
  );
  return JSON.stringify(
    {
      schema: "shuyu-stage1-report/v1",
      generatedAt: new Date().toISOString(),
      runtime: {
        platform: boot.platform,
        arch: boot.arch,
        portable: boot.portable,
        dataDir: boot.dataDir,
      },
      records: matrix,
    },
    null,
    2,
  );
}
