import assert from "node:assert/strict";
import test from "node:test";
import { captureFirstVisibleAnchor, findAnchorNode } from "../epub-cfi.ts";
import { LocalReaderEngine } from "../reader/localReaderEngine.ts";
import type { SourcePosition } from "../types.ts";

async function withGlobals(globals: Record<string, unknown>, check: () => void | Promise<void>): Promise<void> {
  const original = Object.getOwnPropertyDescriptors(globalThis);
  try {
    Object.assign(globalThis, globals);
    await check();
  } finally {
    for (const key of Object.keys(globals)) {
      if (original[key]) Object.defineProperty(globalThis, key, original[key]);
      else Reflect.deleteProperty(globalThis, key);
    }
  }
}

test("an illustration-only page round-trips through an element CFI", () => {
  const image = {
    id: "",
    style: { paddingRight: "70px" },
    matches: () => true,
    getAttribute: () => image.id,
    getBoundingClientRect: () => ({ left: 20, right: 420, top: 0, bottom: 250 }),
  } as unknown as HTMLImageElement;
  const root = {
    children: [image],
    querySelectorAll: (selector: string) => selector.includes("img") ? [image] : [],
  } as unknown as HTMLElement;
  Object.assign(image, { parentElement: root });
  const viewport = (left: number) => ({
    getBoundingClientRect: () => ({ left, right: left + 350, top: 0, bottom: 500, width: 350, height: 500 }),
  }) as HTMLElement;
  for (const [id, expected] of [
    ["", "epubcfi(/6/6!/4/2)"],
    ["plate]1", "epubcfi(/6/6!/4/2[plate^]1])"],
    ["a^[b](c),;=/:", "epubcfi(/6/6!/4/2[a^^^[b^]^(c^)^,^;^=/:])"],
  ]) {
    image.id = id;
    const anchor = captureFirstVisibleAnchor(viewport(0), root, "vertical-rl", 2, false);
    assert.equal(anchor?.epubCfi, expected);
    const saved = { epubCfi: anchor?.epubCfi } as SourcePosition;
    assert.deepEqual(findAnchorNode(root, saved, false), { image, level: "exact-cfi" });
  }
  assert.equal(captureFirstVisibleAnchor(viewport(350), root, "vertical-rl", 2, false), null);
});

test("an escaped illustration ID survives insertion of an earlier paragraph", () => {
  const image = { id: "plate]1", matches: () => true } as unknown as Element;
  const escape = (id: string) => {
    assert.equal(id, image.id);
    return "plate\\]1";
  };
  const root = {
    children: [{}, image],
    querySelector: (selector: string) => selector.includes("plate\\]1") ? image : null,
    querySelectorAll: () => [],
  } as unknown as HTMLElement;
  const saved = { epubCfi: "epubcfi(/6/2!/4/2[plate^]1])" } as SourcePosition;
  return withGlobals({ CSS: { escape } }, () => {
    assert.deepEqual(findAnchorNode(root, saved, true), { image, level: "exact-cfi" });
  });
});

test("positions written before CFI escaping can still recover literal IDs", () => {
  const image = { id: "", matches: () => true } as unknown as Element;
  const root = {
    children: [image], querySelector: () => null, querySelectorAll: () => [],
  } as unknown as HTMLElement;
  return withGlobals({ CSS: { escape: (id: string) => id } }, () => {
    for (const id of ["plate^", "plate^^", "plate^,", "plate]1"]) {
      image.id = id;
      const saved = { epubCfi: `epubcfi(/6/2!/4/2[${id}])` } as SourcePosition;
      assert.deepEqual(findAnchorNode(root, saved, false), { image, level: "exact-cfi" });
    }
  });
});

test("restoring the last illustration walks its path once regardless of sibling count", () => {
  let reads = 0;
  const images = Array.from({ length: 512 }, () => ({ matches: () => true, getAttribute: () => null })) as unknown as Element[];
  const body = { get children() { reads++; return images; }, getAttribute: () => null };
  const root = {
    children: [body],
    querySelectorAll: () => images,
  } as unknown as HTMLElement;
  Object.assign(body, { parentElement: root });
  for (const image of images) Object.assign(image, { parentElement: body });
  const saved = { epubCfi: "epubcfi(/6/2!/4/2/1024)" } as SourcePosition;
  const restored = findAnchorNode(root, saved, false);
  assert.ok(restored && "image" in restored);
  assert.equal(restored.image, images.at(-1));
  assert.equal(reads, 1);
});

test("a leading illustration takes precedence over text on the second page", () => {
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
  return withGlobals(globals, () => {
    assert.equal(captureFirstVisibleAnchor(viewport, root, "vertical-rl", 0, true)?.epubCfi, "epubcfi(/6/2!/4/2)");
  });
});

test("reopening preserves the text CFI and aligns pending illustrations across media settlement", () => {
  const engine = new LocalReaderEngine({ fontSize: 19, fontFamily: "serif" }, {
    onSnapshot: () => {}, onWorksUpdated: () => {}, onSettingsUpdated: () => {},
    isToolsDialogOpen: () => false,
  });
  const stageEl = { clientWidth: 400, clientHeight: 600, getBoundingClientRect: () => ({ left: 0, right: 400 }) };
  const viewportEl = {
    scrollLeft: 0, dataset: {}, style: { setProperty() {}, removeProperty() {} },
    getBoundingClientRect: () => ({ right: 350 }),
  };
  const right = () => 350 - viewportEl.scrollLeft;
  const classes = new Set<string>();
  const image = Object.assign(new EventTarget(), {
    localName: "img", complete: false, style: { paddingRight: "", paddingLeft: "", display: "" },
    classList: {
      add: (name: string) => classes.add(name),
      remove: (name: string) => classes.delete(name),
      contains: (name: string) => classes.has(name),
    },
    getBoundingClientRect: () => ({
      right: right() - 350, height: 400,
      width: image.complete ? 241 + (parseFloat(image.style.paddingLeft) || 0) : 350,
    }),
  });
  const text = { nodeType: 3, data: "a".repeat(80) };
  const paragraph = {
    firstChild: text, textContent: text.data, closest: () => null,
    classList: { contains: () => false }, contains: (node: unknown) => node === text,
  };
  const body = { dataset: {}, children: [paragraph, image], querySelectorAll: (s: string) => s === "img" ? [image] : [] };
  const contentEl = {
    dataset: {}, style: { setProperty() {} }, scrollWidth: 700,
    classList: { toggle() {} }, replaceChildren() {}, appendChild() {}, children: [body],
    getBoundingClientRect: () => ({ right: right() }), contains: (node: unknown) => node === image,
    querySelectorAll: (s: string) => s.includes("img") ? [image] : [paragraph],
  };
  const document = {
    createElement: () => body,
    createRange: () => ({
      setStart() {}, setEnd() {},
      // The wide character's leading edge is at 245px. Its 2px inset gives a phase of 243px.
      getClientRects: () => [{ right: right() - 245, left: right() - 315 }],
    }),
  };
  const writes: SourcePosition[] = [];
  Object.assign(engine, {
    dom: { stageEl, contentEl, viewportEl, spineLineEl: { style: {} } },
    openResult: { format: "epub", source: {} },
    loadCachedEpubChapter: async () => ({ isImageOnly: false }),
    saves: { update: ({ position }: { position: SourcePosition }) => writes.push(position), flush: async () => {} },
  });
  const resize = engine["handleReflowResize"].bind(engine);
  let reflow: Promise<void> | undefined;
  engine["handleReflowResize"] = (chapterOnly) => reflow = resize(chapterOnly);
  return withGlobals({ window: { clearTimeout() {} }, document, Node: { TEXT_NODE: 3 } }, async () => {
    const saved = { epubCfi: "epubcfi(/6/2!/4/2/2/1:60)", charOffset: 60 } as SourcePosition;
    await engine["loadReflowableChapter"](saved, false);
    assert.ok(classes.has("reader-image-pending"));
    assert.equal(viewportEl.scrollLeft, -243);
    assert.equal(image.style.paddingRight, "243px");
    assert.equal(writes[0].charOffset, 60);
    assert.equal(writes[0].epubCfi, saved.epubCfi);

    image.complete = true;
    image.dispatchEvent(new Event("load"));
    await reflow;
    assert.equal(classes.has("reader-image-pending"), false);
    assert.equal(image.style.paddingRight, "0px");
    assert.equal(image.style.paddingLeft, "2px");
    assert.equal(viewportEl.scrollLeft, -243);
    assert.equal(engine["buildCurrentSourcePosition"]()?.epubCfi, saved.epubCfi);
  });
});
