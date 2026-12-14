import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Strip block comments and extract CSS rule blocks `{ selector, body }`.
 */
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

function findRules(rules, predicate) {
  return rules.filter((r) => predicate(r.selector));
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

/**
 * Evaluate a simple single-element selector against a `<button class="btn hud-chip primary" aria-pressed="true">`
 * element and return its CSS specificity `[ids, classesAndAttrs, types]`, or `null` if it does not match.
 */
function matchPressedPrimaryButton(selector) {
  const s = selector.trim();
  if (!s || /[\s>+~]/.test(s)) return null;
  if (/:(?:hover|focus|focus-visible|active|disabled|before|after)\b/.test(s)) return null;

  let rest = s;
  let classes = 0;
  let types = 0;

  // Handle :not(...) negations
  let negated = false;
  rest = rest.replace(/:not\(([^)]+)\)/g, (_m, inner) => {
    const arg = inner.trim();
    if (arg === ".primary" || arg === ".btn" || arg === ".hud-chip" || arg === "button" || arg === '[aria-pressed="true"]') {
      negated = true;
    }
    classes += 1;
    return "";
  });
  if (negated) return null;

  const typeMatch = rest.match(/^[a-zA-Z][\w-]*/);
  if (typeMatch) {
    if (typeMatch[0].toLowerCase() !== "button") return null;
    types += 1;
    rest = rest.slice(typeMatch[0].length);
  }

  const tokens = rest.match(/(\.[a-zA-Z_][\w-]*|\[[^\]]+\]|#[a-zA-Z_][\w-]*)/g) ?? [];
  if (tokens.join("") !== rest) return null;

  const allowedClasses = new Set([".btn", ".hud-chip", ".primary"]);
  for (const tok of tokens) {
    if (tok.startsWith("#")) return null;
    if (tok.startsWith(".")) {
      if (!allowedClasses.has(tok)) return null;
      classes += 1;
    } else if (tok.startsWith("[")) {
      if (!/^\[aria-pressed\s*=\s*["']?true["']?\]$/.test(tok)) return null;
      classes += 1;
    }
  }

  return [0, classes, types];
}

function resolvePressedPrimaryButtonProps(cssRules) {
  const winners = new Map();
  cssRules.forEach((rule, order) => {
    const spec = matchPressedPrimaryButton(rule.selector);
    if (!spec) return;
    const decls = parseDeclarations(rule.body);
    for (const [prop, val] of decls) {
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

function combinedBodies(rules, predicate) {
  return findRules(rules, predicate)
    .map((r) => r.body)
    .join("\n");
}

/**
 * Validate Android safe-area/immersive bar, modal viewport containment,
 * and EPUB SVG illustration rendering invariants.
 */
export function checkAndroidReaderInvariants(files) {
  const errors = [];
  const cssRules = parseCssRules(files.stylesCss);

  // 1. Safe-area tokens & non-reading / reading chrome insets
  const rootBody = combinedBodies(cssRules, (s) => s === ":root");
  if (!/--safe-top\s*:\s*env\(safe-area-inset-top/.test(rootBody)) {
    errors.push("src/styles.css: :root must define --safe-top backed by env(safe-area-inset-top, 0px).");
  }
  if (!/--safe-bottom\s*:\s*env\(safe-area-inset-bottom/.test(rootBody)) {
    errors.push("src/styles.css: :root must define --safe-bottom backed by env(safe-area-inset-bottom, 0px).");
  }

  const appBody = combinedBodies(cssRules, (s) => s === "#app");
  if (!/padding[^;]*var\(--safe-top\)/.test(appBody)) {
    errors.push("src/styles.css: #app must apply var(--safe-top) padding so non-reading UI clears the Android status bar.");
  }

  const zenBarBody = combinedBodies(cssRules, (s) => s === ".zen-bar");
  if (!/var\(--safe-top\)/.test(zenBarBody)) {
    errors.push("src/styles.css: .zen-bar must account for var(--safe-top).");
  }

  const localTopBody = combinedBodies(cssRules, (s) => s === ".local-zen-top");
  if (!/var\(--safe-top\)/.test(localTopBody)) {
    errors.push("src/styles.css: .local-zen-top must account for var(--safe-top).");
  }

  const localBottomBody = combinedBodies(cssRules, (s) => s === ".local-zen-bottom");
  if (!/var\(--safe-bottom\)/.test(localBottomBody)) {
    errors.push("src/styles.css: .local-zen-bottom must account for var(--safe-bottom).");
  }

  // Native Android immersive reading mode wiring
  if (!files.pluginKt.includes("WindowInsetsCompat.Type.statusBars()")) {
    errors.push("ExternalWebViewPlugin.kt: must control WindowInsetsCompat.Type.statusBars() for reading vs non-reading mode.");
  }
  if (
    !/if\s*\(\s*readingMode\s*\)\s*\{[^}]*controller\.hide\(\s*WindowInsetsCompat\.Type\.statusBars\(\)\s*\)[^}]*\}\s*else\s*\{[^}]*controller\.show\(\s*WindowInsetsCompat\.Type\.statusBars\(\)\s*\)[^}]*\}/s.test(
      files.pluginKt,
    )
  ) {
    errors.push(
      "ExternalWebViewPlugin.kt: must hide Android statusBars() when readingMode is true and show statusBars() in the else branch.",
    );
  }
  if (!/fun\s+onResume\s*\([^)]*\)\s*\{[^}]*applySystemBars\(\)/s.test(files.mainActivityKt)) {
    errors.push("MainActivity.kt: onResume() must re-apply system bar state via applySystemBars().");
  }
  if (!/fun\s+onWindowFocusChanged\s*\([^)]*\)\s*\{[^}]*applySystemBars\(\)/s.test(files.mainActivityKt)) {
    errors.push("MainActivity.kt: onWindowFocusChanged() must re-apply system bar state via applySystemBars().");
  }
  if (!files.appStoreTs.includes("ipc.setReadingMode(")) {
    errors.push("src/state/appStore.ts: must sync reading mode to native shell via ipc.setReadingMode().");
  }

  // 2. Modal / sheet viewport height & horizontal containment
  const dialogBody = combinedBodies(cssRules, (s) => s === "dialog");
  if (/max-height\s*:\s*100dvh\b/.test(dialogBody)) {
    errors.push("src/styles.css: base dialog rule must not use unbounded max-height: 100dvh; subtract safe-area insets and vertical margin.");
  }
  if (!/max-height\s*:\s*calc\([^;]*var\(--safe-top\)[^;]*var\(--safe-bottom\)/.test(dialogBody)) {
    errors.push("src/styles.css: dialog max-height must bound height inside safe-area insets.");
  }

  const sheetBody = combinedBodies(cssRules, (s) => s === ".sheet" || s === "dialog[open].sheet");
  if (!/display\s*:\s*flex/.test(sheetBody) || !/flex-direction\s*:\s*column/.test(sheetBody)) {
    errors.push("src/styles.css: dialog[open].sheet must use display: flex; flex-direction: column so headers/footers stay pinned while body scrolls.");
  }
  if (!/max-height\s*:\s*calc\([^;]*var\(--safe-top\)[^;]*var\(--safe-bottom\)/.test(sheetBody)) {
    errors.push("src/styles.css: .sheet must cap max-height within safe-area insets.");
  }

  const overlayBody = combinedBodies(cssRules, (s) => s === ".overlay-body");
  if (!/min-height\s*:\s*0/.test(overlayBody) || !/overflow-y\s*:\s*auto/.test(overlayBody)) {
    errors.push("src/styles.css: .overlay-body must set min-height: 0 and overflow-y: auto to scroll cleanly inside bounded dialogs.");
  }
  if (!/grid-template-columns\s*:\s*minmax\(0,\s*1fr\)/.test(overlayBody)) {
    errors.push("src/styles.css: .overlay-body must use grid-template-columns: minmax(0, 1fr) to prevent horizontal blowout.");
  }

  for (const [name, source] of Object.entries(files.sheetDialogs ?? {})) {
    if (!source.includes('class="overlay-body"') && !source.includes("overlay-body")) {
      errors.push(`${name}: .sheet modal must place scrollable content inside .overlay-body.`);
    }
  }

  // 3. EPUB SVG illustration rendering (no 0x0 flex collapse) & bounded reader grid width
  const readerWrapBody = combinedBodies(cssRules, (s) => s === ".local-reader-wrap");
  if (!/grid-template-columns\s*:\s*minmax\(0,\s*1fr\)/.test(readerWrapBody)) {
    errors.push("src/styles.css: .local-reader-wrap must set grid-template-columns: minmax(0, 1fr) so long titles cannot expand page 1 wider than the viewport.");
  }
  for (const container of [".epub-image-single", ".epub-image-pane"]) {
    const svgRules = findRules(cssRules, (s) => s === `${container} svg`);
    if (svgRules.length === 0) {
      errors.push(`src/styles.css: missing explicit sizing rule for "${container} svg".`);
    }
    for (const rule of svgRules) {
      if (/(?:^|;)\s*(?:width|height)\s*:\s*auto\b/.test(rule.body)) {
        errors.push(`src/styles.css: "${rule.selector}" must not set width: auto or height: auto on SVG illustrations (causes 0x0 collapse inside flex wrappers).`);
      }
    }
    const svgCombined = svgRules.map((r) => r.body).join("\n");
    if (!/(?:^|;|\n)\s*width\s*:\s*100%/.test(svgCombined) || !/(?:^|;|\n)\s*height\s*:\s*100%/.test(svgCombined)) {
      errors.push(`src/styles.css: "${container} svg" must set width: 100% and height: 100%.`);
    }

    const wrapperBody = combinedBodies(cssRules, (s) => s.startsWith(`${container} :is(`));
    if (!/(?:^|;|\n)\s*width\s*:\s*100%/.test(wrapperBody) || !/(?:^|;|\n)\s*height\s*:\s*100%/.test(wrapperBody)) {
      errors.push(`src/styles.css: "${container}" inner wrappers must set both width: 100% and height: 100% to prevent 0px flex shrink.`);
    }
  }

  // 4. Cross-platform reader gestures & directional next-page edge indicator
  const stageBody = combinedBodies(cssRules, (s) => s === ".local-stage");
  if (!/touch-action\s*:\s*pan-y/.test(stageBody)) {
    errors.push("src/styles.css: .local-stage must set touch-action: pan-y so touch/pen horizontal swipes work on Android and touchscreen laptops.");
  }
  const viewportBody = combinedBodies(cssRules, (s) => s === ".local-viewport");
  if (!/overflow-x\s*:\s*hidden/.test(viewportBody) || !/touch-action\s*:\s*pan-y/.test(viewportBody)) {
    errors.push("src/styles.css: .local-viewport must set overflow-x: hidden and touch-action: pan-y so native horizontal scrolling does not hijack paginated gestures.");
  }
  const leftIndBody = combinedBodies(cssRules, (s) => s === '.local-next-indicator[data-side="left"]');
  const rightIndBody = combinedBodies(cssRules, (s) => s === '.local-next-indicator[data-side="right"]');
  if (!/(?:^|;|\n)\s*left\s*:\s*var\(--safe-left\)/.test(leftIndBody)) {
    errors.push('src/styles.css: .local-next-indicator[data-side="left"] must pin to left: var(--safe-left) for RTL next-page.');
  }
  if (!/(?:^|;|\n)\s*right\s*:\s*var\(--safe-right\)/.test(rightIndBody)) {
    errors.push('src/styles.css: .local-next-indicator[data-side="right"] must pin to right: var(--safe-right) for LTR next-page.');
  }
  if (files.localReaderScreenTsx) {
    if (!files.localReaderScreenTsx.includes("resolveNextPageIndicator(")) {
      errors.push("src/screens/LocalReaderScreen.tsx: must render the directional next-page indicator using resolveNextPageIndicator().");
    }
    if (!files.localReaderScreenTsx.includes('id="seg-local-turn-dir"')) {
      errors.push('src/screens/LocalReaderScreen.tsx: must expose independent RTL/LTR page-turn direction toggle (#seg-local-turn-dir).');
    }
  }
  if (files.localReaderEngineTs) {
    if (!files.localReaderEngineTs.includes("classifyPointerGesture(") || !files.localReaderEngineTs.includes("createWheelTurnController(")) {
      errors.push("src/reader/localReaderEngine.ts: must attach cross-platform pointer and wheel gesture handlers.");
    }
    if (!files.localReaderEngineTs.includes("resolveEpubHref(")) {
      errors.push("src/reader/localReaderEngine.ts: must handle internal EPUB TOC/chapter anchor links via resolveEpubHref().");
    }
    for (const ev of ["pointerdown", "pointerup", "pointercancel", "wheel", "click"]) {
      if (!files.localReaderEngineTs.includes(`removeEventListener("${ev}"`)) {
        errors.push(`src/reader/localReaderEngine.ts: must clean up "${ev}" gesture/link listener in teardown.`);
      }
    }
    if (/const\s+curZero\s*=\s*this\.getCurrentZeroBasedPage\(\)/.test(files.localReaderEngineTs)) {
      errors.push("src/reader/localReaderEngine.ts: applyPageTurn() must use authoritative this.currentPage - 1 rather than clamped getCurrentZeroBasedPage() so short final pages can advance to the next chapter.");
    }
    if (!files.localReaderEngineTs.includes("contentEl.style.minWidth = `${totalSpanPages * this.pageStride}px`")) {
      errors.push("src/reader/localReaderEngine.ts: vertical-rl applyReflowLayout() must pad final page minWidth to totalSpanPages * pageStride so short trailing pages do not clamp scrollLeft.");
    }
  }

  // 5. Single-row navigation (no multi-row wrapped tab wall on mobile)
  if (/container-type\s*:/.test(appBody)) {
    errors.push("src/styles.css: #app must not set container-type (traps position: fixed bottom navigation and zen bars inside the scrollable document box).");
  }
  const navBaseBody = combinedBodies(cssRules, (s) => s === "#nav" || s === "nav");
  if (/flex-wrap\s*:\s*wrap\b/.test(navBaseBody)) {
    errors.push("src/styles.css: #nav must not use flex-wrap: wrap (causes multi-row tab overflow on Android).");
  }
  if (!/#nav\s*\{[^}]*position\s*:\s*fixed[^}]*bottom\s*:\s*0[^}]*grid-template-columns\s*:\s*repeat\(5,\s*minmax\(0,\s*1fr\)\)/s.test(files.stylesCss)) {
    errors.push("src/styles.css: mobile @media (max-width: 720px) must render #nav as a single-row fixed bottom tab bar (grid-template-columns: repeat(5, minmax(0, 1fr))).");
  }

  // 6. Android EPUB & PDF app picker registration + cold/warm intent forwarding
  if (files.androidManifestXml) {
    for (const token of [
      "android.intent.action.VIEW",
      'android:mimeType="application/epub+zip"',
      'android:mimeType="application/pdf"',
      'android:scheme="content"',
    ]) {
      if (!files.androidManifestXml.includes(token)) {
        errors.push(`AndroidManifest.xml: must register ${token} so Android app picker lists Shuyu for EPUB and PDF files.`);
      }
    }
  }
  if (!files.mainActivityKt.includes("onNewIntent") || !files.mainActivityKt.includes("handleIncomingIntent")) {
    errors.push("MainActivity.kt: must handle incoming EPUB/PDF intents in both onCreate() and onNewIntent() via ExternalWebViewPlugin.handleIncomingIntent().");
  }
  if (!files.pluginKt.includes("takePendingOpenFile") || !files.pluginKt.includes("app-open-local-file")) {
    errors.push("ExternalWebViewPlugin.kt: must expose takePendingOpenFile and emit app-open-local-file so cold-start and warm-start EPUB/PDF intents are never dropped.");
  }

  // 7. BackendAdapter state must be managed BEFORE any main window/webview is created
  //    (otherwise Android WebView boots asynchronously and fires startup IPCs before .manage()).
  if (files.tauriLibRs) {
    const manageIdx = files.tauriLibRs.indexOf("app.manage(BackendAdapter::new(");
    const mobileBuildIdx = files.tauriLibRs.indexOf("WebviewWindowBuilder::from_config(");
    const desktopBuildIdx = files.tauriLibRs.indexOf("WindowBuilder::from_config(");
    if (manageIdx < 0) {
      errors.push("src-tauri/src/lib.rs: must register BackendAdapter via app.manage(BackendAdapter::new(...)).");
    } else {
      if (mobileBuildIdx >= 0 && manageIdx > mobileBuildIdx) {
        errors.push("src-tauri/src/lib.rs: app.manage(BackendAdapter::new(...)) must run BEFORE WebviewWindowBuilder::from_config(...) so Android WebView startup IPCs never fail with 'state not managed for field adapter'.");
      }
      if (desktopBuildIdx >= 0 && manageIdx > desktopBuildIdx) {
        errors.push("src-tauri/src/lib.rs: app.manage(BackendAdapter::new(...)) must run BEFORE WindowBuilder::from_config(...) so Desktop WebView startup IPCs never race state initialization.");
      }
    }
  }

  // 8. Top-center HUD & rolling reminder ticker overflow/accessibility invariants
  const hudCenterBody = combinedBodies(cssRules, (s) => s === ".local-hud-center");
  if (!/min-width\s*:\s*0/.test(hudCenterBody) || !/overflow\s*:\s*hidden/.test(hudCenterBody)) {
    errors.push("src/styles.css: .local-hud-center must set min-width: 0 and overflow: hidden to prevent horizontal overflow on narrow mobile screens.");
  }
  if (!/@media\s*\(\s*prefers-reduced-motion\s*:\s*reduce\s*\)[^{]*\{[\s\S]*\.local-hud-ticker/.test(files.stylesCss)) {
    errors.push("src/styles.css: must provide a prefers-reduced-motion: reduce fallback for .local-hud-ticker.");
  }
  if (files.localReaderScreenTsx) {
    if (!files.localReaderScreenTsx.includes('id="local-hud-center"') || !files.localReaderScreenTsx.includes('id="hud-metrics-picker"')) {
      errors.push("src/screens/LocalReaderScreen.tsx: must expose #local-hud-center and #hud-metrics-picker controls.");
    }
  }
  if (!files.pluginKt.includes("fun getBatteryStatus")) {
    errors.push("ExternalWebViewPlugin.kt: must expose native getBatteryStatus command for Android battery HUD metric.");
  }
  const pressedPrimary = resolvePressedPrimaryButtonProps(cssRules);
  const pressedBg = pressedPrimary.get("background-color")?.val ?? pressedPrimary.get("background")?.val ?? "";
  const pressedColor = pressedPrimary.get("color")?.val ?? "";
  if (pressedBg && pressedColor && pressedBg === pressedColor) {
    errors.push(
      `src/styles.css: pressed primary button (button.primary[aria-pressed="true"], e.g. selected .hud-chip) resolves identical foreground and background (${pressedColor} on ${pressedBg}), hiding button text.`,
    );
  }

  return errors;
}

export function loadRepoFiles(repoRoot) {
  const read = (rel) => fs.readFileSync(path.join(repoRoot, rel), "utf8");
  return {
    stylesCss: read("src/styles.css"),
    appStoreTs: read("src/state/appStore.ts"),
    mainActivityKt: read("src-tauri/gen/android/app/src/main/java/xyz/kgyproduction/shuyu/MainActivity.kt"),
    pluginKt: read("src-tauri/plugins/external-webview/android/src/main/java/xyz/kgyproduction/shuyu/externalwebview/ExternalWebViewPlugin.kt"),
    androidManifestXml: read("src-tauri/gen/android/app/src/main/AndroidManifest.xml"),
    localReaderScreenTsx: read("src/screens/LocalReaderScreen.tsx"),
    localReaderEngineTs: read("src/reader/localReaderEngine.ts"),
    tauriLibRs: read("src-tauri/src/lib.rs"),
    sheetDialogs: {
      "src/components/LocalImportDialog.tsx": read("src/components/LocalImportDialog.tsx"),
      "src/components/RelationDialog.tsx": read("src/components/RelationDialog.tsx"),
      "src/components/MissingContentDialog.tsx": read("src/components/MissingContentDialog.tsx"),
      "src/components/SyncConflictDialog.tsx": read("src/components/SyncConflictDialog.tsx"),
      "src/components/UpdateDialog.tsx": read("src/components/UpdateDialog.tsx"),
      "src/components/WorkDetailsDialog.tsx": read("src/components/WorkDetailsDialog.tsx"),
    },
  };
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const __dirname = path.dirname(fileURLToPath(import.meta.url));
  const repoRoot = path.resolve(__dirname, "..");
  const errors = checkAndroidReaderInvariants(loadRepoFiles(repoRoot));
  if (errors.length > 0) {
    for (const err of errors) {
      console.error(`android-reader-invariants: ${err}`);
    }
    process.exit(1);
  }
  console.log("android-reader-invariants: OK (safe-area, reading status bar, bounded modals, SVG illustrations)");
}
