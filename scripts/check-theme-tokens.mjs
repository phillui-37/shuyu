import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const COLOR_PROPS = new Set([
  "color",
  "background",
  "background-color",
  "border",
  "border-color",
  "border-top",
  "border-right",
  "border-bottom",
  "border-left",
  "outline",
  "outline-color",
  "fill",
  "stroke",
  "accent-color",
  "text-decoration-color",
]);

const RAW_COLOR_RE = /#[0-9a-fA-F]{3,8}\b|\brgba?\s*\(|\bhsla?\s*\(/;
const THEME_INVARIANT_COMMENT_RE = /\/\*\s*theme-invariant\b/i;

const REQUIRED_THEME_TOKENS = [
  "--paper",
  "--ink",
  "--dim",
  "--rule",
  "--accent",
  "--on-accent",
  "--tint",
  "--pass",
  "--partial",
  "--warn",
  "--fail",
];

/**
 * Element states evaluated through CSS cascade against WCAG AA (4.5:1) in both light and dark themes.
 * Each entry models an element on a default parent surface (`surface`: "--paper" or "--tint").
 */
const CONTRAST_MATRIX = [
  { label: "body text on paper", tag: "body", classes: [], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".panel text on tint", tag: "div", classes: ["panel"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".info-tip-panel", tag: "div", classes: ["info-tip-panel"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: "default button on paper", tag: "button", classes: ["btn"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: "default button on tint", tag: "button", classes: ["btn"], attrs: {}, surface: "--tint", minRatio: 4.5 },
  { label: "button.primary", tag: "button", classes: ["btn", "primary"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: "button.quiet", tag: "button", classes: ["btn", "quiet"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  {
    label: 'button[aria-pressed="true"]',
    tag: "button",
    classes: ["btn"],
    attrs: { "aria-pressed": "true" },
    surface: "--paper",
    minRatio: 4.5,
  },
  {
    label: 'button.quiet[aria-pressed="true"]',
    tag: "button",
    classes: ["btn", "quiet"],
    attrs: { "aria-pressed": "true" },
    surface: "--paper",
    minRatio: 4.5,
  },
  {
    label: 'button.hud-chip.primary[aria-pressed="true"]',
    tag: "button",
    classes: ["btn", "hud-chip", "primary"],
    attrs: { "aria-pressed": "true" },
    surface: "--paper",
    minRatio: 4.5,
  },
  {
    label: "#nav button",
    tag: "button",
    classes: [],
    attrs: {},
    ancestorIds: ["nav"],
    surface: "--paper",
    minRatio: 4.5,
  },
  {
    label: '#nav button[aria-current="page"]',
    tag: "button",
    classes: [],
    attrs: { "aria-current": "page" },
    ancestorIds: ["nav"],
    surface: "--paper",
    minRatio: 4.5,
  },
  { label: ".nav-dot-badge", tag: "span", classes: ["nav-dot-badge"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".info-tip-btn", tag: "button", classes: ["info-tip-btn"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  {
    label: '.info-tip-btn[aria-expanded="true"]',
    tag: "button",
    classes: ["info-tip-btn"],
    attrs: { "aria-expanded": "true" },
    surface: "--paper",
    minRatio: 4.5,
  },
  { label: ".local-tools-btn", tag: "button", classes: ["btn", "local-tools-btn"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".local-next-indicator", tag: "button", classes: ["local-next-indicator"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".local-hud-metrics", tag: "span", classes: ["local-hud-metrics"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".local-hud-ticker", tag: "div", classes: ["local-hud-ticker"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  {
    label: '.local-hud-ticker[data-tone="warn"]',
    tag: "div",
    classes: ["local-hud-ticker"],
    attrs: { "data-tone": "warn" },
    surface: "--paper",
    minRatio: 4.5,
  },
  {
    label: '.local-hud-ticker[data-tone="success"]',
    tag: "div",
    classes: ["local-hud-ticker"],
    attrs: { "data-tone": "success" },
    surface: "--paper",
    minRatio: 4.5,
  },
  { label: ".alert", tag: "p", classes: ["alert"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".notice", tag: "p", classes: ["notice"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".badge", tag: "span", classes: ["badge"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".badge.accent", tag: "span", classes: ["badge", "accent"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".st-untested", tag: "span", classes: ["st-untested"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".st-pass", tag: "span", classes: ["st-pass"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".st-partial", tag: "span", classes: ["st-partial"], attrs: {}, surface: "--paper", minRatio: 4.5 },
  { label: ".st-fail", tag: "span", classes: ["st-fail"], attrs: {}, surface: "--paper", minRatio: 4.5 },
];

function splitSelectors(selectorText) {
  const parts = [];
  let depth = 0;
  let current = "";
  for (const ch of selectorText) {
    if (ch === "(") depth++;
    else if (ch === ")") depth = Math.max(0, depth - 1);
    if (ch === "," && depth === 0) {
      if (current.trim()) parts.push(current.trim());
      current = "";
    } else {
      current += ch;
    }
  }
  if (current.trim()) parts.push(current.trim());
  return parts;
}

function parseCssRules(css) {
  const clean = css.replace(/\/\*[\s\S]*?\*\//g, "");
  const rules = [];
  const re = /([^{}@]+)\{([^{}]+)\}/g;
  let match;
  while ((match = re.exec(clean)) !== null) {
    const rawSelector = match[1].trim().replace(/\s+/g, " ");
    const body = match[2].trim();
    if (!rawSelector || !body) continue;
    for (const selector of splitSelectors(rawSelector)) {
      rules.push({ selector, body });
    }
  }
  return rules;
}

function parseDeclarations(body) {
  const decls = new Map();
  for (const part of body.split(";")) {
    const idx = part.indexOf(":");
    if (idx < 0) continue;
    const prop = part.slice(0, idx).trim().toLowerCase();
    const val = part.slice(idx + 1).trim();
    if (prop && val) decls.set(prop, val);
  }
  return decls;
}

function parseHexColor(str) {
  const m = str.trim().match(/^#([0-9a-fA-F]{3,4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$/);
  if (!m) return null;
  const h = m[1];
  if (h.length === 3 || h.length === 4) {
    const r = parseInt(h[0] + h[0], 16);
    const g = parseInt(h[1] + h[1], 16);
    const b = parseInt(h[2] + h[2], 16);
    const a = h.length === 4 ? parseInt(h[3] + h[3], 16) / 255 : 1;
    return { r, g, b, a };
  }
  const r = parseInt(h.slice(0, 2), 16);
  const g = parseInt(h.slice(2, 4), 16);
  const b = parseInt(h.slice(4, 6), 16);
  const a = h.length === 8 ? parseInt(h.slice(6, 8), 16) / 255 : 1;
  return { r, g, b, a };
}

function compositeOver(fg, bg) {
  const a = fg.a ?? 1;
  if (a >= 1) return { r: fg.r, g: fg.g, b: fg.b, a: 1 };
  return {
    r: fg.r * a + bg.r * (1 - a),
    g: fg.g * a + bg.g * (1 - a),
    b: fg.b * a + bg.b * (1 - a),
    a: 1,
  };
}

function relativeLuminance(rgb) {
  const lin = (v) => {
    const s = v / 255;
    return s <= 0.04045 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  };
  return 0.2126 * lin(rgb.r) + 0.7152 * lin(rgb.g) + 0.0722 * lin(rgb.b);
}

function contrastRatio(fg, bg) {
  const l1 = relativeLuminance(fg);
  const l2 = relativeLuminance(bg);
  const hi = Math.max(l1, l2);
  const lo = Math.min(l1, l2);
  return (hi + 0.05) / (lo + 0.05);
}

function parseRootTokens(cssRules) {
  const rawTokens = new Map();
  for (const rule of cssRules) {
    if (rule.selector !== ":root") continue;
    for (const [prop, val] of parseDeclarations(rule.body)) {
      if (prop.startsWith("--")) rawTokens.set(prop, val);
    }
  }
  return rawTokens;
}

function parseRgbColor(str) {
  const m = str
    .trim()
    .match(/^rgba?\(\s*(\d+(?:\.\d+)?)\s*[,\s]\s*(\d+(?:\.\d+)?)\s*[,\s]\s*(\d+(?:\.\d+)?)(?:\s*[,/]\s*(\d+(?:\.\d+)?%?))?\s*\)$/i);
  if (!m) return null;
  let a = 1;
  if (m[4] !== undefined) {
    a = m[4].endsWith("%") ? Number(m[4].slice(0, -1)) / 100 : Number(m[4]);
  }
  return { r: Number(m[1]), g: Number(m[2]), b: Number(m[3]), a };
}

function resolveColorValue(expr, rawTokens, mode, surfaceRgb, depth = 0) {
  if (depth > 8 || !expr) return null;
  const trimmed = expr.trim();
  if (trimmed === "transparent") return { r: 0, g: 0, b: 0, a: 0 };
  if (trimmed === "inherit") return null;

  const hex = parseHexColor(trimmed);
  if (hex) return hex;

  const rgb = parseRgbColor(trimmed);
  if (rgb) return rgb;

  // light-dark(a, b)
  const ldMatch = trimmed.match(/^light-dark\(\s*([^,]+)\s*,\s*([^)]+)\s*\)$/);
  if (ldMatch) {
    const branch = mode === "dark" ? ldMatch[2] : ldMatch[1];
    return resolveColorValue(branch, rawTokens, mode, surfaceRgb, depth + 1);
  }

  // var(--name) or var(--name, fallback)
  const varMatch = trimmed.match(/^var\(\s*(--[a-zA-Z0-9-]+)(?:\s*,\s*(.+))?\s*\)$/);
  if (varMatch) {
    const [, name, fallback] = varMatch;
    if (rawTokens.has(name)) {
      return resolveColorValue(rawTokens.get(name), rawTokens, mode, surfaceRgb, depth + 1);
    }
    if (fallback) {
      return resolveColorValue(fallback, rawTokens, mode, surfaceRgb, depth + 1);
    }
    return null;
  }

  // color-mix(in srgb, <color> <pct>%, transparent)
  const mixMatch = trimmed.match(/^color-mix\(\s*in\s+srgb\s*,\s*(.+?)\s+(\d+(?:\.\d+)?)%\s*,\s*transparent\s*\)$/i);
  if (mixMatch) {
    const base = resolveColorValue(mixMatch[1], rawTokens, mode, surfaceRgb, depth + 1);
    if (!base) return null;
    const pct = Number(mixMatch[2]) / 100;
    const mixed = { r: base.r, g: base.g, b: base.b, a: (base.a ?? 1) * pct };
    return surfaceRgb ? compositeOver(mixed, surfaceRgb) : mixed;
  }

  return null;
}

function matchCompound(compound, el) {
  let rest = compound.trim();
  if (!rest) return null;
  if (/:(?:hover|focus|focus-visible|active|disabled|before|after|empty)\b/.test(rest)) return null;

  let ids = 0;
  let classes = 0;
  let types = 0;

  let negated = false;
  rest = rest.replace(/:not\(([^)]+)\)/g, (_m, inner) => {
    const sub = matchCompound(inner.trim(), el);
    if (sub) {
      negated = true;
    } else {
      // Approximate specificity of negated simple selector
      const innerTrim = inner.trim();
      if (innerTrim.startsWith("#")) ids += 1;
      else if (innerTrim.startsWith(".") || innerTrim.startsWith("[")) classes += 1;
      else types += 1;
    }
    return "";
  });
  if (negated) return null;

  const typeMatch = rest.match(/^[a-zA-Z][\w-]*/);
  if (typeMatch) {
    if (typeMatch[0].toLowerCase() !== el.tag) return null;
    types += 1;
    rest = rest.slice(typeMatch[0].length);
  }

  const tokens = rest.match(/(#[a-zA-Z_][\w-]*|\.[a-zA-Z_][\w-]*|\[[^\]]+\])/g) ?? [];
  if (tokens.join("") !== rest) return null;

  const classSet = new Set(el.classes ?? []);
  const attrs = el.attrs ?? {};
  for (const tok of tokens) {
    if (tok.startsWith("#")) {
      if (tok.slice(1) !== el.id) return null;
      ids += 1;
    } else if (tok.startsWith(".")) {
      if (!classSet.has(tok.slice(1))) return null;
      classes += 1;
    } else if (tok.startsWith("[")) {
      const m = tok.match(/^\[\s*([a-zA-Z0-9_-]+)(?:\s*=\s*["']?([^"'\]]+)["']?)?\s*\]$/);
      if (!m) return null;
      const [, attrName, expected] = m;
      if (!(attrName in attrs)) return null;
      if (expected !== undefined && attrs[attrName] !== expected) return null;
      classes += 1;
    }
  }

  return [ids, classes, types];
}

function matchSelector(selector, el) {
  const s = selector.trim();
  if (!s || /[>+~]/.test(s)) return null;
  const parts = s.split(/\s+/);
  if (parts.length === 1) {
    return matchCompound(parts[0], el);
  }
  if (parts.length === 2 && parts[0].startsWith("#")) {
    const ancestorId = parts[0].slice(1);
    if (!(el.ancestorIds ?? []).includes(ancestorId)) return null;
    const targetSpec = matchCompound(parts[1], el);
    if (!targetSpec) return null;
    return [targetSpec[0] + 1, targetSpec[1], targetSpec[2]];
  }
  return null;
}

function resolveElementDeclarations(cssRules, el) {
  const winners = new Map();
  cssRules.forEach((rule, order) => {
    const spec = matchSelector(rule.selector, el);
    if (!spec) return;
    for (const [prop, val] of parseDeclarations(rule.body)) {
      if (prop !== "color" && prop !== "background" && prop !== "background-color") continue;
      const prev = winners.get(prop);
      const cmp = !prev
        ? 1
        : spec[0] - prev.spec[0] || spec[1] - prev.spec[1] || spec[2] - prev.spec[2] || order - prev.order;
      if (cmp >= 0) {
        winners.set(prop, { val, spec, order, selector: rule.selector });
      }
    }
  });
  return winners;
}

function extractColorLinesOutsideRoot(stylesCss) {
  const lines = stylesCss.split(/\r?\n/);
  const violations = [];
  let inRoot = false;
  let inBlockComment = false;
  let braceDepth = 0;

  for (let i = 0; i < lines.length; i++) {
    const rawLine = lines[i];
    const prevLine = i > 0 ? lines[i - 1] : "";

    // Track :root block
    if (!inBlockComment && /:root\s*\{/.test(rawLine)) {
      inRoot = true;
    }
    const strippedForBraces = rawLine.replace(/\/\*[\s\S]*?\*\//g, "");
    for (const ch of strippedForBraces) {
      if (ch === "{") braceDepth++;
      else if (ch === "}") {
        braceDepth = Math.max(0, braceDepth - 1);
        if (braceDepth === 0) inRoot = false;
      }
    }

    // Track multi-line block comments
    let codeLine = rawLine;
    if (inBlockComment) {
      const endIdx = codeLine.indexOf("*/");
      if (endIdx < 0) continue;
      codeLine = codeLine.slice(endIdx + 2);
      inBlockComment = false;
    }
    codeLine = codeLine.replace(/\/\*[\s\S]*?\*\//g, "");
    const startComment = codeLine.indexOf("/*");
    if (startComment >= 0) {
      codeLine = codeLine.slice(0, startComment);
      inBlockComment = true;
    }

    if (inRoot) continue;

    // Inspect each property declaration on this line
    for (const segment of codeLine.split(/[;{}]/)) {
      const colonIdx = segment.indexOf(":");
      if (colonIdx < 0) continue;
      const prop = segment.slice(0, colonIdx).trim().toLowerCase();
      const val = segment.slice(colonIdx + 1).trim();
      if (!COLOR_PROPS.has(prop)) continue;
      if (RAW_COLOR_RE.test(val)) {
        const annotated =
          THEME_INVARIANT_COMMENT_RE.test(rawLine) || THEME_INVARIANT_COMMENT_RE.test(prevLine);
        if (!annotated) {
          violations.push({ line: i + 1, prop, val });
        }
      }
    }
  }
  return violations;
}

function checkTsHardcodedColors(tsFiles) {
  const errors = [];
  const stylePropColorRe =
    /\b(?:color|background|backgroundColor|borderColor|fill|stroke)\s*[:=]\s*["'`][^"'`]*(?:#[0-9a-fA-F]{3,8}\b|rgba?\(|hsla?\()/;
  for (const [relPath, content] of Object.entries(tsFiles ?? {})) {
    const lines = content.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const prev = i > 0 ? lines[i - 1] : "";
      if (stylePropColorRe.test(line)) {
        if (!THEME_INVARIANT_COMMENT_RE.test(line) && !THEME_INVARIANT_COMMENT_RE.test(prev)) {
          errors.push(
            `${relPath}:${i + 1}: hardcoded inline color literal outside global theme; use a CSS class/token or mark with /* theme-invariant: ... */.`,
          );
        }
      }
    }
  }
  return errors;
}

export function checkThemeTokens({ stylesCss, tsFiles = {} }) {
  const errors = [];
  const cssRules = parseCssRules(stylesCss);
  const rawTokens = parseRootTokens(cssRules);

  // Also collect non-:root defined CSS custom properties so we know what exists anywhere
  const allDefinedVars = new Set(rawTokens.keys());
  for (const rule of cssRules) {
    for (const prop of parseDeclarations(rule.body).keys()) {
      if (prop.startsWith("--")) allDefinedVars.add(prop);
    }
  }

  // 1. Required theme tokens must exist and resolve cleanly in both light and dark modes
  for (const token of REQUIRED_THEME_TOKENS) {
    if (!rawTokens.has(token)) {
      errors.push(`src/styles.css: :root must define required theme token ${token}.`);
      continue;
    }
    for (const mode of ["light", "dark"]) {
      const rgb = resolveColorValue(rawTokens.get(token), rawTokens, mode, null);
      if (!rgb) {
        errors.push(`src/styles.css: :root token ${token} failed to resolve to a valid ${mode}-theme color.`);
      }
    }
  }

  // 2. Undefined var(--...) on color properties anywhere in styles.css
  for (const rule of cssRules) {
    for (const [prop, val] of parseDeclarations(rule.body)) {
      if (!COLOR_PROPS.has(prop)) continue;
      for (const m of val.matchAll(/var\(\s*(--[a-zA-Z0-9-]+)/g)) {
        const varName = m[1];
        if (!allDefinedVars.has(varName)) {
          errors.push(
            `src/styles.css: "${rule.selector}" uses undefined color token ${varName} in "${prop}: ${val}". Define ${varName} in :root or use an existing theme token.`,
          );
        }
      }
    }
  }

  // 3. No unannotated hardcoded raw colors outside :root (CSS + TS/TSX)
  for (const v of extractColorLinesOutsideRoot(stylesCss)) {
    errors.push(
      `src/styles.css:${v.line}: hardcoded color outside :root ("${v.prop}: ${v.val}"). Use a :root theme token or annotate intentional fixed artwork with /* theme-invariant: ... */.`,
    );
  }
  errors.push(...checkTsHardcodedColors(tsFiles));

  // 4. WCAG AA (4.5:1) contrast check across light & dark themes for interactive & status states
  for (const mode of ["light", "dark"]) {
    const paperRgb = resolveColorValue("var(--paper)", rawTokens, mode, null);
    const inkRgb = resolveColorValue("var(--ink)", rawTokens, mode, null);
    if (!paperRgb || !inkRgb) continue;

    for (const item of CONTRAST_MATRIX) {
      const surfaceRgb = resolveColorValue(`var(${item.surface})`, rawTokens, mode, paperRgb) ?? paperRgb;
      const decls = resolveElementDeclarations(cssRules, item);

      const rawBg = decls.get("background-color")?.val ?? decls.get("background")?.val;
      const parsedBg = rawBg ? resolveColorValue(rawBg, rawTokens, mode, surfaceRgb) : null;
      const effectiveBg = parsedBg ? compositeOver(parsedBg, surfaceRgb) : surfaceRgb;

      const rawFg = decls.get("color")?.val;
      const parsedFg = rawFg && rawFg !== "inherit" ? resolveColorValue(rawFg, rawTokens, mode, effectiveBg) : inkRgb;
      const effectiveFg = parsedFg ? compositeOver(parsedFg, effectiveBg) : inkRgb;

      const ratio = contrastRatio(effectiveFg, effectiveBg);
      if (ratio < item.minRatio) {
        errors.push(
          `src/styles.css: [${mode}] "${item.label}" contrast ${ratio.toFixed(2)}:1 is below ${item.minRatio}:1 (color=${rawFg ?? "inherit"}, background=${rawBg ?? item.surface}).`,
        );
      }
    }
  }

  return errors;
}

export function loadThemeFiles(repoRoot) {
  const stylesCss = fs.readFileSync(path.join(repoRoot, "src/styles.css"), "utf8");
  const tsFiles = {};
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) {
        if (entry.name === "__tests__") continue;
        walk(full);
      } else if (/\.(ts|tsx)$/.test(entry.name)) {
        const rel = path.relative(repoRoot, full).replace(/\\/g, "/");
        tsFiles[rel] = fs.readFileSync(full, "utf8");
      }
    }
  };
  walk(path.join(repoRoot, "src"));
  return { stylesCss, tsFiles };
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const __dirname = path.dirname(fileURLToPath(import.meta.url));
  const repoRoot = path.resolve(__dirname, "..");
  const errors = checkThemeTokens(loadThemeFiles(repoRoot));
  if (errors.length > 0) {
    for (const err of errors) {
      console.error(`theme-tokens: ${err}`);
    }
    process.exit(1);
  }
  console.log(
    `theme-tokens: OK (${REQUIRED_THEME_TOKENS.length} tokens, ${CONTRAST_MATRIX.length} light+dark WCAG AA pairs)`,
  );
}
