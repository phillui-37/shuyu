import assert from "node:assert/strict";
import test from "node:test";
import { checkThemeTokens, loadThemeFiles } from "../../scripts/check-theme-tokens.mjs";

const repoRoot = process.cwd();

test("global theme tokens and WCAG AA light/dark contrast pass on repository sources", () => {
  const files = loadThemeFiles(repoRoot);
  assert.deepEqual(checkThemeTokens(files), []);
});

test("theme lint catches pressed primary button cascade contrast collision in both light and dark themes", () => {
  const base = loadThemeFiles(repoRoot);
  const broken = checkThemeTokens({
    ...base,
    stylesCss: base.stylesCss.replace(
      'button[aria-pressed="true"]:not(.primary)',
      'button[aria-pressed="true"]',
    ),
  });
  assert.ok(
    broken.some((e: string) => /\[light\].*button\.hud-chip\.primary\[aria-pressed="true"\].*1\.00:1/.test(e)),
    `expected light-mode 1.00:1 contrast failure, got: ${broken.join(" | ")}`,
  );
  assert.ok(
    broken.some((e: string) => /\[dark\].*button\.hud-chip\.primary\[aria-pressed="true"\].*1\.00:1/.test(e)),
    `expected dark-mode 1.00:1 contrast failure, got: ${broken.join(" | ")}`,
  );
});

test("theme lint catches undefined color tokens and dark-only contrast regressions", () => {
  const base = loadThemeFiles(repoRoot);
  const brokenWarn = checkThemeTokens({
    ...base,
    stylesCss: base.stylesCss
      .replace(/^\s*--warn:\s*var\(--partial\);\r?\n/m, "")
      .replace("color: var(--warn);", "color: var(--warn, #9a4a1a);"),
  });
  assert.ok(
    brokenWarn.some((e: string) => /undefined color token --warn/.test(e)),
    "expected undefined --warn token violation",
  );
  assert.ok(
    brokenWarn.some((e: string) => /\[dark\].*\.local-hud-ticker\[data-tone="warn"\]/.test(e)),
    "expected dark-mode WCAG contrast failure for #9a4a1a on dark paper",
  );
});

test("theme lint blocks unannotated raw color literals in CSS and TSX while allowing theme-invariant annotations", () => {
  const base = loadThemeFiles(repoRoot);
  const rawCss = checkThemeTokens({
    ...base,
    stylesCss: `${base.stylesCss}\n.unthemed-chip { color: #ff00aa; }\n`,
  });
  assert.ok(rawCss.some((e: string) => /hardcoded color outside :root/.test(e)));

  const annotatedCss = checkThemeTokens({
    ...base,
    stylesCss: `${base.stylesCss}\n.art-swatch { color: #3a2c24; /* theme-invariant: fixed ink */ }\n`,
  });
  assert.deepEqual(annotatedCss, []);

  const rawTsx = checkThemeTokens({
    ...base,
    tsFiles: {
      ...base.tsFiles,
      "src/screens/FakeScreen.tsx": 'const s = { color: "#123456" };\n',
    },
  });
  assert.ok(rawTsx.some((e: string) => /FakeScreen\.tsx:1:.*hardcoded inline color/.test(e)));
});
