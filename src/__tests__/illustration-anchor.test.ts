import assert from "node:assert/strict";
import test from "node:test";
import { captureFirstVisibleAnchor, findAnchorNode } from "../epub-cfi.ts";
import type { SourcePosition } from "../types.ts";

test("an illustration-only page round-trips through an element CFI", () => {
  const image = {
    style: { paddingRight: "70px" },
    getAttribute: () => null,
    getBoundingClientRect: () => ({ left: 20, right: 420, top: 0, bottom: 250 }),
  };
  const root = {
    children: [image],
    querySelectorAll: (selector: string) => selector.includes("img") ? [image] : [],
  } as unknown as HTMLElement;
  Object.assign(image, { parentElement: root });
  const viewport = (left: number) => ({
    getBoundingClientRect: () => ({ left, right: left + 350, top: 0, bottom: 500, width: 350, height: 500 }),
  }) as HTMLElement;
  const anchor = captureFirstVisibleAnchor(viewport(0), root, "vertical-rl", 2, false);
  assert.equal(anchor?.epubCfi, "epubcfi(/6/6!/4/2)");
  assert.deepEqual(findAnchorNode(root, anchor as SourcePosition, false), { image, level: "exact-cfi" });
  assert.equal(captureFirstVisibleAnchor(viewport(350), root, "vertical-rl", 2, false), null);
});

test("an illustration ID survives insertion of an earlier paragraph", () => {
  const image = { id: "plate", getAttribute: () => "plate" };
  const root = {
    children: [{}, image],
    querySelectorAll: () => [image],
  } as unknown as HTMLElement;
  Object.assign(image, { parentElement: root });
  const saved = { epubCfi: "epubcfi(/6/2!/4/2[plate])" } as SourcePosition;
  assert.deepEqual(findAnchorNode(root, saved, true), { image, level: "exact-cfi" });
});

test("a leading illustration takes precedence over text on the second page", (t) => {
  const rect = { left: 20, right: 40, top: 10, bottom: 30, width: 20, height: 20 };
  const image = {
    style: {}, getAttribute: () => null,
    getBoundingClientRect: () => ({ ...rect, left: 350, right: 700 }),
  };
  const paragraph = {
    closest: () => null, classList: { contains: () => false },
    textContent: "A", getBoundingClientRect: () => rect,
  };
  const root = {
    children: [image, paragraph],
    querySelectorAll: (selector: string) => selector.includes("img") ? [image] : [paragraph],
  } as unknown as HTMLElement;
  Object.assign(image, { parentElement: root });
  const viewport = {
    getBoundingClientRect: () => ({ left: 0, right: 700, top: 0, bottom: 500, width: 700, height: 500 }),
  } as HTMLElement;
  const globals = {
    NodeFilter: { SHOW_TEXT: 4 }, Node: { TEXT_NODE: 3 },
    window: { getComputedStyle: () => ({ fontSize: "18" }) },
    document: {
      createTreeWalker: () => {
        const nodes = [{ nodeType: 3, data: "A" }];
        return { nextNode: () => nodes.shift() };
      },
      createRange: () => ({
        selectNodeContents() {}, setStart() {}, setEnd() {},
        getBoundingClientRect: () => rect, getClientRects: () => [rect],
      }),
    },
  };
  for (const [key, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, key);
    Object.defineProperty(globalThis, key, { configurable: true, value });
    t.after(() => {
      if (previous) Object.defineProperty(globalThis, key, previous);
      else Reflect.deleteProperty(globalThis, key);
    });
  }
  assert.equal(captureFirstVisibleAnchor(viewport, root, "vertical-rl", 0, true)?.epubCfi, "epubcfi(/6/2!/4/2)");
});
