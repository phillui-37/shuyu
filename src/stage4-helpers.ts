import type {
  ProbeResult, ProfileValidationResult, ProviderObservationStatus, ProviderSpreadAcceptance, SpreadMode,
} from "./types.ts";

export function createNavigationGuard() {
  let navigationGen = 0;
  return {
    advance: () => ++navigationGen,
    capture: (sourceId?: string | null) => ({ navigationGen, sourceId: sourceId ?? null }),
    isCurrent: (token: { navigationGen: number; sourceId: string | null }, sourceId?: string | null) =>
      token.navigationGen === navigationGen && token.sourceId === (sourceId ?? null),
  };
}

const labels: Record<ProviderObservationStatus, string> = {
  ready: "已取得閱讀位置",
  unmatchedUrl: "目前網址不符合網站規則",
  missingFields: "缺少必要欄位",
  authRequired: "請先登入或完成網站驗證",
  positionUnavailable: "目前頁面無法取得閱讀位置",
};
export const retainedPosition = "上次有效進度已保留";

export function observationMessage(probe?: ProbeResult | null): string {
  if (
    probe?.status === "positionUnavailable"
    && (probe.matchedPageId === "detail" || probe.matchedPageId === "catalog")
    && probe.identityKey
    && probe.title
  ) {
    const author = probe.author ? `（${probe.author}）` : "";
    return `已擷取書籍資料：《${probe.title}》${author} · ${retainedPosition}`;
  }
  const label = labels[probe?.status ?? "positionUnavailable"];
  const fields = probe?.missingFields.join("、");
  return [label, fields, persistablePosition(probe) ? "" : retainedPosition].filter(Boolean).join(" · ");
}

export function persistablePosition(probe?: ProbeResult | null) {
  if (probe?.status !== "ready" || !probe.canPersistPosition
    || !["chapter", "reader", "cloud-reader", "reading"].includes(probe.matchedPageId ?? "")) return;
  const position = probe.position;
  const chapterAnchor = position.chapterId && position.firstLineSnippet?.trim()
    && position.paragraphIndex != null && position.paragraphIndex >= 0
    && position.charOffset != null && position.charOffset >= 0;
  const kindleAnchor = probe.matchedPageId === "reader" && !!position.kindleLocation
    && /^\d+$/.test(position.kindleLocation) && /[1-9]/.test(position.kindleLocation);
  if (chapterAnchor || kindleAnchor) return position;
}

export function kindleAsinFromUrl(url: URL): string | undefined {
  const query = [...url.searchParams].find(([key]) => key.toLowerCase() === "asin")?.[1];
  const valid = (value: string) => value.length === 10 && /^[A-Za-z0-9]{10}$/.test(value);
  if (query && valid(query)) return query.toUpperCase();
  const segments = url.pathname.split("/");
  for (const [index, segment] of segments.entries()) {
    const name = segment.toLowerCase();
    const candidate = name === "dp" || name === "ebook" ? segments[index + 1]
      : name === "gp" && segments[index + 1]?.toLowerCase() === "product" ? segments[index + 2] : undefined;
    if (candidate && valid(candidate)) return candidate.toUpperCase();
  }
}

export function spreadLabel(mode: SpreadMode) {
  return { single: "單頁", paired: "雙頁", unknown: "未知" }[mode];
}

export function findSpreadAcceptance(
  entries: ProviderSpreadAcceptance[], providerId: string, platform: string, mode: SpreadMode,
) {
  return entries.find((entry) => entry.providerId === providerId && entry.platform === platform && entry.mode === mode);
}

export function importProfileDraft(raw: string) {
  return raw.replace(/^\uFEFF/, "");
}

function validateSelector(selector: unknown): boolean {
  if (typeof selector !== "string" || !selector.trim()) return false;
  if (typeof document === "undefined") {
    return selector.split("[").length === selector.split("]").length
      && selector.split("(").length === selector.split(")").length && !/[>,+~]\s*$/.test(selector);
  }
  try {
    document.createDocumentFragment().querySelector(selector);
    return true;
  } catch {
    return false;
  }
}

function object(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : {};
}

function array(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

export function validateProfileDraft(raw: string): ProfileValidationResult {
  const result: ProfileValidationResult = {
    valid: false, errors: [], warnings: [], profileId: null, name: null, hosts: [], pageIds: [],
  };
  let value: Record<string, unknown>;
  try {
    value = object(JSON.parse(raw));
  } catch (error) {
    result.errors.push(String(error));
    return result;
  }
  const string = (input: unknown) => typeof input === "string" && input.trim() ? input : null;
  result.profileId = string(value.id);
  result.name = string(value.name);
  result.hosts = array(value.hosts).flatMap((host) => string(host) ?? []);
  if (!result.profileId) result.errors.push("id is required");
  if (!result.name) result.errors.push("name is required");
  if (!result.hosts.length || result.hosts.length !== array(value.hosts).length) result.errors.push("hosts must contain non-empty strings");
  if (value.enabled === false) result.warnings.push("Profile is disabled");
  const regex = (pattern: unknown, path: string) => {
    try {
      if (typeof pattern !== "string" || !pattern.trim()) throw new Error("Expected a pattern");
      new RegExp(pattern);
    } catch {
      result.errors.push(path + ": invalid regex " + String(pattern));
    }
  };
  const selector = (pattern: unknown, path: string) => {
    if (!validateSelector(pattern)) result.errors.push(path + ": invalid CSS selector " + String(pattern));
  };
  function fieldsAndRecords(entry: Record<string, unknown>, path: string) {
    for (const [name, input] of Object.entries(object(entry.fields))) {
      const field = object(input);
      const fieldPath = path + ".fields." + name;
      if (field.method === "css") selector(field.selector, fieldPath);
      else if (field.method === "url") regex(field.pattern, fieldPath);
      else if (field.method !== "template" || typeof field.value !== "string") result.errors.push(fieldPath + ": invalid method or template");
      for (const input of array(field.transforms)) {
        const transform = object(input);
        const op = String(transform.transform);
        if (op === "replace" || op === "regex") regex(transform.pattern, fieldPath);
        else if (op === "template" && typeof transform.value !== "string") result.errors.push(fieldPath + ": template value is required");
        else if (!["trim", "split", "resolveUrl", "template"].includes(op)) result.errors.push(fieldPath + ": unsupported transform " + op);
      }
    }
    for (const input of array(entry.records)) {
      const record = object(input);
      selector(record.selector, path + ".records");
      fieldsAndRecords(record, path + ".records");
    }
  }
  const pages = array(value.pages);
  if (!pages.length) result.errors.push("pages must not be empty");
  for (const input of pages) {
    const page = object(input);
    const id = string(page.id);
    if (!id || result.pageIds.includes(id)) result.errors.push("Empty or duplicate page id");
    if (id) result.pageIds.push(id);
    const path = "pages." + id;
    if (page.pattern != null || page.support !== "unsupported") regex(page.pattern, path);
    fieldsAndRecords(page, path);
    for (const input of array(page.steps)) selector(object(input).selector, path + ".steps");
    for (const input of array(page.conditions)) {
      const condition = object(input);
      selector(condition.selector, path + ".conditions");
      regex(condition.pattern, path + ".conditions");
      if (!["restricted", "authRequired"].includes(String(condition.status)) || !string(condition.message)) {
        result.errors.push(path + ": invalid condition status or message");
      }
    }
  }
  result.valid = result.errors.length === 0;
  return result;
}
