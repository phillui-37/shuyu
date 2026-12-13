# Local Reader Top-Center HUD & Rolling Reminders — Design

- **Date:** 2026-12-14
- **Scope:** Local file reader (`LocalReaderScreen` — EPUB, PDF, TXT)
- **Status:** Draft awaiting user approval

---

## 1. Intent & Why

While reading local books in Shuyu, two gaps hurt usability:

1. **Sync feedback is invisible during reading.** `styles.css` hides `#notice` under `body[data-mode="reader"]`, so automatic background sync events (`autoSync` on open/resume/pause, progress jump, sync failure, and sync conflicts) give zero feedback while the reader screen is active.
2. **Reading telemetry is missing from the reading surface.** In immersive reading mode (especially on Android where `set_reading_mode(true)` hides the OS status bar), users cannot glance at the current time, battery level, reading pace, continuous reading duration, or remaining time without leaving the page or opening the Reading Tools drawer.

The local reader's top bar (`.local-zen-top`) currently leaves its center empty between the chapter title (left) and the `閱讀工具` button (right). Placing a compact, toggleable 2-slot HUD there—and temporarily taking over that same center slot with a right-to-left rolling status ticker for reminders—adds visibility without adding extra chrome rows or covering book content.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- Show up to **2 user-selected metrics** in the top-center of `LocalReaderScreen`, with a master on/off toggle persisted globally in SQLite (`ReaderSettings`).
- Provide **7 selectable HUD metrics**:
  1. Current time (`clock`)
  2. Reading speed in pages/min (`readSpeed`)
  3. Continuous reading time (`continuousTime`, resets on pause / background / leave reader / app quit)
  4. Remaining pages in current chapter (`chapterRemainingPages`; remaining book pages for PDF)
  5. Estimated remaining time in current chapter (`chapterEta`)
  6. Estimated remaining time in book (`bookEta`)
  7. Device battery percentage (`battery`, via platform-native OS APIs)
- Display **right-to-left rolling status reminders** in the top-center slot for:
  - Sync lifecycle: syncing in progress, sync completed, synced & jumped to latest position, offline mode, sync failure, sync conflict alert
  - Continuous-reading rest/eye-care reminder (configurable interval or off)
  - End-of-book last-page milestone
- Work reliably across Windows, macOS, Linux, and Android with zero new external dependencies (`--offline` build compatible).

### Non-Goals
- **External reader (`ExternalReaderScreen`)** is out of scope for this iteration ("file first"). When revisited later, external reader reminders can reuse `.zen-bar`'s existing `span.status` without adding another row.
- **Persistent daily/historical reading logs** (SQLite `reading_sessions` table / "today's total reading time") are out of scope.
- **Per-book HUD overrides** — HUD and reminder settings are global in `ReaderSettings`, matching `fontSize`, `fontFamily`, and `pageTurnDirection`.

### Anti-Goals
- Never add a second header/footer row or reduce text reading area.
- Never cause horizontal overflow on narrow mobile viewports (e.g., 411px Android width) or break existing `scripts/check-android-reader-invariants.mjs` checks.
- Never let TOC jumps, backward flips, resize reflows, or leaving the device idle distort `readSpeed` or ETA estimates.
- Never spam the ticker with "syncing" when `autoSync` exits early as a no-op (e.g., unconfigured sync account or push-only pause with 0 pending changes).

---

## 3. Constraints

- **Offline Rust/Frontend builds:** `cargo test --offline` and `cargo check --offline` must pass without adding crates to `Cargo.toml`.
- **Backward-compatible settings:** `ReaderSettings` is stored as JSON in SQLite `app_settings` (`key = 'reader'`). All new fields must use `#[serde(default)]` and clamp invalid values in `ReaderSettings::clamp()`.
- **No extra Android permissions:** Android battery reading must use standard `ACTION_BATTERY_CHANGED` sticky intent / `BatteryManager` without adding manifest permissions.
- **Accessibility:** Respect `prefers-reduced-motion: reduce` by degrading the right-to-left rolling motion to a clean opacity fade.
- **Layout invariants:** `.local-reader-wrap` must remain `grid-template-columns: minmax(0, 1fr)`; chapter label and `閱讀工具` button must never wrap or clip off-screen.

---

## 4. Approaches Considered

### Approach A (Selected): Extend `ReaderSettings` JSON + Pure TS HUD/Reminder Controller + Thin Per-Platform OS Battery IPC
- Persist HUD & reminder preferences in existing SQLite `app_settings` JSON (`ReaderSettings`) via existing `save_reader_settings` command (zero schema migrations).
- Implement reading speed estimation, continuous reading timer, and rolling reminder queue in a pure, unit-testable TypeScript module (`src/reader/readingHud.ts`).
- Add one thin cross-platform Tauri command `get_battery_status` calling native OS APIs per platform (Windows `GetSystemPowerStatus` FFI, macOS `/usr/bin/pmset -g batt`, Linux `/sys/class/power_supply/BAT*`, Android `ExternalWebViewPlugin.kt` `ACTION_BATTERY_CHANGED` / `BatteryManager`) with zero new crates.

### Approach B (Rejected): Add SQLite Daily Reading Session Table + Full Telemetry Backend
- Adds DB migration, midnight-boundary session splitting, and backend telemetry aggregation for "today's total reading time".
- Rejected because it more than doubles schema/state complexity for functionality outside the requested reset-on-pause continuous timer.

---

## 5. Detailed Design

### 5.1 Settings Schema (`ReaderSettings`)

Extend `ReaderSettings` in `src-tauri/crates/reader-core/src/types.rs` and `src/types.ts`:

```ts
export type ReaderHudMetric =
  | "clock"
  | "readSpeed"
  | "continuousTime"
  | "chapterRemainingPages"
  | "chapterEta"
  | "bookEta"
  | "battery";

export interface ReaderSettings {
  fontSize: number;
  fontFamily: ReaderFontFamily;
  pageTurnDirection?: PageTurnDirection;
  hudEnabled?: boolean;            // default: true
  hudMetrics?: ReaderHudMetric[];  // default: ["clock", "continuousTime"], clamped to max 2 unique
  remindersEnabled?: boolean;      // default: true
  restReminderMinutes?: number;    // default: 45; allowed: 0 (off), 30, 45, 60 (clamped 0..180)
}
```

- **Rust `ReaderSettings::clamp()`**:
  - Deduplicates `hud_metrics` while preserving user order, then truncates to `<= 2` items.
  - Clamps `rest_reminder_minutes` to `0..=180`.
- **Defaults** *(builder call — confirm or adjust)*:
  - `hudEnabled = true`
  - `hudMetrics = ["clock", "continuousTime"]`
  - `remindersEnabled = true`
  - `restReminderMinutes = 45`

### 5.2 Top-Center Layout & Rolling Status Ticker (`.local-zen-top`)

```text
Normal HUD state (up to 2 metrics):
[ 第三二話 標題…        ]   [  02:08 · 1.4 頁/分  ]   [ 閱讀工具 ]

Active rolling reminder (right -> left):
[ 第三二話 標題…        ]   [ ◀── 同步進度中… ──── ]   [ 閱讀工具 ]
```

- `.local-zen-top` uses a 3-column grid:
  `grid-template-columns: minmax(0, 1fr) auto minmax(0, 1fr); align-items: center; gap: 8px;`
  - Left: `.local-chapter-label` (`justify-self: start; min-width: 0; max-width: 100%; overflow: hidden; text-overflow: ellipsis;`)
  - Center: `.local-hud-center` (`justify-self: center; max-width: min(50vw, 280px); min-width: 0; overflow: hidden;`)
  - Right: `#btn-local-tools` (`justify-self: end; white-space: nowrap;`)
- When `hudEnabled === false` AND no reminder is active, `.local-hud-center` renders empty (`auto` shrinks to `0`), preserving full breathing room.
- **Rolling animation (`.local-hud-ticker`)**:
  - Clipped viewport with subtle horizontal edge fade mask so text enters cleanly from the right edge and exits cleanly at the left edge.
  - Keyframes animate the inner label from `translateX(100%)` to `translateX(-100%)` (using container-relative entry via `padding-left: 100%` + `translateX(-100%)` so short and long messages both travel smoothly across the full visible slot at a consistent readable pace, ~3.8s–4.8s per pass).
  - Active reminder carries `role="status"` and `aria-live="polite"`.
  - Under `@media (prefers-reduced-motion: reduce)`, disables horizontal roll and displays centered text with a gentle fade-in/fade-out over ~2.8s.
- **Independence of toggles**:
  - Turning off `hudEnabled` hides static metrics, while `remindersEnabled` independently controls whether rolling reminders may briefly appear in the center slot.

### 5.3 Metrics Calculation (`src/reader/readingHud.ts`)

1. **Current Time (`clock`)**:
   - Local 24-hour `HH:mm` formatted via `Date`, refreshed every 15s while reader is active (keeps minute transitions crisp without per-second re-renders).
2. **Reading Speed (`readSpeed`, unit = pages/min)**:
   - Driven exclusively by user-initiated **forward** page turns in `LocalReaderEngine::applyPageTurn(delta = +1)`.
   - Excludes TOC jumps, internal link jumps, synced position jumps, resize reflows, and backward turns.
   - `pagesDelta` = actual page count advanced (`1` in single-page mode; `2` in paired spread when advancing a full spread, or `1` when advancing onto the final odd page).
   - For each forward turn, computes `dwellPerPageMs = (now - lastTurnAtMs) / pagesDelta`:
     - Drops `< 2,000 ms/page` (rapid flipping / skimming)
     - Drops `> 300,000 ms/page` (5 min idle)
     - `pause()` / `reset()` clears `lastTurnAtMs` so backgrounded time never contaminates the next page turn.
   - Sliding window of last **12 valid samples** within **15 minutes**.
   - Requires **≥ 2 valid samples** before showing a numeric value (`X.X 頁/分`, 1 decimal); otherwise shows `-- 頁/分`.
   - Resets whenever a different book/source is opened.
3. **Continuous Reading Time (`continuousTime`)**:
   - Starts at `0` when local reader reaches `phase === "ready"`.
   - Formats `< 60m` as `Nm` (starting at `0m`) and `≥ 60m` as `Nh MMm` (e.g., `1h 05m`).
   - **Resets to `0`** on:
     - `handleAppPause()` / `document.hidden === true` / `app-lifecycle-state: paused`
     - Leaving `LocalReaderScreen`
     - App quit (in-memory only)
   - Restarts from `0` automatically when returning to foreground while still in `LocalReaderScreen`.
4. **Remaining Pages (`chapterRemainingPages`)**:
   - EPUB / TXT: `Math.max(0, totalPagesInChapter - currentEndPageInChapter)` → `本章剩 N 頁` (or `本章末頁` when `0`).
   - PDF: `Math.max(0, pdfNumPages - currentEndPdfPage)` → `剩 N 頁` (or `末頁` when `0`).
   - Exposed from `LocalReaderEngine` in `LocalReaderSnapshot` alongside `bookRemainingPages`.
5. **Chapter ETA (`chapterEta`) & Book ETA (`bookEta`)**:
   - Computed directly from `remainingPages / pagesPerMinute`:
     - `< 1 min` → `本章 <1m` / `全書 <1m`
     - `< 60 min` → `本章 ~Nm` / `全書 ~Nm`
     - `≥ 60 min` → `本章 ~NhMm` / `全書 ~NhMm`
     - No stable `readSpeed` yet → `本章 --` / `全書 --` (when remaining pages is `0`, shows `本章末頁` / `末頁`).
   - PDF `chapterEta` uses book remaining pages (since PDF has no chapter page model) labeled `剩 ~Nm`.
6. **Battery (`battery`)**:
   - Calls `ipc.getBatteryStatus()` → `{ levelPercent: number | null; charging: boolean | null }`.
   - Formats as `85%` (or `⚡85%` when `charging === true`; `--` when `levelPercent === null`, e.g., desktop PC without battery).
   - Polls ONLY when in `local-reader`, `hudEnabled === true`, `hudMetrics` includes `"battery"`, and `!document.hidden`: immediately on activation/resume and every 60s.

### 5.4 Cross-Platform Battery IPC (`get_battery_status`)

- New Tauri command `get_battery_status` registered in `src-tauri/src/lib.rs` and implemented in `src-tauri/src/battery.rs` + `src-tauri/src/backend_adapter.rs`:
  - **Windows (`#[cfg(target_os = "windows")]`)**: `#[link(name = "kernel32")] extern "system" { fn GetSystemPowerStatus(lp: *mut SystemPowerStatus) -> i32; }`. Maps `battery_life_percent <= 100` to `Some(percent)` (`255` → `None`), `charging = ac_line_status == 1 || (battery_flag & 8) != 0`.
  - **macOS (`#[cfg(target_os = "macos")]`)**: `tokio::task::spawn_blocking` executing `/usr/bin/pmset -g batt`; parses first `(\d+)%` and charging state (`; charging;` / `AC Power` with `charging`/`charged`). Returns `None` gracefully if no battery line exists (Mac Studio / Mac mini).
  - **Linux (`#[cfg(target_os = "linux")]`)**: Reads `/sys/class/power_supply/*` entries with `type == "Battery"` (preferring `BAT*`), parses `capacity` (0–100) and `status` (`Charging` / `Full`). Returns `None` on desktops without batteries.
  - **Android (`#[cfg(target_os = "android")]`)**: Delegates via `tauri_plugin_external_webview::get_battery_status(&app)` to `ExternalWebViewPlugin.kt` `@Command fun getBatteryStatus(invoke: Invoke)`, reading sticky `Intent.ACTION_BATTERY_CHANGED` (`EXTRA_LEVEL`, `EXTRA_SCALE`, `EXTRA_STATUS`) with `BatteryManager.BATTERY_PROPERTY_CAPACITY` fallback.
  - **Web / mock fallback (`src/mock.ts`)**: Uses `navigator.getBattery()` when available, else `{ levelPercent: null, charging: null }`.

### 5.5 Rolling Reminder Events & Queue Semantics

- **Reminder model**:
  ```ts
  export type ReaderReminderGroup = "sync" | "rest" | "milestone";
  export type ReaderReminderTone = "info" | "success" | "warn";
  export interface ReaderReminder {
    id: number;
    group: ReaderReminderGroup;
    text: string;
    tone: ReaderReminderTone;
    sticky?: boolean; // e.g., sync-in-progress stays active until replaced or 15s watchdog
  }
  ```
- **Event triggers**:
  - `appStore.ts` (`syncCoordinator.run` — only after early no-op exits):
    - On start: `group: "sync", sticky: true, tone: "info"` → `同步進度中…`
    - On completion (no conflicts, no local jump): `group: "sync", tone: "success"` → `進度同步完成`
    - On completion with live position jump: `group: "sync", tone: "success"` → `已同步最新閱讀進度`
    - On completion with conflicts: `group: "sync", tone: "warn"` → `發現 ${n} 筆同步衝突，請到「同步」處理`
    - On offline (when sync was explicitly requested or offline toggled while reading): `group: "sync", tone: "warn"` → `離線模式，進度已暫存本機`
    - On error: `group: "sync", tone: "warn"` → `進度同步失敗，已保留本機進度`
  - `LocalReaderScreen` / `readingHud.ts`:
    - Continuous reading hits `k * restReminderMinutes` (`k >= 1`, `restReminderMinutes > 0`): `group: "rest", tone: "info"` → `已連續閱讀 ${mins} 分鐘，休息一下`
    - Forward page turn lands on final page of book (once per book open): `group: "milestone", tone: "info"` → `已到達末頁`
- **Replacement & Queue rules**:
  - Pushing a reminder with the same `group` replaces any active or queued item in that group (`sync-start` immediately hands off to `sync-done` / `sync-jumped` / `sync-error` / `sync-conflict`).
  - Non-sticky reminders play one full rolling pass (auto-dismiss timer matched to CSS animation duration + small buffer) and advance to the next queued item or return to static HUD.
  - Sticky reminders loop continuously until replaced or until a 15s safety watchdog expires.

### 5.6 Reading Tools Drawer UI (`LocalReaderScreen.tsx`)

Add a new section `<h3>頂欄資訊與閱讀提醒</h3>` inside the existing Reading Tools drawer (`#tools`):
- Toggle checkbox: `顯示頂欄資訊` (`hudEnabled`)
- Metric selector chips (7 options, disabled when 2 are already selected and the chip is unselected, showing `已選 N / 2`):
  - `目前時間`、`閱讀速度（頁/分）`、`連續閱讀時間`、`本章剩餘頁數`、`本章剩餘時間`、`全書剩餘時間`、`裝置電量`
- Toggle checkbox: `顯示閱讀滾動提醒（同步、休息、末頁）` (`remindersEnabled`)
- Segmented selector for rest reminder: `久讀提醒：關閉 / 30 分鐘 / 45 分鐘 / 60 分鐘` (`restReminderMinutes`)

Changes save immediately via `ipc.saveReaderSettings(...)` and update `appStore` + `LocalReaderEngine`.

---

## 6. Verification Plan & What's Left to the Builder

### Verification
- **Rust unit tests (`reader-core`)**: `ReaderSettings` JSON backward compatibility (old JSON missing new fields deserializes to defaults), deduplication & max-2 clamping, `restReminderMinutes` clamping, round-trip persistence in SQLite `app_settings`.
- **Rust battery parser tests (`src-tauri`)**: unit tests for macOS `pmset -g batt` output parsing (charging / discharging / charged / no-battery desktop) and Linux sysfs capacity/status parsing.
- **Frontend unit tests (`src/__tests__/`)**:
  - `readingHud.ts`: speed estimation with single/paired spreads, <2s flip filter, >5m idle filter, pause reset, TOC/sync jump exclusion, <2-sample placeholder, ETA formatting, continuous timer reset on pause/leave, rest reminder multiple triggers, reminder queue replacement & watchdog.
  - `LocalReaderScreen` / `appStore` integration: sync lifecycle reminders only fire on real sync runs (not push-only 0-pending no-ops), max-2 UI guard.
- **Static invariants (`scripts/check-android-reader-invariants.mjs`)**: ensure `.local-zen-top` / `.local-hud-center` keep narrow-screen overflow safety and listener/timer teardown.
- **Full check**: `npm run ci:check` and `cargo check --manifest-path src-tauri/Cargo.toml --all-targets --offline`.

### Left to the Builder
- Exact CSS animation timing constants (e.g., 3.8s–4.8s dynamic scaling by character count) and exact Wabi-sabi color tokens (`--dim`, `--accent`, `--rule`) consistent with `src/styles.css`.
- Wiring `LocalReaderEngine` callbacks/snapshot fields cleanly without triggering unnecessary re-renders on every page turn.
