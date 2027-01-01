import { parseResolved, type Resolved } from "../preview-colours";
import { PREVIEW_STATES, type PreviewLook } from "../preview-look";
import { currentScheme, type Scheme } from "../scheme";
import type { ApiFailure } from "../types/api";
import type { ThemeFaultResponse } from "../types/theme";
import { faultText } from "./theme-editor";

export const PREVIEW_WIDTHS = { desktop: 1280, phone: 390 } as const;
export const PREVIEW_OFF =
  "Preview off. Last time, the page was left before the preview of this theme settled.";
export const PREVIEW_HIDDEN = "Preview hidden.";
export const PREVIEW_SHOWN = "Preview shown.";
export const PREVIEW_FAULTY = "No preview. Fix these first.";

const REASONS: Partial<Record<ApiFailure, string>> = {
  unauthenticated: "Your session has ended.",
  forbidden: "You do not have access.",
  theme_changed: "The theme changed elsewhere.",
  not_found: "That theme is no longer there.",
  unavailable: "The service is unavailable.",
  no_answer: "The service did not answer.",
};

export const failureText = (error: ApiFailure) =>
  `Preview not loaded. ${REASONS[error] ?? "Something went wrong."}`;

export const frameTitle = (path: string) =>
  path.includes("/preview/denied")
    ? "Preview of the access denied page"
    : "Preview of the sign-in page";

export interface PreviewActions {
  change(look: PreviewLook): void;
  retry(): void;
  turnOn(): void;
  turnOff(): void;
  loaded(): void;
}

export function createThemePreviewView(
  root: Document,
  goTo: (fault: ThemeFaultResponse) => void,
  resolved: (found?: Resolved) => void,
) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const stage = element("preview-stage");
  const line = element("preview-line");
  const faults = element("preview-faults");
  const list = element("preview-fault-list");
  const note = element("preview-note");
  const retry = element<HTMLButtonElement>("preview-retry");
  const turnOn = element<HTMLButtonElement>("preview-show");
  const turnOff = element<HTMLButtonElement>("preview-hide");
  const state = element<HTMLSelectElement>("preview-state");
  const size = element<HTMLSelectElement>("preview-size");
  const scheme = element<HTMLSelectElement>("preview-scheme");
  let actions: PreviewActions;
  let frame: HTMLIFrameElement | undefined;
  /** Asked for by hand: the frame that answers is announced. */
  let announce = false;

  const look = (): PreviewLook => ({
    state: PREVIEW_STATES.find((known) => known === state.value) ?? "form",
    scheme: scheme.value as Scheme,
  });

  function fit(): void {
    const width = PREVIEW_WIDTHS[size.value === "phone" ? "phone" : "desktop"];
    if (!stage.clientWidth) return;
    stage.style.setProperty("--fit", String(Math.min(1, stage.clientWidth / width)));
  }

  // Unchanged text is left alone, so that an autosave is not announced again.
  function say(text: string, kind = ""): void {
    line.dataset.state = kind;
    if (line.textContent !== text) line.textContent = text;
  }

  // The focus on something about to go would fall to the body.
  function keep(...going: (Node | false | undefined)[]): void {
    const at = root.activeElement;
    if (at && going.some((node) => node && node.contains(at))) state.focus();
  }

  function show(parts: { faulty?: boolean; retry?: boolean; off?: boolean } = {}): void {
    keep(!parts.faulty && faults, !parts.retry && retry, !parts.off && turnOn, !frame && turnOff);
    turnOff.hidden = !frame;
    faults.hidden = !parts.faulty;
    retry.hidden = !parts.retry;
    turnOn.hidden = !parts.off;
    stage.hidden = !frame;
    note.hidden = !frame;
    fit();
  }

  function off(text: string): void {
    announce = false;
    drop();
    say(text);
    show({ off: true });
  }

  function drop(): void {
    keep(frame);
    frame?.remove();
    frame = undefined;
    delete stage.dataset.held;
    resolved();
  }

  // Only from the frame of the preview: the scene inside it, and any other window, can post too.
  root.defaultView?.addEventListener("message", (event) => {
    if (!frame || event.source !== frame.contentWindow) return;
    const found = parseResolved(event.data);
    if (found) resolved(found);
  });

  scheme.value = currentScheme(
    root.documentElement.style.colorScheme,
    matchMedia("(prefers-color-scheme: dark)").matches,
  );
  for (const select of [state, scheme]) {
    select.addEventListener("change", () => actions.change(look()));
  }
  size.addEventListener("change", () => {
    stage.dataset.size = size.value;
    fit();
  });
  // The button goes away with what it did, so the focus has somewhere to be first.
  retry.addEventListener("click", () => {
    state.focus();
    say(""); // The same failure again is then announced again.
    actions.retry();
  });
  // Each of the two replaces the other, and takes the focus from it.
  turnOn.addEventListener("click", () => {
    turnOff.hidden = false;
    turnOff.focus();
    turnOn.hidden = true;
    say("");
    announce = true;
    actions.turnOn();
  });
  turnOff.addEventListener("click", () => {
    turnOn.hidden = false;
    turnOn.focus();
    actions.turnOff();
  });
  new ResizeObserver(fit).observe(stage);
  // No selector matches a frame that holds the focus: the window only says it left, or came back.
  const mark = () => {
    if (frame && root.activeElement === frame) stage.dataset.held = "";
    else delete stage.dataset.held;
  };
  for (const type of ["blur", "focus"]) {
    root.defaultView?.addEventListener(type, () => setTimeout(mark));
  }

  return {
    look,
    bind(bound: PreviewActions): void {
      actions = bound;
    },
    load(path: string): void {
      if (!frame) {
        frame = root.createElement("iframe");
        frame.id = "preview-frame";
        frame.setAttribute("sandbox", "allow-scripts");
        stage.append(frame);
        // Added after the empty document has loaded.
        frame.addEventListener("load", () => actions.loaded());
      }
      frame.title = frameTitle(path);
      say(announce ? PREVIEW_SHOWN : "");
      announce = false;
      show();
      // The old page stays until the new one arrives, and `Back` does not walk through them.
      frame.contentWindow!.location.replace(path);
    },
    showOff: (): void => off(PREVIEW_OFF),
    showHidden: (): void => off(PREVIEW_HIDDEN),
    showFaults(found: ThemeFaultResponse[]): void {
      announce = false;
      drop();
      keep(list);
      list.replaceChildren(
        ...found.map((fault) => {
          const item = root.createElement("li");
          const go = root.createElement("button");
          go.type = "button";
          go.textContent = faultText(fault);
          go.addEventListener("click", () => goTo(fault));
          item.append(go);
          return item;
        }),
      );
      say(PREVIEW_FAULTY, "faulty");
      show({ faulty: true });
    },
    showFailure(error: ApiFailure): void {
      announce = false;
      say(failureText(error), "failed");
      show({ retry: true });
    },
    clear(): void {
      announce = false;
      drop();
      list.replaceChildren();
      say("");
      show();
    },
  };
}
