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
