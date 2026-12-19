use crate::error::CoreError;
use crate::types::{ProbeResult, ProviderObservationStatus, RestoreOutcome, SourcePosition};

pub(crate) const KINDLE_PROGRESS_SELECTORS: &str = "#kindleReader_footer_message, #kindleReader_footer, footer, .kr-footer, [data-testid='reading-progress'], [data-testid*='location' i], [class*='footer' i], [aria-label*='Location' i], [aria-label*='\u{4f4d}\u{7f6e}'], [role='status']";
pub(crate) const KINDLE_PROGRESS_EXCLUSIONS: &str = "#kindleReader_content, #KindleReaderIFrame, .kindleReader_page, .kr-column, .page-column, [id*='column_'], [data-testid='book-content'], article";
pub(crate) const KINDLE_LOCATION_PATTERN: &str =
    r"(?:\bLocation|\bLoc\.?|位置(?:\s*No\.?)?)\s*([0-9][0-9,]*)(?:\s*(?:of|/|／)\s*([0-9][0-9,]*))?";
pub(crate) const KINDLE_LOCATION_NUMBER_PATTERN: &str =
    r"^(?:[0-9]+|[0-9]{1,3}(?:,[0-9]{3})+)$";

fn kindle_progress_js() -> String {
    let selectors = serde_json::Value::from(KINDLE_PROGRESS_SELECTORS);
    let exclusions = serde_json::Value::from(KINDLE_PROGRESS_EXCLUSIONS);
    let location_pattern = serde_json::Value::from(KINDLE_LOCATION_PATTERN);
    let number_pattern = serde_json::Value::from(KINDLE_LOCATION_NUMBER_PATTERN);
    format!(r#"
  const kindleLocationPattern = new RegExp({location_pattern}, "i");
  const kindleLocationNumberPattern = new RegExp({number_pattern});
  function normalizeKindleLocation(token) {{
    if (!kindleLocationNumberPattern.test(token)) return null;
    return token.replaceAll(",", "").replace(/^0+/, "") || null;
  }}

  const kindleHiddenSelector = "[hidden], [aria-hidden='true'], [role='dialog'], input, button";
  function isKindleElementHidden(element) {{
    const style = window.getComputedStyle(element);
    return style.display === "none" || style.visibility === "hidden" || style.opacity === "0";
  }}

  function collectKindleProgressText(element, parts) {{
    for (const node of element.childNodes) {{
      if (node.nodeType === 3) {{
        parts.push(node.nodeValue);
      }} else if (node.nodeType === 1) {{
        if (node.matches(kindleHiddenSelector) || isKindleElementHidden(node)) continue;
        if (typeof node.getBoundingClientRect === "function") {{
          const rect = node.getBoundingClientRect();
          if (rect.width + rect.height === 0) continue;
        }}
        collectKindleProgressText(node, parts);
      }}
    }}
  }}

  function readKindleProgress() {{
    let fallbackPercent = null;
    for (const indicator of document.querySelectorAll({selectors})) {{
      if (indicator === document.body || indicator === document.documentElement
        || indicator.closest({exclusions}) || indicator.querySelector({exclusions})
        || indicator.closest(kindleHiddenSelector)) continue;
      const rect = indicator.getBoundingClientRect();
      const {{ bounds }} = readingViewport(indicator, false);
      if (!(rect.width > 0 && rect.height > 0 && rect.bottom > bounds.top && rect.right > bounds.left
        && rect.top < bounds.bottom && rect.left < bounds.right)) continue;
      let visible = true;
      for (let el = indicator; el; el = el.parentElement) {{
        if (isKindleElementHidden(el)) {{
          visible = false;
          break;
        }}
      }}
      if (!visible) continue;
      const parts = [indicator.getAttribute("aria-label")];
      collectKindleProgressText(indicator, parts);
      const text = parts.join(" ");
      const observed = kindleLocationPattern.exec(text);
      const location = observed && normalizeKindleLocation(observed[1]);
      const percentMatch = /\b(\d{{1,3}})\s*%/.exec(text);
      const percent = percentMatch && Number(percentMatch[1]) <= 100 ? Number(percentMatch[1]) : null;
      fallbackPercent ??= percent;
      if (location) {{
        const total = observed[2] && normalizeKindleLocation(observed[2]);
        return {{
          location,
          total: total ? Number(total) : null,
          percent: percent ?? fallbackPercent,
        }};
      }}
    }}
    return {{ location: null, total: null, percent: fallbackPercent }};
  }}
"#)
}

const FIRST_LINE_JS: &str = r##"
  const normalizeSnippet = (text) => String(text || "").replace(/\s+/g, " ").trim();
  const bodySelectors = PROVIDER_ID === "bilinovel" ? ["#acontent", "#TextContent", ".chapter-content", "#nr1"] : ["article", "main"];
  function isHiddenParagraph(el) {
    if (typeof window !== "undefined" && typeof window.getComputedStyle === "function") {
      const cs = window.getComputedStyle(el);
      if (cs && (cs.display === "none" || cs.visibility === "hidden" || cs.opacity === "0")) return true;
    }
    if (typeof el.getBoundingClientRect === "function") {
      const rect = el.getBoundingClientRect();
      if (rect && rect.width === 0 && rect.height === 0) return true;
    }
    return false;
  }
  function collectBodyParagraphs(container) {
    const ps = Array.from(container.querySelectorAll("p")).filter((el) => {
      if (el.closest("header, footer, nav, #atitle, .chapter-title, h1, h2, h3")) return false;
      if (isHiddenParagraph(el)) return false;
      return Boolean((el.textContent || "").trim());
    });
    if (ps.length > 0) return ps;
    const blocks = Array.from(container.querySelectorAll("div.p, .content-line")).filter((el) => !isHiddenParagraph(el) && Boolean((el.textContent || "").trim()));
    if (blocks.length > 0) return blocks;
    return (container.textContent || "").trim() ? [container] : [];
  }

  function buildTextSegments(el) {
    const segments = [];
    let total = 0;
    const walker = document.createTreeWalker(el, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const len = node.data ? node.data.length : 0;
      if (len > 0) {
        segments.push({ node, start: total, end: total + len });
        total += len;
      }
    }
    return { segments, total };
  }

  function measureCharRect(range, segments, charIdx) {
    let lo = 0;
    let hi = segments.length - 1;
    let seg = segments[0];
    while (lo <= hi) {
      const mid = (lo + hi) >> 1;
      const cur = segments[mid];
      if (charIdx < cur.start) {
        hi = mid - 1;
      } else if (charIdx >= cur.end) {
        lo = mid + 1;
      } else {
        seg = cur;
        break;
      }
    }
    const localOffset = Math.max(0, Math.min(seg.node.data.length - 1, charIdx - seg.start));
    range.setStart(seg.node, localOffset);
    range.setEnd(seg.node, Math.min(seg.node.data.length, localOffset + 1));
    return range.getBoundingClientRect();
  }


  function readingViewport(container, vertical) {
    const bounds = { top: 0, left: 0, right: window.innerWidth, bottom: window.innerHeight };
    let scroller = null;
    for (let el = container; el && el !== document.body && el !== document.documentElement; el = el.parentElement) {
      const style = window.getComputedStyle(el);
      const clipsX = /^(auto|scroll|hidden|clip)$/.test(style.overflowX);
      const clipsY = /^(auto|scroll|hidden|clip)$/.test(style.overflowY);
      if (!scroller && (vertical
        ? clipsX && style.overflowX !== "clip" && el.scrollWidth > el.clientWidth
        : clipsY && style.overflowY !== "clip" && el.scrollHeight > el.clientHeight)) scroller = el;
      if (clipsX || clipsY) {
        const rect = el.getBoundingClientRect();
        if (clipsX) {
          bounds.left = Math.max(bounds.left, rect.left + el.clientLeft);
          bounds.right = Math.min(bounds.right, rect.left + el.clientLeft + el.clientWidth);
        }
        if (clipsY) {
          bounds.top = Math.max(bounds.top, rect.top + el.clientTop);
          bounds.bottom = Math.min(bounds.bottom, rect.top + el.clientTop + el.clientHeight);
        }
      }
    }
    return { bounds, scroller };
  }

  function captureFirstLine(container, vertical) {
    const { bounds } = readingViewport(container, vertical);
    const intersects = (rect) => rect.width > 0 && rect.height > 0
      && rect.right > bounds.left + 1 && rect.left < bounds.right - 1
      && rect.bottom > bounds.top + 1 && rect.top < bounds.bottom - 1;
    const earlier = (primary, secondary, best) => !best || primary < best.primary - 1
      || (Math.abs(primary - best.primary) <= 1 && secondary < best.secondary - 1);
    const range = document.createRange();
    let best = null;
    for (const [paragraphIndex, paragraph] of collectBodyParagraphs(container).entries()) {
      if (!intersects(paragraph.getBoundingClientRect())) continue;
      const { segments } = buildTextSegments(paragraph);
      const text = paragraph.textContent;
      for (const seg of segments) {
        const parent = seg.node.parentElement;
        if (window.getComputedStyle(parent).visibility !== "visible") continue;
        range.selectNodeContents(seg.node);
        if (!Array.from(range.getClientRects()).some((rect) => intersects(rect)
          && earlier(vertical ? -rect.right : rect.top, vertical ? rect.top : rect.left, best))) continue;
        // A block can span CSS columns. Measure glyphs in each visible text node
        // so the first line follows rendered reading order even across fragments.
        for (let offset = 0; offset < seg.node.data.length; offset++) {
          if (/\s/.test(seg.node.data[offset])) continue;
          range.setStart(seg.node, offset);
          range.setEnd(seg.node, offset + 1);
          const rect = range.getBoundingClientRect();
          if (!intersects(rect)) continue;
          const primary = vertical ? -rect.right : rect.top;
          const secondary = vertical ? rect.top : rect.left;
          if (earlier(primary, secondary, best)) best = { paragraphIndex, charOffset: seg.start + offset, primary, secondary, text };
        }
      }
    }
    return best && {
      paragraphIndex: best.paragraphIndex, charOffset: best.charOffset,
      firstLineSnippet: Array.from(normalizeSnippet(best.text.slice(best.charOffset))).slice(0, 24).join(""),
    };
  }
"##;

pub fn build_probe_js(profile_json: Option<&str>, provider_id: &str) -> String {
    let profile_literal = match profile_json {
        Some(raw) if !raw.trim().is_empty() => {
            serde_json::from_str::<serde_json::Value>(raw)
                .ok()
                .and_then(|v| serde_json::to_string(&v).ok())
                .unwrap_or_else(|| "null".to_string())
        }
        _ => "null".to_string(),
    };
    let provider_literal = serde_json::to_string(provider_id).unwrap_or_else(|_| "\"\"".to_string());

    let kindle_progress_js = kindle_progress_js();
    format!(
        r##"(() => {{
  const PROFILE = {profile_literal};
  const PROVIDER_ID = {provider_literal};
  const nowIso = new Date().toISOString();
  const pageUrl = String(window.location && window.location.href ? window.location.href : "");
  const pageTitle = String(document.title || "").trim();

  let parsedUrl = null;
  try {{
    parsedUrl = new URL(pageUrl);
  }} catch (_) {{}}

  const host = parsedUrl ? parsedUrl.hostname : "";
  const isKindleReaderHost = host.toLowerCase() === "read.amazon.co.jp";
  const hosts = PROFILE?.hosts || [];
  const supportedHost = PROFILE?.enabled !== false && ["http:", "https:"].includes(parsedUrl?.protocol)
    && hosts.some((value) => String(value).trim().toLowerCase() === host);
  {kindle_progress_js}
  {FIRST_LINE_JS}
  const loginWall = /(?:^|\/)(?:login|signin|sign-in)(?:\/|$)/i.test(parsedUrl?.pathname || "")
    || Boolean(document.querySelector("form#ap_signin_form, #challenge-form, #captcha-form, #cf-challenge-running, form[action*='/login']"));

  function applyTransforms(values, transforms, many) {{
    let items = values.slice();
    let isMany = Boolean(many);
    for (const tr of (transforms || [])) {{
      if (tr.transform === "trim") {{
        items = items.map((s) => String(s).trim());
      }} else if (tr.transform === "split") {{
        isMany = true;
        const sep = tr.separator || ",";
        const next = [];
        for (const s of items) {{
          for (const part of String(s).split(sep)) {{
            const t = part.trim();
            if (t) next.push(t);
          }}
        }}
        items = next;
      }} else if (tr.transform === "replace" && tr.pattern) {{
        const re = new RegExp(tr.pattern, "g");
        const rep = tr.value != null ? String(tr.value) : "";
        items = items.map((s) => String(s).replace(re, rep));
      }} else if (tr.transform === "template") {{
        items = items.map((s) => tr.value.replaceAll("{{value}}", () => s));
      }} else if (tr.transform === "regex") {{
        const re = new RegExp(tr.pattern);
        items = items.flatMap((s) => {{
          const m = re.exec(s);
          if (!m) return [];
          return [tr.value == null ? (m[1] ?? m[0]) : tr.value.replace(/\$([0-9]+|\{{\w+\}}|\w+)/g,
            (_, key) => m[key] ?? m.groups?.[key.replace(/^\{{|\}}$/g, "")] ?? "")];
        }});
      }} else if (tr.transform === "resolveUrl") {{
        items = items.map((s) => {{
          try {{
            return new URL(String(s).trim(), pageUrl).toString();
          }} catch (_) {{
            return String(s).trim();
          }}
        }});
      }}
    }}
    if (isMany) {{
      const filtered = items.map((s) => String(s).trim()).filter(Boolean);
      return filtered.length ? filtered.join(", ") : null;
    }}
    const first = items.length ? String(items[0]).trim() : "";
    return first ? first : null;
  }}

  function extractField(rule, vars) {{
    if (!rule || !rule.method) return null;
    if (rule.method === "url" && rule.pattern) {{
      const re = new RegExp(rule.pattern);
      const m = re.exec(pageUrl) || (parsedUrl ? re.exec(parsedUrl.pathname) : null);
      if (!m) return null;
      const raw = (rule.capture && m.groups && m.groups[rule.capture]) || m[1] || m[0];
      if (!raw) return null;
      return applyTransforms([raw], rule.transforms, rule.many);
    }}
    if (rule.method === "css" && rule.selector) {{
      const els = Array.from(document.querySelectorAll(rule.selector));
      if (!els.length) return null;
      const picked = rule.many ? els : [els[0]];
      const vals = [];
      for (const el of picked) {{
        const raw = rule.attribute ? el.getAttribute(rule.attribute) : el.textContent;
        if (raw != null) vals.push(String(raw));
      }}
      if (!vals.length) return null;
      return applyTransforms(vals, rule.transforms, rule.many);
    }}
    if (rule.method === "template" && typeof rule.value === "string") {{
      let missing = false;
      const out = rule.value.replace(/\{{([a-zA-Z0-9_]+)\}}/g, (_, k) => {{
        if (vars[k] != null && String(vars[k]) !== "") return String(vars[k]);
        missing = true;
        return "";
      }});
      if (missing || !out.trim()) return null;
      return applyTransforms([out], rule.transforms, rule.many);
    }}
    return null;
  }}

  const missingFields = [];
  let matchedPageId = null;
  let restrictedMessage = null;
  let workIdFromSite = null;
  let extractedTitle = null;
  let extractedAuthor = null;
  let chapterId = null;
  let chapterTitle = null;
  const profileId = (PROFILE && PROFILE.id) ? String(PROFILE.id) : PROVIDER_ID;

  if (supportedHost && PROFILE && Array.isArray(PROFILE.pages) && !isKindleReaderHost) {{
    for (const page of PROFILE.pages) {{
      if (!page.pattern || page.support === "unsupported") continue;
      let re;
      try {{
        re = new RegExp(page.pattern);
      }} catch (_) {{
        continue;
      }}
      const subject = page.pattern.startsWith("/") || page.pattern.startsWith("^/") ? parsedUrl.pathname : pageUrl;
      const m = re.exec(subject);
      if (!m) continue;
      matchedPageId = page.id || null;
      const vars = {{
        scheme: parsedUrl ? parsedUrl.protocol.replace(":", "") : "https",
        host,
        path: parsedUrl ? parsedUrl.pathname : "",
        url: pageUrl,
        ...(m.groups || {{}})
      }};

      if (Array.isArray(page.conditions)) {{
        for (const cond of page.conditions) {{
          if (!cond.selector || !cond.pattern) continue;
          const cRe = new RegExp(cond.pattern);
          for (const el of Array.from(document.querySelectorAll(cond.selector))) {{
            if (cRe.test(el.textContent || "") && ["restricted", "authRequired"].includes(cond.status)) {{
              restrictedMessage = cond.message || "Restricted content";
              break;
            }}
          }}
          if (restrictedMessage) break;
        }}
      }}

      const fields = page.fields || {{}};
      const deferred = [];
      for (const [k, rule] of Object.entries(fields)) {{
        if (rule && rule.method === "template") {{
          deferred.push([k, rule]);
          continue;
        }}
        const v = extractField(rule, vars);
        if (v != null) vars[k] = v;
        else if (rule.required) missingFields.push(k);
      }}
      for (const [k, rule] of deferred) {{
        const v = extractField(rule, vars);
        if (v != null) vars[k] = v;
        else if (rule.required) missingFields.push(k);
      }}

      const readParams = PROVIDER_ID === "bilinovel" && typeof window !== "undefined"
        && window.ReadParams && typeof window.ReadParams === "object" ? window.ReadParams : null;
      const readParamText = (key) => {{
        const val = readParams && readParams[key];
        return typeof val === "string" && val.trim() ? val.trim() : null;
      }};
      workIdFromSite = vars.productId || vars.workId || readParamText("articleid") || null;
      extractedTitle = vars.title || null;
      extractedAuthor = vars.author || (PROVIDER_ID === "bilinovel" && matchedPageId === "chapter"
        ? (readParamText("author") || document.querySelector("span.authorname, .au-name a, [rel=author]")?.textContent?.trim() || null) : null);
      chapterId = vars.chapterId || readParamText("chapterid") || null;
      if (matchedPageId === "chapter") {{
        chapterTitle = vars.chapterTitle || vars.title || readParamText("chaptername") || null;
        if (PROVIDER_ID === "bilinovel") {{
          const bookTitleFromPage = readParamText("articlename")
            || document.querySelector(".book-title, .book-name")?.textContent?.trim()
            || document.querySelector(".atitle h3")?.textContent?.trim()
            || null;
          if (bookTitleFromPage) extractedTitle = bookTitleFromPage;
        }}
      }} else {{
        chapterTitle = vars.chapterTitle || null;
      }}
      break;
    }}
  }}

  let kindleLocation = null;
  let spreadMode = "unknown";
  let locationTotal = null;
  let progressPercent = null;

  if (supportedHost && PROVIDER_ID === "kindle-jp") {{
    const validAsin = (token) => token?.length === 10 && /^[A-Za-z0-9]{{10}}$/.test(token);
    const query = [...parsedUrl.searchParams].find(([key]) => key.toLowerCase() === "asin")?.[1];
    workIdFromSite = validAsin(query) ? query.toUpperCase() : null;
    if (!workIdFromSite) {{
      const segments = parsedUrl.pathname.split("/");
      for (const [index, segment] of segments.entries()) {{
        const name = segment.toLowerCase();
        const candidate = name === "dp" || name === "ebook" ? segments[index + 1]
          : name === "gp" && segments[index + 1]?.toLowerCase() === "product" ? segments[index + 2] : null;
        if (validAsin(candidate)) {{
          workIdFromSite = candidate.toUpperCase();
          break;
        }}
      }}
    }}

    if (isKindleReaderHost) {{
      matchedPageId = matchedPageId || "reader";
      const titleEl = document.querySelector(".top-chrome__book-title, .fixed-book-title, #kindleReader_bookTitle, [data-testid=book-title], .kr-book-title, .book-title, header h1");
      if (titleEl && titleEl.textContent && titleEl.textContent.trim()) {{
        extractedTitle = titleEl.textContent.trim();
      }} else if (!extractedTitle && pageTitle && !/^kindle(?:\s+cloud\s+reader)?$/i.test(pageTitle)) {{
        extractedTitle = pageTitle.replace(/[-|]\s*Kindle Cloud Reader$/i, "").trim() || null;
      }}
      const authorEl = document.querySelector("#kindleReader_bookAuthor, [data-testid='book-author'], .kr-book-author, .book-author");
      if (authorEl && authorEl.textContent && authorEl.textContent.trim()) {{
        extractedAuthor = authorEl.textContent.trim();
      }}

      const progress = readKindleProgress();
      kindleLocation = progress?.location ?? null;
      locationTotal = progress?.total ?? null;
      progressPercent = progress?.percent ?? null;

      const spreadAttrEl = document.querySelector("[data-spread]");
      const spreadAttr = spreadAttrEl ? spreadAttrEl.getAttribute("data-spread") : null;
      if (["paired", "two-page", "2"].includes(spreadAttr)) {{
        spreadMode = "paired";
      }} else if (["single", "one-page", "1"].includes(spreadAttr)) {{
        spreadMode = "single";
      }} else {{
        const cols = Array.from(document.querySelectorAll(".kr-column, .kindleReader_page, .page-column, [id*='column_'], #kr-renderer .kg-full-page-img, #kr-renderer img, iframe, canvas"))
          .map((el) => el.getBoundingClientRect())
          .filter((r) => r.width > 120 && r.height > 160 && r.bottom > 0 && r.right > 0 && r.left < window.innerWidth);
        let pairedFound = false;
        for (let i = 0; i < cols.length; i++) {{
          for (let j = i + 1; j < cols.length; j++) {{
            if (Math.abs(cols[i].top - cols[j].top) < 48 && Math.abs(cols[i].left - cols[j].left) > 100) {{
              pairedFound = true;
              break;
            }}
          }}
          if (pairedFound) break;
        }}
        spreadMode = pairedFound ? "paired" : (cols.length >= 1 ? "single" : "unknown");
      }}
    }}
  }}

  const identityKey = workIdFromSite
    ? (profileId === "kindle-jp" ? `kindle-jp:${{workIdFromSite}}` : `site:${{profileId}}:${{workIdFromSite}}`)
    : null;

  let direction = "vertical-rl";
  let paragraphIndex = null;
  let charOffset = null;
  let firstLineSnippet = null;

  const readingPage = ["chapter", "reading", "reader", "cloud-reader"].includes(matchedPageId);
  let bodyContainer = null;
  for (const sel of bodySelectors) {{
    const el = document.querySelector(sel);
    if (el && (el.textContent || "").trim().length > 0) {{
      bodyContainer = el;
      break;
    }}
  }}

  if (bodyContainer && readingPage && !isKindleReaderHost && !restrictedMessage && !loginWall) {{
    const cs = window.getComputedStyle(bodyContainer);
    const rootCs = window.getComputedStyle(document.documentElement);
    const wm = String((cs && cs.writingMode) || (rootCs && rootCs.writingMode) || "horizontal-tb").toLowerCase();
    const isVerticalRl = wm.includes("vertical-rl");
    direction = isVerticalRl ? "vertical-rl" : "horizontal-tb";

    spreadMode = parseInt(cs.columnCount || "1", 10) >= 2 ? "paired" : "single";

    const anchor = captureFirstLine(bodyContainer, isVerticalRl);
    if (anchor) ({{ paragraphIndex, charOffset, firstLineSnippet }} = anchor);
  }} else if (isKindleReaderHost) {{
    const isRtlKindle = Boolean(
      document.querySelector("#kr-scrubber-bar.rtl, [dir='rtl'], #kr-chevron-left[aria-label*='Next' i]")
    );
    if (!isRtlKindle) {{
      const contentSelector = "#kindleReader_content, .kindleReader_page, [data-testid='book-content']";
      let readerEl = document.querySelector(contentSelector);
      if (!readerEl) {{
        const readerFrame = document.querySelector("iframe#KindleReaderIFrame")?.contentDocument;
        readerEl = readerFrame?.querySelector(contentSelector) || readerFrame?.body || document.body;
      }}
      if (readerEl) {{
        const wm = String(window.getComputedStyle(readerEl).writingMode || "").toLowerCase();
        if (wm.includes("horizontal-tb")) direction = "horizontal-tb";
      }}
    }}
  }}

  let precision = "chapter-only";
  if (paragraphIndex != null && charOffset != null) {{
    precision = "first-line";
  }} else if (kindleLocation != null) {{
    precision = "kindle-location";
  }}

  if (["detail", "chapter"].includes(matchedPageId)) {{
    if (!identityKey) missingFields.push("identityKey");
    if (!extractedTitle) missingFields.push("title");
  }}
  const status = loginWall || restrictedMessage ? "authRequired"
    : !supportedHost || !matchedPageId ? "unmatchedUrl"
    : missingFields.length ? "missingFields"
    : identityKey && ((readingPage && chapterId && firstLineSnippet)
      || (matchedPageId === "reader" && kindleLocation)) ? "ready"
    : "positionUnavailable";
  const messages = {{
    authRequired: restrictedMessage || "Sign-in or browser verification is required.",
    unmatchedUrl: "The URL does not match an enabled page rule.",
    missingFields: "Missing fields: " + [...new Set(missingFields)].sort().join(", "),
    positionUnavailable: "No reading anchor was found on this page."
  }};
  return {{
    status, missingFields: status === "missingFields" ? [...new Set(missingFields)].sort() : [],
    diagnosticMessage: messages[status] || null,
    canPersistPosition: status === "ready", locationTotal, progressPercent,
    url: pageUrl,
    pageTitle,
    matchedPageId,
    restrictedMessage,
    identityKey,
    workIdFromSite,
    title: extractedTitle,
    author: extractedAuthor,
    position: {{
      chapterId,
      chapterTitle,
      url: pageUrl,
      paragraphIndex,
      charOffset,
      firstLineSnippet,
      kindleLocation,
      precision,
      direction,
      spreadMode,
      updatedAt: nowIso
    }}
  }};
}})()"##
    )
}

pub fn build_restore_js(provider_id: &str, position: &SourcePosition) -> String {
    let provider_literal = serde_json::to_string(provider_id).unwrap_or_else(|_| "\"\"".to_string());
    let position_literal = serde_json::to_string(position).unwrap_or_else(|_| "null".to_string());

    let kindle_progress_js = kindle_progress_js();
    format!(
        r##"(async () => {{
  const PROVIDER_ID = {provider_literal};
  const POSITION = {position_literal} || {{}};
  {kindle_progress_js}
  {FIRST_LINE_JS}
  const targetUrl = String(POSITION.url || (window.location && window.location.href) || "");
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const deadline = Date.now() + 8000;

  const host = String((window.location && window.location.hostname) || "").toLowerCase();
  const isKindle = PROVIDER_ID === "kindle-jp" || host.endsWith("amazon.co.jp");

  const samePage = () => {{
    const target = new URL(targetUrl);
    return location.origin === target.origin && location.pathname === target.pathname && location.search === target.search;
  }};
  if (!samePage()) return {{
    restored: false, method: isKindle && POSITION.kindleLocation ? "manual-prompt" : "url-only",
    targetUrl, kindleLocation: POSITION.kindleLocation,
    detail: "The reader redirected or navigated away from the saved page."
  }};
  if (isKindle) {{
    const savedLoc = POSITION.kindleLocation ? String(POSITION.kindleLocation).trim() : "";
    if (!savedLoc) {{
      return {{
        restored: true,
        method: "url-only",
        targetUrl,
        detail: "Opened Kindle reader URL (no saved Kindle Location)."
      }};
    }}

    const locNumber = host === "read.amazon.co.jp" ? normalizeKindleLocation(savedLoc) : null;
    const observe = () => readKindleProgress()?.location;

    if (locNumber && observe() === locNumber) return {{
      restored: true, method: "kindle-goto", targetUrl, kindleLocation: locNumber,
      detail: "The reader is already at the saved Kindle Location."
    }};
    let openedMenu = false;
    const findGotoInput = () => document.querySelector(
      "input[name*='location' i], input[placeholder*='Location' i], input[placeholder*='位置' i], input[aria-label*='Location' i], input[aria-label*='位置' i], #kindleReader_dialog_gotoField, ion-modal input[type='number']"
    );
    while (locNumber && samePage() && Date.now() < deadline) {{
      let input = findGotoInput();

      if (!input && !openedMenu) {{
        const trigger = document.querySelector(
          "#kindleReader_button_goto, [aria-label*='Go to' i], [aria-label*='移動' i], [data-testid*='goto' i]"
        );
        if (trigger && typeof trigger.click === "function") {{
          openedMenu = true;
          trigger.click();
          await sleep(150);
          input = findGotoInput();
        }} else {{
          const readerMenu = document.querySelector("[aria-label='Reader menu'], [aria-label*='メニュー']");
          if (readerMenu && typeof readerMenu.click === "function") {{
            openedMenu = true;
            readerMenu.click();
            await sleep(250);
            const gotoItem = Array.from(document.querySelectorAll("ion-item, [role='menuitem'], button"))
              .find((el) => /Go to Location|位置へ移動|位置に移動/i.test(el.textContent || ""));
            if (gotoItem && typeof gotoItem.click === "function") {{
              gotoItem.click();
              await sleep(250);
              input = findGotoInput();
            }}
          }}
        }}
      }}

      if (input) {{
        const setter = Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype, "value");
        if (setter && setter.set) {{
          setter.set.call(input, locNumber);
        }} else {{
          input.value = locNumber;
        }}
        input.dispatchEvent(new Event("input", {{ bubbles: true }}));
        input.dispatchEvent(new Event("change", {{ bubbles: true }}));
        input.dispatchEvent(new KeyboardEvent("keydown", {{ key: "Enter", code: "Enter", keyCode: 13, bubbles: true }}));
        const submitBtn = document.querySelector(
          "#kindleReader_dialog_gotoSubmit, [data-testid*='goto-submit' i], ion-button.go-to-modal-button-primary"
        );
        if (submitBtn && typeof submitBtn.click === "function") {{
          submitBtn.click();
        }}
        while (samePage() && Date.now() < deadline) {{
          if (observe() === locNumber) return {{
            restored: true, method: "kindle-goto", targetUrl,
            kindleLocation: locNumber, detail: "Kindle Location verified after navigation."
          }};
          await sleep(200);
        }}
        break;
      }}

      await sleep(200);
    }}

    return {{
      restored: false,
      method: "manual-prompt",
      targetUrl,
      kindleLocation: savedLoc,
      detail: "The saved Kindle Location could not be verified. Navigate to it and confirm manually."
    }};
  }}

  function findReadyContainer() {{
    const explicit = document.querySelector("#acontent p, #acontent img");
    if (explicit) return document.querySelector("#acontent");
    const desktopExplicit = document.querySelector("#TextContent p, #TextContent img");
    if (desktopExplicit) return document.querySelector("#TextContent");
    for (const sel of bodySelectors) {{
      const el = document.querySelector(sel);
      if (el && (el.querySelector("p, img") || (el.textContent || "").trim().length > 0)) {{
        return el;
      }}
    }}
    return null;
  }}

  let container = findReadyContainer();
  while (!container && Date.now() < deadline) {{
    await sleep(150);
    container = findReadyContainer();
  }}

  if (!container) {{
    return {{
      restored: false,
      method: "url-only",
      targetUrl,
      detail: "Timed out after 8s waiting for chapter body (#acontent p, #acontent img)."
    }};
  }}

  if (POSITION.paragraphIndex == null) {{
    return {{
      restored: true,
      method: "chapter-only",
      targetUrl,
      detail: "Chapter content ready (chapter-only position)."
    }};
  }}

  const paragraphIndex = POSITION.paragraphIndex;
  const requestedChar = POSITION.charOffset;
  const savedSnippet = normalizeSnippet(POSITION.firstLineSnippet);
  const targetPara = collectBodyParagraphs(container)[paragraphIndex];
  const chapterOnly = {{
    restored: true, verifiedSnippet: false, method: "chapter-only", targetUrl,
    detail: "Chapter opened. The saved first-line snippet could not be verified."
  }};
  if (!targetPara || !Number.isInteger(requestedChar) || requestedChar < 0
    || requestedChar >= targetPara.textContent.length || !savedSnippet
    || !normalizeSnippet(targetPara.textContent.slice(requestedChar)).startsWith(savedSnippet)) {{
    container.scrollIntoView({{ block: "start", inline: "start" }});
    return chapterOnly;
  }}

  const {{ segments }} = buildTextSegments(targetPara);
  const targetRect = measureCharRect(document.createRange(), segments, requestedChar);
  if (targetRect.width === 0 && targetRect.height === 0) return chapterOnly;

  const isVerticalRl = window.getComputedStyle(container).writingMode.includes("vertical-rl");
  const {{ bounds, scroller }} = readingViewport(container, isVerticalRl);
  const deltaX = isVerticalRl ? targetRect.right - bounds.right : 0;
  const deltaY = isVerticalRl ? 0 : targetRect.top - bounds.top;
  (scroller || window).scrollBy({{ left: deltaX, top: deltaY, behavior: "instant" }});

  await sleep(100);
  if (!samePage()) return {{ restored: false, method: "url-only", targetUrl, detail: "Reader navigated away." }};
  container = findReadyContainer();
  const visible = container && captureFirstLine(container, window.getComputedStyle(container).writingMode.includes("vertical-rl"));
  if (!visible || visible.paragraphIndex !== paragraphIndex || visible.charOffset !== requestedChar
    || normalizeSnippet(visible.firstLineSnippet) !== savedSnippet) return chapterOnly;
  return {{
    restored: true,
    verifiedSnippet: true,
    method: "first-line-dom",
    targetUrl,
    detail: `Restored first-line anchor at paragraph ${{paragraphIndex}}, char ${{requestedChar}} (${{isVerticalRl ? "vertical-rl" : "horizontal-tb"}}).`
  }};
}})()"##
    )
}

pub fn parse_probe_result(raw_json: &str) -> Result<ProbeResult, CoreError> {
    let mut probe: ProbeResult = serde_json::from_str(raw_json).or_else(|_| {
        let inner: String = serde_json::from_str(raw_json)?;
        serde_json::from_str(&inner)
    })?;
    let position = &probe.position;
    let reading_page = matches!(
        probe.matched_page_id.as_deref(),
        Some("chapter" | "reading" | "reader" | "cloud-reader")
    );
    let text_anchor = position.chapter_id.as_deref().is_some_and(|id| !id.trim().is_empty())
        && position.paragraph_index.is_some() && position.char_offset.is_some()
        && position.first_line_snippet.as_deref().is_some_and(|snippet| !snippet.trim().is_empty());
    let kindle_anchor = probe.matched_page_id.as_deref() == Some("reader")
        && position.kindle_location.as_deref().is_some_and(|location| {
            location.bytes().all(|byte| byte.is_ascii_digit())
                && location.bytes().any(|byte| (b'1'..=b'9').contains(&byte))
        });
    probe.can_persist_position &= probe.status == ProviderObservationStatus::Ready
        && probe.identity_key.as_deref().is_some_and(|key| !key.trim().is_empty())
        && reading_page && (text_anchor || kindle_anchor);
    if probe.status == ProviderObservationStatus::Ready && !probe.can_persist_position {
        probe.status = ProviderObservationStatus::PositionUnavailable;
        probe.diagnostic_message = Some("The current page did not return a valid reading anchor.".into());
    }
    Ok(probe)
}

pub fn parse_restore_outcome(raw_json: &str) -> Result<RestoreOutcome, CoreError> {
    if let Ok(direct) = serde_json::from_str::<RestoreOutcome>(raw_json) {
        return Ok(direct);
    }
    let inner: String = serde_json::from_str(raw_json)?;
    Ok(serde_json::from_str::<RestoreOutcome>(&inner)?)
}
