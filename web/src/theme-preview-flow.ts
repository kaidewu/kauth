import { previewPath, type PreviewName, type PreviewTarget, type ThemesApi } from "./api/themes";
import { lookHash, type PreviewLook } from "./preview-look";
import type { ApiFailure } from "./types/api";
import type { ThemeFaultResponse } from "./types/theme";

export type { PreviewTarget };

export const UNSETTLED = "kauth-preview-unsettled:";
export const HIDDEN = "kauth-preview-hidden:";
export const QUIET_MS = 3000;
const LATE_MS = 200;

/**
 * Calls `done` after a stretch of frames that all came in time. Not a timer: an overdue one
 * fires as soon as a freeze ends, and timers go on while painting is stalled.
 */
export function whenResponsive(done: () => void): () => void {
  let since = 0;
  let last: number | undefined;
  let frame = 0;
  const tick = () => {
    const now = performance.now();
    if (document.hidden || last === undefined || now - last > LATE_MS) since = now;
    last = now;
    if (now - since >= QUIET_MS) return done();
    frame = requestAnimationFrame(tick);
  };
  frame = requestAnimationFrame(tick);
  return () => cancelAnimationFrame(frame);
}

export interface ThemePreviewDependencies {
  api: Pick<ThemesApi, "preview">;
  look: PreviewLook;
  view: {
    load(path: string): void;
    showOff(): void;
    showHidden(): void;
    showFaults(faults: ThemeFaultResponse[]): void;
    showFailure(error: ApiFailure): void;
    clear(): void;
  };
  storage(): Pick<Storage, "getItem" | "setItem" | "removeItem">;
  settled(done: () => void): () => void;
}

export function createThemePreviewFlow(dependencies: ThemePreviewDependencies) {
  const { api, view, storage, settled } = dependencies;
  let look = dependencies.look;
  let target: PreviewTarget | undefined;
  /** The address in the frame, without the look. */
  let framed: string | undefined;
  let off = false;
  let leaving = false;
  let cancel: (() => void) | undefined;
  // Answers for a version or page no longer wanted are dropped.
  let asked = 0;

  const page = (): PreviewName => (look.state === "denied" ? "denied" : "sign-in");

  function marked(key: string): boolean {
    try {
      return storage().getItem(key) !== null;
    } catch {
      return false;
    }
  }

  function keepMark(key: string, set: boolean): void {
    try {
      if (set) storage().setItem(key, "1");
      else storage().removeItem(key);
    } catch {
      // Storage is blocked: the preview then starts on at every visit.
    }
  }

  // The mark outlives a tab that a theme froze: the next visit then starts without the preview.
  const mark = (themeId: string, unsettled: boolean) => keepMark(UNSETTLED + themeId, unsettled);

  function unwatch(): void {
    cancel?.();
    cancel = undefined;
  }

  function load(themeId: string, path: string): void {
    // Another look is only another fragment: no new document, so nothing to watch.
    if (path !== framed) {
      unwatch();
      mark(themeId, true);
      framed = path;
    }
    view.load(path + lookHash(look));
  }

  async function ask(): Promise<void> {
    const wanted = target;
    if (!wanted || off) return;
    const turn = ++asked;
    const name = page();
    const answer = await api.preview(wanted, name);
    if (turn !== asked) return;
    if (answer.ok) return load(wanted.themeId, previewPath(wanted, name));
    if (!answer.faults) return view.showFailure(answer.error);
    unwatch();
    framed = undefined;
    mark(wanted.themeId, false);
    view.showFaults(answer.faults);
  }

  function close(): void {
    asked += 1;
    if (!target) return;
    unwatch();
    // Reloading is the way out of a stalled page, so leaving the page is not a normal close.
    if (!off && !leaving) mark(target.themeId, false);
    target = framed = undefined;
    off = false;
    view.clear();
  }

  return {
    show(next?: PreviewTarget): void {
      if (!next) return close();
      if (next.themeId === target?.themeId) {
        if (next.version === target.version) return;
        target = next;
        return void ask();
      }
      close();
      target = next;
      const hidden = marked(HIDDEN + next.themeId);
      off = hidden || marked(UNSETTLED + next.themeId);
      if (hidden) view.showHidden();
      else if (off) view.showOff();
      else void ask();
    },
    change(next: PreviewLook): void {
      const before = page();
      look = next;
      if (page() !== before) return void ask();
      if (framed) view.load(framed + lookHash(look));
    },
    retry: (): void => void ask(),
    turnOn(): void {
      if (target) keepMark(HIDDEN + target.themeId, false);
      off = false;
      void ask();
    },
    turnOff(): void {
      if (!target || off) return;
      asked += 1;
      unwatch();
      // Hidden on purpose, so the page was not stalled.
      mark(target.themeId, false);
      keepMark(HIDDEN + target.themeId, true);
      framed = undefined;
      off = true;
      view.showHidden();
    },
    /** The frame has its document: from here the page must stay responsive for a while. */
    loaded(): void {
      const themeId = target?.themeId;
      if (!themeId) return;
      unwatch();
      cancel = settled(() => mark(themeId, false));
    },
    pageHidden(): void {
      leaving = true;
    },
    pageShown(): void {
      leaving = false;
    },
  };
}
