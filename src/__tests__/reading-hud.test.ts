import assert from "node:assert/strict";
import test from "node:test";
import {
  ALL_HUD_METRICS,
  DEFAULT_HUD_METRICS,
  DEFAULT_REST_REMINDER_MINUTES,
  MAX_HUD_METRICS,
  computeReminderDurationMs,
  createContinuousReadingTimer,
  createReadingSpeedTracker,
  createReminderQueue,
  formatBattery,
  formatClock,
  formatDurationMinutes,
  formatEta,
  formatHudMetricValue,
  formatReadSpeed,
  formatRemainingPages,
  normalizeReaderSettings,
  toggleHudMetricSelection,
} from "../reader/readingHud.ts";

test("normalizeReaderSettings applies defaults, deduplicates, and clamps to max 2 metrics", () => {
  const legacy = normalizeReaderSettings({ fontSize: 19, fontFamily: "serif" });
  assert.equal(legacy.hudEnabled, true);
  assert.deepEqual(legacy.hudMetrics, DEFAULT_HUD_METRICS);
  assert.equal(legacy.remindersEnabled, true);
  assert.equal(legacy.restReminderMinutes, DEFAULT_REST_REMINDER_MINUTES);

  const clamped = normalizeReaderSettings({
    fontSize: 19,
    fontFamily: "serif",
    hudMetrics: ["battery", "clock", "battery", "readSpeed"],
    restReminderMinutes: 999,
  });
  assert.deepEqual(clamped.hudMetrics, ["battery", "clock"]);
  assert.equal(clamped.restReminderMinutes, 180);

  const empty = normalizeReaderSettings({
    fontSize: 19,
    fontFamily: "serif",
    hudEnabled: false,
    hudMetrics: [],
    remindersEnabled: false,
    restReminderMinutes: 0,
  });
  assert.equal(empty.hudEnabled, false);
  assert.deepEqual(empty.hudMetrics, []);
  assert.equal(empty.remindersEnabled, false);
  assert.equal(empty.restReminderMinutes, 0);
  assert.equal(ALL_HUD_METRICS.length, 7);
  assert.equal(MAX_HUD_METRICS, 2);
});

test("toggleHudMetricSelection enforces max 2 selection limit cleanly", () => {
  assert.deepEqual(toggleHudMetricSelection([], "clock"), ["clock"]);
  assert.deepEqual(toggleHudMetricSelection(["clock"], "readSpeed"), ["clock", "readSpeed"]);
  // Adding a 3rd metric is ignored while 2 are selected
  assert.deepEqual(toggleHudMetricSelection(["clock", "readSpeed"], "battery"), ["clock", "readSpeed"]);
  // Unselecting removes it and allows adding another
  assert.deepEqual(toggleHudMetricSelection(["clock", "readSpeed"], "clock"), ["readSpeed"]);
});

test("createReadingSpeedTracker computes page/min and filters flips, idle gaps, and pauses", () => {
  const tracker = createReadingSpeedTracker();
  tracker.start(0);
  assert.equal(tracker.getPagesPerMinute(10_000), null);

  // Rapid flip (< 2s/page) ignored
  tracker.recordForwardTurn(1, 1_500);
  assert.equal(tracker.getPagesPerMinute(1_500), null);

  // First valid turn: 30s for 1 page -> still only 1 sample -> null
  tracker.recordForwardTurn(1, 31_500);
  assert.equal(tracker.getPagesPerMinute(31_500), null);

  // Second valid turn: 60s for 2 pages (paired spread, 30s/page) -> 3 pages / 1.5 min = 2.0 pages/min
  tracker.recordForwardTurn(2, 91_500);
  const ppm = tracker.getPagesPerMinute(91_500);
  assert.ok(ppm !== null && Math.abs(ppm - 2.0) < 0.01, `expected ~2.0, got ${ppm}`);

  // Idle gap (> 5 min/page) ignored without poisoning existing window
  tracker.recordForwardTurn(1, 91_500 + 400_000);
  const afterIdle = tracker.getPagesPerMinute(91_500 + 400_000);
  assert.ok(afterIdle !== null && Math.abs(afterIdle - 2.0) < 0.01);

  // Pause resets turn anchor so time while paused never becomes dwell time
  tracker.resetTurnAnchor();
  tracker.recordForwardTurn(1, 600_000);
  // First turn after resetTurnAnchor only re-anchors; window stays intact until next valid turn
  const afterPause = tracker.getPagesPerMinute(600_000);
  assert.ok(afterPause !== null && Math.abs(afterPause - 2.0) < 0.01);

  // Samples older than 15 minutes expire from the sliding window
  assert.equal(tracker.getPagesPerMinute(1_100_000), null);

  // Opening a new book resets speed samples completely
  tracker.resetBook();
  assert.equal(tracker.getPagesPerMinute(601_000), null);
});

test("createContinuousReadingTimer resets on pause and fires rest-break multiples cleanly", () => {
  const timer = createContinuousReadingTimer();
  timer.start(10_000);
  assert.equal(timer.getElapsedMinutes(10_000), 0);
  assert.equal(timer.pollRestBreakMinutes(45, 10_000 + 44 * 60_000), null);

  // Hits 45m once
  assert.equal(timer.pollRestBreakMinutes(45, 10_000 + 45 * 60_000), 45);
  assert.equal(timer.pollRestBreakMinutes(45, 10_000 + 46 * 60_000), null);
  // Hits 90m
  assert.equal(timer.pollRestBreakMinutes(45, 10_000 + 90 * 60_000), 90);

  // Disabled interval never fires
  assert.equal(timer.pollRestBreakMinutes(0, 10_000 + 180 * 60_000), null);

  // Pause/leave reset zeroes elapsed and allows 45m again after restart
  timer.reset();
  assert.equal(timer.getElapsedMinutes(10_000 + 91 * 60_000), 0);
  timer.start(200_000);
  assert.equal(timer.getElapsedMinutes(200_000 + 12 * 60_000), 12);
  assert.equal(timer.pollRestBreakMinutes(45, 200_000 + 45 * 60_000), 45);
});

test("createReminderQueue replaces same-group active reminders and queues distinct groups", () => {
  const queue = createReminderQueue();
  const syncing = queue.push({ group: "sync", text: "同步進度中…", tone: "info", sticky: true });
  assert.equal(queue.active()?.id, syncing.id);
  assert.equal(queue.active()?.sticky, true);

  // Queue another group behind active sticky reminder
  const rest = queue.push({ group: "rest", text: "已連續閱讀 45 分鐘，休息一下", tone: "info" });
  assert.equal(queue.active()?.id, syncing.id);

  // Sync finishes: replaces sticky sync-start immediately
  const done = queue.push({ group: "sync", text: "進度同步完成", tone: "success" });
  assert.equal(queue.active()?.id, done.id);
  assert.equal(queue.active()?.text, "進度同步完成");
  assert.equal(queue.active()?.sticky, false);

  // Dismissing done advances to queued rest reminder
  queue.dismiss(done.id);
  assert.equal(queue.active()?.id, rest.id);

  // Dismissing rest clears active
  queue.dismiss(rest.id);
  assert.equal(queue.active(), null);

  // Duration scales reasonably with message length
  const shortMs = computeReminderDurationMs("同步完成");
  const longMs = computeReminderDurationMs("發現 2 筆同步衝突，請到「同步」處理");
  assert.ok(shortMs >= 3600 && shortMs <= 4500);
  assert.ok(longMs > shortMs && longMs <= 7000);
});

test("HUD metric formatters handle all 7 metrics and missing/desktop values", () => {
  const sampleDate = new Date(2026, 11, 14, 2, 8, 0);
  assert.equal(formatClock(sampleDate), "02:08");
  assert.equal(formatReadSpeed(null), "-- 頁/分");
  assert.equal(formatReadSpeed(1.44), "1.4 頁/分");
  assert.equal(formatDurationMinutes(0), "0m");
  assert.equal(formatDurationMinutes(24), "24m");
  assert.equal(formatDurationMinutes(65), "1h 05m");
  assert.equal(formatRemainingPages(4, false), "本章剩 4 頁");
  assert.equal(formatRemainingPages(0, false), "本章末頁");
  assert.equal(formatRemainingPages(12, true), "剩 12 頁");
  assert.equal(formatRemainingPages(0, true), "末頁");
  assert.equal(formatEta(6, 2, "chapter"), "本章 ~3m");
  assert.equal(formatEta(1, 2, "chapter"), "本章 <1m");
  assert.equal(formatEta(150, 2, "book"), "全書 ~1h15m");
  assert.equal(formatEta(6, null, "chapter"), "本章 --");
  assert.equal(formatEta(0, null, "book"), "末頁");
  assert.equal(formatBattery({ levelPercent: 85, charging: false }), "85%");
  assert.equal(formatBattery({ levelPercent: 85, charging: true }), "⚡85%");
  assert.equal(formatBattery({ levelPercent: null, charging: null }), "--");
  assert.equal(
    formatHudMetricValue("battery", {
      now: sampleDate,
      pagesPerMinute: 1.5,
      continuousMinutes: 12,
      chapterRemainingPages: 4,
      bookRemainingPages: 40,
      isPdf: false,
      battery: { levelPercent: null, charging: null },
    }),
    "--",
  );
});
