# Local Reader Top-Center HUD & Rolling Reminders Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add a toggleable top-center reading HUD (up to 2 user-selected metrics across 7 options including cross-platform OS battery) and right-to-left rolling status reminders (sync lifecycle, rest breaks, last-page milestone) to Shuyu's local file reader (`LocalReaderScreen`).

**Architecture:** Persist HUD and reminder preferences inside existing SQLite `ReaderSettings` JSON (`#[serde(default)]`, zero schema migration), expose one cross-platform `get_battery_status` Tauri IPC command using zero-crate OS APIs per platform, implement pure page-speed / continuous-timer / rolling-reminder-queue logic in `src/reader/readingHud.ts`, emit sync reminders from `appStore.ts`, and render the 3-column `.local-zen-top` center slot and Reading Tools controls in `LocalReaderScreen.tsx` + `styles.css`.

**Tech Stack:** Rust (`reader-core`, `tauri` 2), Kotlin (`ExternalWebViewPlugin.kt`), TypeScript, Solid 2.0, CSS, Node `--test`, Cargo test (`--offline`).

**Spec:** `docs/superpowers/specs/2026-12-14-reader-hud-reminders-design.md`

## Global Constraints

- Scope is local file reader (`LocalReaderScreen` — EPUB, PDF, TXT) only; `ExternalReaderScreen` is untouched.
- Zero new Rust crates, zero new npm packages, zero new Android manifest permissions; `cargo test --offline` and `cargo check --all-targets --offline` must pass.
- All new `ReaderSettings` fields use `#[serde(default)]` for backward compatibility with existing SQLite `app_settings` JSON; `hudMetrics` is deduplicated and clamped to at most 2 items in both Rust and UI.
- Preserve `.local-reader-wrap` `grid-template-columns: minmax(0, 1fr)` and all existing checks in `scripts/check-android-reader-invariants.mjs`; never cause horizontal overflow at 411px mobile width.
- Respect `@media (prefers-reduced-motion: reduce)` by falling back from horizontal roll to opacity fade.
- Never touch pre-existing unrelated working tree changes (`src-tauri/gen/android/app/build.gradle.kts`, `src-tauri/gen/android/gradlew`).

## Review Focus

1. **Legacy `ReaderSettings` JSON deserialization & malformed `hudMetrics`:** Existing databases store `{"fontSize":19,"fontFamily":"serif"}` without new fields, or a caller may pass duplicate or >2 metrics or out-of-range `restReminderMinutes`. Rust must deserialize defaults cleanly, deduplicate preserving order, truncate to 2, and clamp `restReminderMinutes` to `0..=180` (pinned in Task 1).
2. **Desktop PC without battery / unexpected `pmset` or sysfs output:** `get_battery_status` must return `{ levelPercent: null, charging: null }` without erroring on desktops lacking a battery or on malformed lines, and the HUD must display `--` cleanly (pinned in Task 2 & Task 3).
3. **Rapid flips, idle gaps, TOC jumps, and app pause distorting `readSpeed`:** Rapidly flipping (<2s/page), sitting idle (>5m/page), jumping via TOC/sync, or pausing the app must never poison `readSpeed` or `chapterEta`/`bookEta`; fewer than 2 valid samples must display `-- 頁/分` (pinned in Task 3).
4. **No-op `autoSync` spamming reminders & `sync-start` stuck forever:** Early-exit no-op syncs (no configured account or push-only pause with 0 pending changes) must NOT push `同步進度中…`; live `sync-start` must be replaced immediately by terminal sync reminders (`sync-done` / `sync-jumped` / `sync-conflict` / `sync-error`) and expire via 15s watchdog if never settled (pinned in Task 3 & Task 5).
5. **Continuous timer leak/drift across pause/resume & battery polling when unused:** App pause / `document.hidden` / leaving local reader must reset continuous reading time and rest-reminder thresholds to 0; battery IPC must not be polled when HUD is off, `battery` is not selected, or document is hidden (pinned in Task 3 & Task 6).

---

## File Structure

- Modify: `src-tauri/crates/reader-core/src/types.rs`, `src-tauri/crates/reader-core/src/lib.rs`, `src-tauri/crates/reader-core/tests/stage2_local_tests.rs` — `ReaderHudMetric` enum + `ReaderSettings` fields, defaults, `clamp()`, and persistence tests.
- Create: `src-tauri/src/battery.rs` — Cross-platform OS battery reader (Windows `GetSystemPowerStatus` FFI, macOS `pmset -g batt` parser, Linux `/sys/class/power_supply` parser) + unit tests.
- Modify: `src-tauri/plugins/external-webview/src/lib.rs`, `src-tauri/plugins/external-webview/android/src/main/java/xyz/kgyproduction/shuyu/externalwebview/ExternalWebViewPlugin.kt` — Android native `getBatteryStatus` bridge.
- Modify: `src-tauri/src/backend_adapter.rs`, `src-tauri/src/lib.rs` — `get_battery_status` Tauri command registered for desktop and mobile.
- Modify: `src/types.ts`, `src/ipc.ts`, `src/mock.ts` — `ReaderHudMetric`, `ReaderSettings` extensions, `BatteryStatus`, `ipc.getBatteryStatus()`, and mock fallback.
- Create: `src/reader/readingHud.ts` — Pure reading speed tracker (page-based), continuous reading timer with rest-break trigger, rolling reminder queue, and HUD formatting helpers.
- Create: `src/__tests__/reading-hud.test.ts` — Unit tests for `readingHud.ts` and HUD/reminder behavior.
- Modify: `src/reader/localReaderEngine.ts` — Expose `chapterRemainingPages`, `bookRemainingPages`, forward page-turn callback (`onForwardPageTurn`), and `saveHudSettings` helper.
- Modify: `src/state/appStore.ts` — Reader reminder queue state + sync lifecycle reminder emissions + pause reset hook on `LocalLifecycle`.
- Modify: `src/screens/LocalReaderScreen.tsx`, `src/styles.css` — 3-column `.local-zen-top`, top-center HUD + right-to-left rolling ticker, battery polling effect, Reading Tools drawer section (`#tools`).
- Modify: `scripts/check-android-reader-invariants.mjs`, `src/__tests__/android-mobile-regressions.test.ts` — Invariant guards for top-center HUD overflow safety and reduced-motion/teardown hygiene.

---

### Task 1: Extend `ReaderSettings` in Rust (`reader-core`)

**Files:**
- Modify: `src-tauri/crates/reader-core/src/types.rs`
- Modify: `src-tauri/crates/reader-core/src/lib.rs`
- Test: `src-tauri/crates/reader-core/tests/stage2_local_tests.rs`

**Interfaces:**
- Produces:
  - `ReaderHudMetric` enum (`Clock`, `ReadSpeed`, `ContinuousTime`, `ChapterRemainingPages`, `ChapterEta`, `BookEta`, `Battery`) with `#[serde(rename_all = "camelCase")]`
  - `ReaderSettings` fields (`#[serde(default)]`): `hud_enabled: bool` (`true`), `hud_metrics: Vec<ReaderHudMetric>` (`[Clock, ContinuousTime]`), `reminders_enabled: bool` (`true`), `rest_reminder_minutes: u32` (`45`)
  - `ReaderSettings::clamp(&mut self)`: deduplicates `hud_metrics` preserving order, truncates to `<= 2`, clamps `rest_reminder_minutes` to `0..=180`.

- [ ] **Step 1: Write failing Rust tests in `src-tauri/crates/reader-core/tests/stage2_local_tests.rs`**
  Add test verifying:
  - Legacy JSON `{"fontSize":20,"fontFamily":"sans"}` deserializes with `hud_enabled == true`, `hud_metrics == [Clock, ContinuousTime]`, `reminders_enabled == true`, `rest_reminder_minutes == 45`.
  - Saving `ReaderSettings` with `[Battery, Clock, Battery, ReadSpeed]` and `rest_reminder_minutes = 999` clamps and persists `[Battery, Clock]` and `180`.
  - Saving `hud_enabled = false`, `hud_metrics = []`, `reminders_enabled = false`, `rest_reminder_minutes = 0` round-trips cleanly.
- [ ] **Step 2: Run test to verify it fails**
  Run: `cargo test --manifest-path src-tauri/crates/reader-core/Cargo.toml --offline reader_settings`
  Expected: FAIL (missing `ReaderHudMetric` / new fields).
- [ ] **Step 3: Implement `ReaderHudMetric` and `ReaderSettings` extensions in `types.rs` & re-export in `lib.rs`**
- [ ] **Step 4: Run Rust `reader-core` tests**
  Run: `cargo test --manifest-path src-tauri/crates/reader-core/Cargo.toml --offline`
  Expected: PASS (all existing + new tests green).

---

### Task 2: Cross-Platform OS Battery IPC (`get_battery_status`)

**Files:**
- Create: `src-tauri/src/battery.rs`
- Modify: `src-tauri/plugins/external-webview/src/lib.rs`
- Modify: `src-tauri/plugins/external-webview/android/src/main/java/xyz/kgyproduction/shuyu/externalwebview/ExternalWebViewPlugin.kt`
- Modify: `src-tauri/src/backend_adapter.rs`
- Modify: `src-tauri/src/lib.rs`
- Modify: `src/types.ts`, `src/ipc.ts`, `src/mock.ts`

**Interfaces:**
- Produces:
  - Rust `BatteryStatus { pub level_percent: Option<u8>, pub charging: Option<bool> }` (`#[serde(rename_all = "camelCase")]`)
  - Tauri command `get_battery_status` returning `Result<BatteryStatus, String>`
  - TypeScript `BatteryStatus`, `ReaderHudMetric`, extended `ReaderSettings`, `ipc.getBatteryStatus(): Promise<BatteryStatus>`

- [ ] **Step 1: Create `src-tauri/src/battery.rs` with platform readers and unit tests**
  - Pure parser functions `parse_macos_pmset_output(&str) -> BatteryStatus` and `parse_linux_sysfs_values(capacity: Option<&str>, status: Option<&str>) -> BatteryStatus` so parsers run on all OSes in `cargo test`.
  - Windows `GetSystemPowerStatus` via `kernel32` FFI; macOS `tokio::task::spawn_blocking` calling `/usr/bin/pmset -g batt`; Linux scanning `/sys/class/power_supply/*` (`type == "Battery"`).
  - Unit tests covering charging, discharging, charged, desktop no-battery, and malformed inputs.
- [ ] **Step 2: Add Android native `getBatteryStatus` in `ExternalWebViewPlugin.kt` and `external-webview/src/lib.rs`**
  - Kotlin reads sticky `Intent.ACTION_BATTERY_CHANGED` (`EXTRA_LEVEL`, `EXTRA_SCALE`, `EXTRA_STATUS`) with `BatteryManager.BATTERY_PROPERTY_CAPACITY` fallback, returning `{ levelPercent, charging }`.
  - Rust helper `tauri_plugin_external_webview::get_battery_status(&app)` under `#[cfg(target_os = "android")]`.
- [ ] **Step 3: Wire `get_battery_status` in `backend_adapter.rs` and register in both `generate_handler!` blocks in `src-tauri/src/lib.rs`**
- [ ] **Step 4: Mirror `ReaderHudMetric`, `ReaderSettings`, `BatteryStatus`, and `getBatteryStatus` in `src/types.ts`, `src/ipc.ts`, `src/mock.ts`**
- [ ] **Step 5: Verify Rust compilation and battery unit tests**
  Run: `cargo test --manifest-path src-tauri/Cargo.toml --offline battery` and `cargo check --manifest-path src-tauri/Cargo.toml --all-targets --offline`
  Expected: PASS (0 warnings).

---

### Task 3: Pure Reading HUD, Page-Speed Tracker & Rolling Reminder Queue (`src/reader/readingHud.ts`)

**Files:**
- Create: `src/reader/readingHud.ts`
- Test: `src/__tests__/reading-hud.test.ts`

**Interfaces:**
- Consumes: `ReaderHudMetric`, `ReaderSettings`, `BatteryStatus` from `../types.ts`
- Produces:
  - Constants & defaults: `DEFAULT_HUD_METRICS`, `DEFAULT_REST_REMINDER_MINUTES`, `ALL_HUD_METRICS`, `HUD_METRIC_LABELS`, `normalizeReaderSettings(settings)`
  - `createReadingSpeedTracker(options?)`: `{ start(nowMs), recordForwardTurn(pagesDelta, nowMs), resetTurnAnchor(), resetBook(), getPagesPerMinute(nowMs): number | null }`
    - Filters `dwellPerPageMs < 2_000` or `> 300_000`; sliding window of 12 samples within 15 min; requires >= 2 valid samples.
  - `createContinuousReadingTimer()`: `{ start(nowMs), reset(), getElapsedMinutes(nowMs): number, pollRestBreakMinutes(intervalMinutes, nowMs): number | null }`
    - Resets elapsed and last-notified multiple cleanly on `reset()`.
  - `createReminderQueue()`: `{ push(input), active(), dismiss(id), clearGroup(group), clearAll() }` with group replacement, sticky watchdog (15s default), and computed rolling pass duration (`computeReminderDurationMs(text)`).
  - Pure formatters: `formatClock(date)`, `formatReadSpeed(ppm)`, `formatDurationMinutes(mins)`, `formatRemainingPages(pages, isPdf)`, `formatEta(remainingPages, ppm, scope)`, `formatBattery(status)`, `formatHudMetricValue(metric, ctx)`.

- [ ] **Step 1: Write failing unit tests in `src/__tests__/reading-hud.test.ts`**
  Cover all Review Focus items #2, #3, #4, #5:
  - Speed tracker: <2 samples returns `null`, valid single/paired page turns compute accurate pages/min, <2s rapid flip ignored, >5m idle ignored, `resetTurnAnchor()` prevents paused gap contamination, `resetBook()` clears samples.
  - Continuous timer: starts at 0, increments minutes, `reset()` zeroes elapsed and resets rest-break milestones (`45`, `90`), `interval = 0` never triggers.
  - Reminder queue: same-group replacement (`sync-start` sticky replaced by `sync-done` transient), non-sticky advances to queued item on dismiss, sticky watchdog expires stale `sync-start`, different groups queue in order.
  - Formatters: clock `HH:mm`, `1.4 頁/分` vs `-- 頁/分`, `0m` / `24m` / `1h 05m`, `本章剩 4 頁` / `本章末頁` / `剩 12 頁` / `末頁`, ETA `<1m` / `~12m` / `~1h05m` / `--`, battery `85%` / `⚡85%` / `--`.
- [ ] **Step 2: Run test to verify it fails**
  Run: `node --test src/__tests__/reading-hud.test.ts`
  Expected: FAIL (`readingHud.ts` missing).
- [ ] **Step 3: Implement `src/reader/readingHud.ts`**
- [ ] **Step 4: Run tests to verify pass**
  Run: `node --test src/__tests__/reading-hud.test.ts`
  Expected: PASS.

---

### Task 4: Engine Page-Turn & Remaining-Pages Telemetry (`src/reader/localReaderEngine.ts`)

**Files:**
- Modify: `src/reader/localReaderEngine.ts`
- Test: `src/__tests__/reading-hud.test.ts`

**Interfaces:**
- Consumes: `ReaderSettings` from `../types.ts`
- Produces:
  - `LocalReaderSnapshot` fields: `chapterRemainingPages: number`, `bookRemainingPages: number`
  - `LocalReaderCallbacks` optional hook: `onForwardPageTurn?: (event: { pagesDelta: number; reachedBookEnd: boolean }) => void`
  - `LocalReaderEngine` method: `updateSettings(patch: Partial<ReaderSettings>): Promise<void>` (persists via `ipc.saveReaderSettings`, updates internal settings and `onSettingsUpdated`).

- [ ] **Step 1: Extend `LocalReaderSnapshot` and `LocalReaderCallbacks` in `localReaderEngine.ts`**
- [ ] **Step 2: Compute `chapterRemainingPages` and `bookRemainingPages` in `emitSnapshot()` (for EPUB, TXT, and PDF)**
- [ ] **Step 3: Emit `onForwardPageTurn` in `applyPageTurn(deltaSpreads)` ONLY when `deltaSpreads === 1` and the page actually advanced**
  - Report `pagesDelta` (actual page count turned: 1 or 2) and `reachedBookEnd` (`!this.canTurnNext` after turn).
  - Do NOT fire on `jumpToTocItem`, `jumpToPdfPage`, `applySyncedSource`, `resize`, or `deltaSpreads === -1`.
- [ ] **Step 4: Add `updateSettings(patch)` on `LocalReaderEngine`**
- [ ] **Step 5: Run `npx tsc --noEmit` and `npm run test:frontend`**
  Expected: PASS.

---

### Task 5: Store Sync Reminder Emissions & Pause Hook (`src/state/appStore.ts`)

**Files:**
- Modify: `src/state/appStore.ts`
- Test: `src/__tests__/reading-hud.test.ts`

**Interfaces:**
- Consumes: `createReminderQueue`, `computeReminderDurationMs`, `ReaderReminder` from `../reader/readingHud.ts`
- Produces:
  - `LocalLifecycle` optional callback: `onAppPaused?: () => void`, `onAppResumed?: () => void`
  - `AppStoreState.activeReaderReminder: ReaderReminder | null`
  - `AppStoreActions.pushReaderReminder(input)` and `AppStoreActions.clearReaderReminders()`

- [ ] **Step 1: Add reminder queue management to `createAppStore()`**
  - Respect `state.boot.settings.remindersEnabled !== false` when accepting reminders; clear active reminder immediately if user toggles `remindersEnabled` off.
  - Manage single active dismiss timer + 15s sticky watchdog cleanly (no leaked timers).
- [ ] **Step 2: Emit sync lifecycle reminders inside `syncCoordinator.run` (only after early no-op exits) and `toggleSyncOffline(true)`**
  - Start: `同步進度中…` (`group: "sync", sticky: true, tone: "info"`)
  - Conflict: `發現 ${n} 筆同步衝突，請到「同步」處理` (`group: "sync", tone: "warn"`)
  - Live position jumped: `已同步最新閱讀進度` (`group: "sync", tone: "success"`)
  - Clean done: `進度同步完成` (`group: "sync", tone: "success"`)
  - Offline: `離線模式，進度已暫存本機` (`group: "sync", tone: "warn"`)
  - Error: `進度同步失敗，已保留本機進度` (`group: "sync", tone: "warn"`)
- [ ] **Step 3: Invoke `localReader?.onAppPaused?.()` in `handleAppPause()` and `localReader?.onAppResumed?.()` in `handleAppResume()`**
- [ ] **Step 4: Run `npx tsc --noEmit` and `npm run test:frontend`**
  Expected: PASS.

---

### Task 6: Top-Center HUD, Rolling Ticker & Reading Tools UI (`LocalReaderScreen.tsx`, `styles.css`, Invariants)

**Files:**
- Modify: `src/screens/LocalReaderScreen.tsx`
- Modify: `src/styles.css`
- Modify: `scripts/check-android-reader-invariants.mjs`
- Modify: `src/__tests__/android-mobile-regressions.test.ts`

**Interfaces:**
- Consumes: `readingHud.ts`, `LocalReaderSnapshot` (`chapterRemainingPages`, `bookRemainingPages`), `AppStoreState.activeReaderReminder`, `ipc.getBatteryStatus()`

- [ ] **Step 1: Wire HUD state, timers, and battery polling inside `LocalReaderScreen.tsx`**
  - Instantiate `createReadingSpeedTracker()` and `createContinuousReadingTimer()` per mounted local reader; reset continuous timer + speed anchor on `onAppPaused`, `document.hidden`, and unmount; restart continuous timer on resume/ready.
  - 15s tick updates `clock`, `continuousTime`, and polls `restReminderMinutes` (pushing `已連續閱讀 N 分鐘，休息一下` via `actions.pushReaderReminder`).
  - `onForwardPageTurn` feeds speed tracker and pushes `已到達末頁` once per book open when `reachedBookEnd` is true.
  - Dedicated `createEffect` for battery polling: runs ONLY when `hudEnabled && hudMetrics.includes("battery")`, polls immediately + every 60s + on resume while `!document.hidden`, and tears down cleanly when disabled or unmounted.
- [ ] **Step 2: Render `.local-hud-center` in `.local-zen-top` with rolling status ticker and static 0–2 metrics**
  - When `state.activeReaderReminder` is present (and `remindersEnabled !== false`): render `.local-hud-ticker` (`data-tone`, `data-sticky`, `style={{ "--ticker-duration": ... }}`, `role="status"`, `aria-live="polite"`) with keyed span so each new reminder starts cleanly from the right edge.
  - Otherwise when `hudEnabled !== false` and selected metrics > 0: render compact `.local-hud-metrics` (`mono`) with up to 2 values separated by ` · `.
- [ ] **Step 3: Add `頂欄資訊與閱讀提醒` section inside Reading Tools drawer (`#tools`)**
  - Checkbox: `顯示頂欄資訊` (`#chk-hud-enabled`)
  - 7 metric toggle chips (`#hud-metrics-picker`, counter `已選 N / 2`, unselected chips disabled when 2 selected)
  - Checkbox: `顯示閱讀滾動提醒` (`#chk-reminders-enabled`)
  - Segmented selector: `久讀提醒` (`#seg-rest-reminder`: `關閉` / `30 分鐘` / `45 分鐘` / `60 分鐘`)
- [ ] **Step 4: Style `.local-zen-top`, `.local-hud-center`, `.local-hud-ticker` (`@keyframes hud-roll-rtl`), `@media (prefers-reduced-motion: reduce)`, and drawer chips in `src/styles.css`**
- [ ] **Step 5: Add static invariant guards in `scripts/check-android-reader-invariants.mjs` and tests in `src/__tests__/android-mobile-regressions.test.ts`**
  - Verify `.local-zen-top` keeps `var(--safe-top)`, `.local-hud-center` enforces `overflow: hidden` + `min-width: 0`, and `prefers-reduced-motion` handles `.local-hud-ticker`.
- [ ] **Step 6: Run full verification suite**
  - `npm run ci:check`
  - `cargo test --manifest-path src-tauri/Cargo.toml --offline`
  - `cargo check --manifest-path src-tauri/Cargo.toml --all-targets --offline`
  - Independent review via Magpie `codex exec --ephemeral -s read-only -m group/judge`
  - Update `.reader-history/` local conversation & decision record (without committing `.reader-history/`).
