import type { BatteryStatus, ReaderHudMetric, ReaderSettings } from "../types.ts";

export const MAX_HUD_METRICS = 2;
export const DEFAULT_HUD_METRICS: readonly ReaderHudMetric[] = ["clock", "continuousTime"];
export const DEFAULT_REST_REMINDER_MINUTES = 45;
export const REST_REMINDER_OPTIONS: readonly number[] = [0, 30, 45, 60];

export const ALL_HUD_METRICS: readonly ReaderHudMetric[] = [
  "clock",
  "readSpeed",
  "continuousTime",
  "chapterRemainingPages",
  "chapterEta",
  "bookEta",
  "battery",
];

export const HUD_METRIC_LABELS: Record<ReaderHudMetric, string> = {
  clock: "目前時間",
  readSpeed: "閱讀速度（頁/分）",
  continuousTime: "連續閱讀時間",
  chapterRemainingPages: "本章剩餘頁數",
  chapterEta: "本章剩餘時間",
  bookEta: "全書剩餘時間",
  battery: "裝置電量",
};

export interface NormalizedReaderSettings {
  fontSize: number;
  fontFamily: ReaderSettings["fontFamily"];
  pageTurnDirection: NonNullable<ReaderSettings["pageTurnDirection"]>;
  hudEnabled: boolean;
  hudMetrics: ReaderHudMetric[];
  remindersEnabled: boolean;
  restReminderMinutes: number;
}

export function normalizeReaderSettings(settings: ReaderSettings): NormalizedReaderSettings {
  const rawMetrics = settings.hudMetrics === undefined ? [...DEFAULT_HUD_METRICS] : settings.hudMetrics;
  const hudMetrics: ReaderHudMetric[] = [];
  for (const metric of rawMetrics) {
    if (ALL_HUD_METRICS.includes(metric) && !hudMetrics.includes(metric)) {
      hudMetrics.push(metric);
      if (hudMetrics.length >= MAX_HUD_METRICS) break;
    }
  }
  const restMinutes =
    typeof settings.restReminderMinutes === "number" && Number.isFinite(settings.restReminderMinutes)
      ? Math.max(0, Math.min(180, Math.round(settings.restReminderMinutes)))
      : DEFAULT_REST_REMINDER_MINUTES;

  return {
    fontSize: Math.max(14, Math.min(28, settings.fontSize || 19)),
    fontFamily: settings.fontFamily === "sans" ? "sans" : "serif",
    pageTurnDirection: settings.pageTurnDirection ?? "auto",
    hudEnabled: settings.hudEnabled ?? true,
    hudMetrics,
    remindersEnabled: settings.remindersEnabled ?? true,
    restReminderMinutes: restMinutes,
  };
}

export function toggleHudMetricSelection(
  current: readonly ReaderHudMetric[],
  metric: ReaderHudMetric,
): ReaderHudMetric[] {
  const existing = current.filter((item, idx) => current.indexOf(item) === idx).slice(0, MAX_HUD_METRICS);
  if (existing.includes(metric)) {
    return existing.filter((item) => item !== metric);
  }
  if (existing.length >= MAX_HUD_METRICS) {
    return existing;
  }
  return [...existing, metric];
}

export interface ReadingSpeedTracker {
  start: (nowMs?: number) => void;
  recordForwardTurn: (pagesDelta: number, nowMs?: number) => void;
  resetTurnAnchor: () => void;
  resetBook: () => void;
  getPagesPerMinute: (nowMs?: number) => number | null;
}

interface SpeedSample {
  pages: number;
  dwellMs: number;
  atMs: number;
}

const MIN_DWELL_PER_PAGE_MS = 2_000;
const MAX_DWELL_PER_PAGE_MS = 300_000;
const MAX_SPEED_SAMPLES = 12;
const SPEED_WINDOW_MS = 15 * 60_000;
const MIN_VALID_SAMPLES = 2;

export function createReadingSpeedTracker(): ReadingSpeedTracker {
  let lastTurnAtMs: number | null = null;
  let samples: SpeedSample[] = [];

  function prune(nowMs: number): void {
    const cutoff = nowMs - SPEED_WINDOW_MS;
    if (samples.length > 0 && samples[0]!.atMs < cutoff) {
      samples = samples.filter((entry) => entry.atMs >= cutoff);
    }
  }

  return {
    start(nowMs = Date.now()) {
      lastTurnAtMs = nowMs;
    },

    recordForwardTurn(pagesDelta: number, nowMs = Date.now()) {
      const pages = Math.max(1, Math.round(pagesDelta));
      if (lastTurnAtMs === null) {
        lastTurnAtMs = nowMs;
        return;
      }
      const dwellMs = nowMs - lastTurnAtMs;
      lastTurnAtMs = nowMs;
      const dwellPerPage = dwellMs / pages;
      if (dwellPerPage < MIN_DWELL_PER_PAGE_MS || dwellPerPage > MAX_DWELL_PER_PAGE_MS) {
        return;
      }
      samples.push({ pages, dwellMs, atMs: nowMs });
      prune(nowMs);
      if (samples.length > MAX_SPEED_SAMPLES) {
        samples = samples.slice(samples.length - MAX_SPEED_SAMPLES);
      }
    },

    resetTurnAnchor() {
      lastTurnAtMs = null;
    },

    resetBook() {
      lastTurnAtMs = null;
      samples = [];
    },

    getPagesPerMinute(nowMs = Date.now()) {
      prune(nowMs);
      if (samples.length < MIN_VALID_SAMPLES) return null;
      let totalPages = 0;
      let totalMs = 0;
      for (const sample of samples) {
        totalPages += sample.pages;
        totalMs += sample.dwellMs;
      }
      if (totalMs <= 0) return null;
      return totalPages / (totalMs / 60_000);
    },
  };
}

export interface ContinuousReadingTimer {
  start: (nowMs?: number) => void;
  reset: () => void;
  isRunning: () => boolean;
  getElapsedMinutes: (nowMs?: number) => number;
  pollRestBreakMinutes: (intervalMinutes: number, nowMs?: number) => number | null;
}

export function createContinuousReadingTimer(): ContinuousReadingTimer {
  let startedAtMs: number | null = null;
  let lastNotifiedMultiple = 0;

  return {
    start(nowMs = Date.now()) {
      if (startedAtMs === null) {
        startedAtMs = nowMs;
        lastNotifiedMultiple = 0;
      }
    },

    reset() {
      startedAtMs = null;
      lastNotifiedMultiple = 0;
    },

    isRunning() {
      return startedAtMs !== null;
    },

    getElapsedMinutes(nowMs = Date.now()) {
      if (startedAtMs === null) return 0;
      return Math.max(0, Math.floor((nowMs - startedAtMs) / 60_000));
    },

    pollRestBreakMinutes(intervalMinutes: number, nowMs = Date.now()) {
      if (startedAtMs === null || intervalMinutes <= 0) return null;
      const elapsed = Math.max(0, Math.floor((nowMs - startedAtMs) / 60_000));
      const multiple = Math.floor(elapsed / intervalMinutes);
      if (multiple >= 1 && multiple > lastNotifiedMultiple) {
        lastNotifiedMultiple = multiple;
        return multiple * intervalMinutes;
      }
      return null;
    },
  };
}

export type ReaderReminderGroup = "sync" | "rest" | "milestone";
export type ReaderReminderTone = "info" | "success" | "warn";

export interface ReaderReminderInput {
  group: ReaderReminderGroup;
  text: string;
  tone?: ReaderReminderTone;
  sticky?: boolean;
}

export interface ReaderReminder {
  id: number;
  group: ReaderReminderGroup;
  text: string;
  tone: ReaderReminderTone;
  sticky: boolean;
  durationMs: number;
}

export interface ReminderQueue {
  push: (input: ReaderReminderInput) => ReaderReminder;
  active: () => ReaderReminder | null;
  dismiss: (id: number) => ReaderReminder | null;
  clearGroup: (group: ReaderReminderGroup) => ReaderReminder | null;
  clearAll: () => void;
}

export const STICKY_REMINDER_WATCHDOG_MS = 15_000;

export function computeReminderDurationMs(text: string): number {
  const chars = Array.from(text.trim()).length;
  return Math.max(3_800, Math.min(6_800, 3_000 + chars * 130));
}

export function createReminderQueue(): ReminderQueue {
  let seq = 0;
  let current: ReaderReminder | null = null;
  let pending: ReaderReminder[] = [];

  return {
    push(input: ReaderReminderInput): ReaderReminder {
      const reminder: ReaderReminder = {
        id: ++seq,
        group: input.group,
        text: input.text,
        tone: input.tone ?? "info",
        sticky: Boolean(input.sticky),
        durationMs: computeReminderDurationMs(input.text),
      };

      // Replace any queued reminder in the same group
      pending = pending.filter((item) => item.group !== reminder.group);

      // If current active reminder belongs to the same group, replace it immediately
      if (!current || current.group === reminder.group) {
        current = reminder;
      } else {
        pending.push(reminder);
      }
      return reminder;
    },

    active() {
      return current;
    },

    dismiss(id: number) {
      if (current?.id === id) {
        current = pending.shift() ?? null;
      } else {
        pending = pending.filter((item) => item.id !== id);
      }
      return current;
    },

    clearGroup(group: ReaderReminderGroup) {
      pending = pending.filter((item) => item.group !== group);
      if (current?.group === group) {
        current = pending.shift() ?? null;
      }
      return current;
    },

    clearAll() {
      current = null;
      pending = [];
    },
  };
}

export function formatClock(date: Date): string {
  const hh = String(date.getHours()).padStart(2, "0");
  const mm = String(date.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

export function formatReadSpeed(pagesPerMinute: number | null): string {
  if (pagesPerMinute === null || !Number.isFinite(pagesPerMinute) || pagesPerMinute <= 0) {
    return "-- 頁/分";
  }
  return `${pagesPerMinute.toFixed(1)} 頁/分`;
}

export function formatDurationMinutes(minutes: number): string {
  const safe = Math.max(0, Math.floor(minutes));
  if (safe < 60) return `${safe}m`;
  const hours = Math.floor(safe / 60);
  const rem = safe % 60;
  return `${hours}h ${String(rem).padStart(2, "0")}m`;
}

export function formatRemainingPages(remainingPages: number, isPdf: boolean): string {
  const safe = Math.max(0, Math.round(remainingPages));
  if (safe === 0) return isPdf ? "末頁" : "本章末頁";
  return isPdf ? `剩 ${safe} 頁` : `本章剩 ${safe} 頁`;
}

export function formatEta(
  remainingPages: number,
  pagesPerMinute: number | null,
  scope: "chapter" | "book" | "pdf",
): string {
  const safePages = Math.max(0, Math.round(remainingPages));
  const prefix = scope === "chapter" ? "本章" : scope === "book" ? "全書" : "剩";
  if (safePages === 0) {
    return scope === "chapter" ? "本章末頁" : "末頁";
  }
  if (pagesPerMinute === null || !Number.isFinite(pagesPerMinute) || pagesPerMinute <= 0) {
    return `${prefix} --`;
  }
  const mins = safePages / pagesPerMinute;
  if (mins < 1) return `${prefix} <1m`;
  const rounded = Math.round(mins);
  if (rounded < 60) return `${prefix} ~${rounded}m`;
  const hours = Math.floor(rounded / 60);
  const rem = rounded % 60;
  return `${prefix} ~${hours}h${String(rem).padStart(2, "0")}m`;
}

export function formatBattery(status: BatteryStatus | null): string {
  if (!status || status.levelPercent === null || !Number.isFinite(status.levelPercent)) {
    return "--";
  }
  const pct = Math.max(0, Math.min(100, Math.round(status.levelPercent)));
  return status.charging ? `⚡${pct}%` : `${pct}%`;
}

export interface HudRenderContext {
  now: Date;
  pagesPerMinute: number | null;
  continuousMinutes: number;
  chapterRemainingPages: number;
  bookRemainingPages: number;
  isPdf: boolean;
  battery: BatteryStatus | null;
}

export function formatHudMetricValue(metric: ReaderHudMetric, ctx: HudRenderContext): string {
  switch (metric) {
    case "clock":
      return formatClock(ctx.now);
    case "readSpeed":
      return formatReadSpeed(ctx.pagesPerMinute);
    case "continuousTime":
      return formatDurationMinutes(ctx.continuousMinutes);
    case "chapterRemainingPages":
      return formatRemainingPages(ctx.isPdf ? ctx.bookRemainingPages : ctx.chapterRemainingPages, ctx.isPdf);
    case "chapterEta":
      return formatEta(
        ctx.isPdf ? ctx.bookRemainingPages : ctx.chapterRemainingPages,
        ctx.pagesPerMinute,
        ctx.isPdf ? "pdf" : "chapter",
      );
    case "bookEta":
      return formatEta(ctx.bookRemainingPages, ctx.pagesPerMinute, "book");
    case "battery":
      return formatBattery(ctx.battery);
  }
}
