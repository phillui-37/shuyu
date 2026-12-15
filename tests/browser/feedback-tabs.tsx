// Open /tests/browser/feedback-tabs.html on the Vite dev server to run.
import { render } from "@solidjs/web";
import { Stage1ChecksScreen } from "../../src/screens/Stage1ChecksScreen";
import { AppStoreContext, createAppStore } from "../../src/state/appStore";

const root = document.querySelector("#root")!;
const result = document.querySelector("#result")!;
render(() => (
  <AppStoreContext value={createAppStore()}>
    <Stage1ChecksScreen />
  </AppStoreContext>
), root);

const frame = () => new Promise<void>((resolve) => requestAnimationFrame(() => resolve()));
function visible<T extends HTMLElement>(selector: string): T {
  const element = root.querySelector<T>(selector);
  if (!element?.getClientRects().length) throw new Error(`Expected visible ${selector}`);
  return element;
}

try {
  await frame();
  const [matrix, feedback] = root.querySelectorAll<HTMLButtonElement>("nav button");
  const notes = visible<HTMLInputElement>(".input-cap-notes");
  const status = visible<HTMLSelectElement>(".sel-cap-status");
  notes.value = "pending observation";
  notes.dispatchEvent(new Event("input", { bubbles: true }));
  status.value = "partial";
  status.dispatchEvent(new Event("change", { bubbles: true }));

  feedback.click();
  await frame();
  const draft = visible<HTMLTextAreaElement>("form textarea");
  draft.value = "pending feedback";
  draft.dispatchEvent(new Event("input", { bubbles: true }));

  matrix.click();
  await frame();
  if (visible<HTMLInputElement>(".input-cap-notes").value !== "pending observation" ||
      visible<HTMLSelectElement>(".sel-cap-status").value !== "partial") {
    throw new Error("Matrix edits lost after switching tabs");
  }

  feedback.click();
  await frame();
  if (visible<HTMLTextAreaElement>("form textarea").value !== "pending feedback") {
    throw new Error("Feedback draft lost after switching tabs");
  }
  result.textContent = "Passed";
} catch (error) {
  result.textContent = String(error);
  throw error;
}
