import type { SourcePosition } from "./types";

type BackContext = {
  screen: string;
  dismissOverlay: () => boolean;
  externalVisible: boolean;
  externalReaderBack: () => Promise<{ handled: boolean }>;
  closeReader: () => Promise<void>;
  returnLibrary: () => Promise<void>;
};

export async function dispatchBackNavigation(context: BackContext) {
  if (context.dismissOverlay()) return { handled: true, action: "dismiss-overlay" } as const;
  if (context.screen === "external-reader" && context.externalVisible &&
      (await context.externalReaderBack()).handled) {
    return { handled: true, action: "external-history" } as const;
  }
  if (context.screen === "local-reader" || context.screen === "external-reader") {
    await context.closeReader();
    return { handled: true, action: "close-reader" } as const;
  }
  if (context.screen !== "library") {
    await context.returnLibrary();
    return { handled: true, action: "return-library" } as const;
  }
  return { handled: false, action: "system-exit" } as const;
}

export function createLifecycleSaveCoordinator<T>(
  save: (value: T) => Promise<void>,
  key: (value: T) => string = JSON.stringify,
) {
  let latest: { value: T; key: string } | undefined;
  let saved: string | undefined;
  let running: Promise<void> | undefined;
  return {
    update(value: T) {
      latest = { value, key: key(value) };
    },
    markSaved(value: T) {
      const k = key(value);
      latest = { value, key: k };
      saved = k;
    },
    flush() {
      running ??= Promise.resolve().then(async () => {
        try {
          while (latest && latest.key !== saved) {
            const next = latest;
            await save(next.value);
            saved = next.key;
          }
        } finally {
          running = undefined;
        }
      });
      return running;
    },
  };
}

export function createExternalCheckpoint(
  observe: () => Promise<unknown> | undefined,
  activeObservation: () => Promise<unknown> | undefined,
  flush: () => Promise<void>,
) {
  return async (startProbe: boolean) => {
    let probe = activeObservation() ?? (startProbe ? observe() : undefined);
    while (probe) {
      await probe;
      const latest = activeObservation();
      if (latest === probe) break;
      probe = latest;
    }
    await flush();
  };
}

export function dispatchSystemBackRequest(
  requestId: number,
  acknowledge: (requestId: number) => Promise<void>,
  dispatch: (requestId: number) => Promise<void>,
  reportError: (error: unknown) => void,
): Promise<void> {
  void acknowledge(requestId).catch(reportError);
  return dispatch(requestId);
}

export function createReflowCoordinator<T>(applyTurn?: (delta: 1 | -1) => Promise<void>) {
  const pendingTurns: (1 | -1)[] = [];
  let draining = false;

  async function drainTurns() {
    if (draining || !applyTurn) return;
    draining = true;
    try {
      while (!settling && pendingTurns.length) {
        await applyTurn(pendingTurns.shift()!);
      }
    } finally {
      draining = false;
    }
  }

  let stable: T | undefined;
  let generation = 0;
  let settling = false;
  return {
    capture(anchor: T) {
      if (!settling) stable = anchor;
    },
    async turn(delta: 1 | -1) {
      pendingTurns.push(delta);
      await drainTurns();
    },
    drainTurns,
    clearTurns() {
      pendingTurns.length = 0;
      stable = undefined;
    },
    get settling() {
      return settling;
    },
    cancel() {
      generation++;
      settling = false;
    },
    async reflow(settle: (current: () => boolean) => Promise<void>, restore: (anchor: T) => void) {
      const id = ++generation;
      const current = () => generation === id;
      settling = true;
      try {
        await settle(current);
        if (current() && stable !== undefined) restore(stable);
      } finally {
        if (current()) settling = false;
      }
      if (current()) await drainTurns();
    },
  };
}

export type ViewportSegment = Pick<DOMRectReadOnly, "left" | "right" | "top" | "bottom">;

export function computeSpreadLayout(
  width: number,
  preference: "auto" | "single" | "paired" = "auto",
  segments?: readonly ViewportSegment[],
) {
  if (segments?.length === 2) {
    const [left, right] = [...segments].sort((a, b) => a.left - b.left);
    if (left.right <= right.left && left.top < right.bottom && right.top < left.bottom &&
        left.left < left.right && right.left < right.right) {
      return {
        paired: preference !== "single",
        leftWidth: left.right - left.left,
        hingeGap: right.left - left.right,
        rightWidth: right.right - right.left,
        leftEdge: left.left,
        rightEdge: right.right,
        segmented: true as const,
      };
    }
  }
  const paired = preference === "paired" || (preference === "auto" && width >= 600);
  return { paired, leftWidth: paired ? width / 2 : width, hingeGap: 0, rightWidth: paired ? width / 2 : 0, segmented: false as const };
}

export function computeSegmentedTextLayout(
  layout: Extract<ReturnType<typeof computeSpreadLayout>, { segmented: true }>,
  margin: number,
  rtl: boolean,
  linePitch = 1,
) {
  const { leftEdge, leftWidth, rightEdge, rightWidth, paired } = layout;
  const availableWidth = paired ? Math.min(leftWidth, rightWidth) : rtl ? rightWidth : leftWidth;
  const inset = Math.min(margin, Math.max(0, (availableWidth - linePitch) / 2));
  const pageWidth = Math.min(availableWidth, Math.max(linePitch,
    Math.floor((availableWidth - 2 * inset) / linePitch) * linePitch));
  const leftEnd = leftEdge + leftWidth - inset;
  const rightStart = rightEdge - rightWidth + inset;
  const leftPane = { left: leftEnd - pageWidth, right: leftEnd };
  const rightPane = { left: rightStart, right: rightStart + pageWidth };
  return {
    pageWidth,
    columnGap: rightStart - leftEnd,
    primary: rtl ? rightPane : leftPane,
    secondary: paired ? (rtl ? leftPane : rightPane) : undefined,
    pagesPerSpread: paired ? 2 : 1,
  };
}

export function positionSignature(position?: SourcePosition | null): string {
  if (!position) return "";
  return JSON.stringify({
    chapterId: position.chapterId ?? null,
    url: position.url ?? null,
    paragraphIndex: position.paragraphIndex ?? null,
    charOffset: position.charOffset ?? null,
    firstLineSnippet: position.firstLineSnippet || null,
    kindleLocation: position.kindleLocation || null,
    epubCfi: position.epubCfi || null,
    pageNumber: position.pageNumber ?? null,
    pageRatio: position.pageRatio ?? null,
    precision: position.precision,
  });
}

export type SyncTrigger =
  | "open"
  | "resume"
  | "open-book"
  | "pause"
  | "close"
  | "close-reader"
  | "manual";

const TRIGGER_PRIORITY: Record<SyncTrigger, number> = {
  manual: 5,
  close: 4,
  pause: 3,
  "close-reader": 2,
  open: 1,
  resume: 1,
  "open-book": 1,
};

function isPullTrigger(trigger: SyncTrigger): boolean {
  return trigger === "open" || trigger === "resume" || trigger === "open-book";
}

export function createAutoSyncCoordinator<T>(options: {
  run: (trigger: SyncTrigger) => Promise<T | undefined>;
  cooldownMs?: number;
  now?: () => number;
}) {
  const cooldownMs = options.cooldownMs ?? 2000;
  const now = options.now ?? (() => Date.now());
  let inFlight: Promise<T | undefined> | undefined;
  let pendingTrigger: SyncTrigger | undefined;
  let pendingPromise: Promise<T | undefined> | undefined;
  let lastCompletedAt = Number.NEGATIVE_INFINITY;
  let lastSucceeded = false;

  const execute = (trigger: SyncTrigger): Promise<T | undefined> => {
    const run = Promise.resolve().then(async () => {
      try {
        const result = await options.run(trigger);
        if (result !== undefined) {
          lastCompletedAt = now();
          lastSucceeded = true;
        }
        return result;
      } catch (error) {
        lastSucceeded = false;
        throw error;
      } finally {
        if (inFlight === run) inFlight = undefined;
      }
    });
    inFlight = run;
    return run;
  };

  return {
    request(trigger: SyncTrigger): Promise<T | undefined> {
      if (inFlight) {
        if (isPullTrigger(trigger)) {
          return pendingPromise ?? inFlight;
        }
        if (!pendingTrigger || TRIGGER_PRIORITY[trigger] >= TRIGGER_PRIORITY[pendingTrigger]) {
          pendingTrigger = trigger;
        }
        if (!pendingPromise) {
          const wait = inFlight;
          pendingPromise = wait
            .catch(() => undefined)
            .then(() => {
              const next = pendingTrigger;
              pendingTrigger = undefined;
              pendingPromise = undefined;
              if (!next) return undefined;
              return execute(next);
            });
        }
        return pendingPromise;
      }

      if ((trigger === "resume" || trigger === "open-book") && lastSucceeded && now() - lastCompletedAt < cooldownMs) {
        return Promise.resolve(undefined);
      }

      return execute(trigger);
    },
    resetCooldown() {
      lastCompletedAt = Number.NEGATIVE_INFINITY;
      lastSucceeded = false;
    },
  };
}

export async function withTimeout<T>(
  promise: Promise<T>,
  timeoutMs: number,
): Promise<{ timedOut: boolean; value?: T }> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<{ timedOut: true }>((resolve) => {
    timer = setTimeout(() => resolve({ timedOut: true }), timeoutMs);
  });
  try {
    return await Promise.race([
      promise.then((value) => ({ timedOut: false as const, value })),
      timeout,
    ]);
  } finally {
    if (timer !== undefined) clearTimeout(timer);
  }
}

