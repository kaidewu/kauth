import { afterEach, describe, expect, it, vi } from "vitest";
import type { PublishResult, ThemesApi } from "../src/api/themes";
import type { PreviewLook } from "../src/preview-look";
import {
  createThemePreviewFlow,
  HIDDEN,
  QUIET_MS,
  UNSETTLED,
  whenResponsive,
} from "../src/theme-preview-flow";

const ok: PublishResult = { ok: true, value: undefined };
const faults = [{ file: "login.html", line: 1, fault: "mark_missing" as const, detail: null }];
const v1 = { themeId: "t", version: "v1" };
const v2 = { themeId: "t", version: "v2" };
const mark = UNSETTLED + "t";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
}

const answered = () => new Promise((done) => setTimeout(done));

function setup(stored = new Map<string, string>()) {
  const api = { preview: vi.fn<ThemesApi["preview"]>(async () => ok) };
  const view = {
    load: vi.fn(),
    showOff: vi.fn(),
    showHidden: vi.fn(),
    showFaults: vi.fn(),
    showFailure: vi.fn(),
    clear: vi.fn(),
  };
  const watched: { done: () => void; cancel: ReturnType<typeof vi.fn> }[] = [];
  const look: PreviewLook = { state: "form", scheme: "light" };
  const flow = createThemePreviewFlow({
    api,
    look,
    view,
    storage: () => ({
      getItem: (key) => stored.get(key) ?? null,
      setItem: (key, value) => void stored.set(key, value),
      removeItem: (key) => void stored.delete(key),
    }),
    settled: (done) => {
      const cancel = vi.fn();
      watched.push({ done, cancel });
      return cancel;
    },
  });
  return { api, view, flow, stored, watched };
}

const path = (version: string, page: string, state: string, scheme = "light") =>
  `/api/v1/themes/t/preview/${page}?base=${version}#state=${state}&scheme=${scheme}`;

describe("the preview of the open theme", () => {
  it("asks once for each version and page, never for a look", async () => {
    const { api, view, flow } = setup();
    flow.show(v1);
    await answered();
    expect(view.load).toHaveBeenLastCalledWith(path("v1", "sign-in", "form"));
    flow.show({ ...v1 });
    flow.change({ state: "working", scheme: "dark" });
    expect(view.load).toHaveBeenLastCalledWith(path("v1", "sign-in", "working", "dark"));
    expect(api.preview).toHaveBeenCalledTimes(1);

    flow.change({ state: "denied", scheme: "dark" });
    await answered();
    expect(view.load).toHaveBeenLastCalledWith(path("v1", "denied", "denied", "dark"));
    flow.show(v2);
    await answered();
    expect(view.load).toHaveBeenLastCalledWith(path("v2", "denied", "denied", "dark"));
    expect(api.preview.mock.calls).toEqual([
      [v1, "sign-in"],
      [v1, "denied"],
      [v2, "denied"],
    ]);
  });

  it("uses the latest look and drops an answer that is no longer wanted", async () => {
    const { api, view, flow } = setup();
    const late = deferred<PublishResult>();
    api.preview.mockReturnValueOnce(late.promise);
    flow.show(v1);
    flow.show(v2);
    flow.change({ state: "cancelled", scheme: "light" });
    await answered();
    late.resolve(ok);
    await answered();
    expect(view.load.mock.calls).toEqual([[path("v2", "sign-in", "cancelled")]]);
  });

  it("shows the faults, and the frame again after a good save", async () => {
    const { api, view, flow, stored } = setup();
    api.preview.mockResolvedValueOnce({ ok: false, error: "theme_faulty", faults });
    flow.show(v1);
    await answered();
    expect(view.showFaults).toHaveBeenCalledWith(faults);
    expect(view.load).not.toHaveBeenCalled();
    expect(stored.size).toBe(0);
    flow.show(v2);
    await answered();
    expect(view.load).toHaveBeenCalledTimes(1);
  });

  it.each(["unauthenticated", "forbidden", "unavailable"] as const)(
    "only says %s, and can try again",
    async (error) => {
      const { api, view, flow } = setup();
      api.preview.mockResolvedValueOnce({ ok: false, error });
      flow.show(v1);
      await answered();
      expect(view.showFailure).toHaveBeenCalledWith(error);
      expect(view.load).not.toHaveBeenCalled();
      flow.retry();
      await answered();
      expect(view.load).toHaveBeenCalledTimes(1);
    },
  );

  it("is cleared with the theme, and drops what was on its way", async () => {
    const { api, view, flow } = setup();
    const late = deferred<PublishResult>();
    api.preview.mockReturnValueOnce(late.promise);
    flow.show(v1);
    flow.show();
    late.resolve(ok);
    await answered();
    expect(view.clear).toHaveBeenCalledTimes(1);
    expect(view.load).not.toHaveBeenCalled();
  });
});

describe("the mark of a theme that may have stopped the page", () => {
  it("is written before loading and removed once the page stayed responsive", async () => {
    const { view, flow, stored, watched } = setup();
    view.load.mockImplementationOnce(() => expect(stored.has(mark)).toBe(true));
    flow.show(v1);
    await answered();
    expect(stored.has(mark)).toBe(true);
    flow.loaded();
    watched[0].done();
    expect(stored.has(mark)).toBe(false);
  });

  it("starts counting again for a new document, not for a new look", async () => {
    const { flow, stored, watched } = setup();
    flow.show(v1);
    await answered();
    flow.loaded();
    watched[0].done();
    flow.change({ state: "working", scheme: "light" });
    expect(stored.has(mark)).toBe(false);
    flow.show(v2);
    await answered();
    expect(stored.has(mark)).toBe(true);
    expect(watched[0].cancel).toHaveBeenCalled();
  });

  it.each([
    ["closed", [undefined]],
    ["left for another theme", [{ themeId: "u", version: "u1" }]],
  ])("is removed when the theme is %s", async (_, [next]) => {
    const { flow, stored, watched } = setup();
    flow.show(v1);
    await answered();
    flow.loaded();
    flow.show(next);
    expect(stored.has(mark)).toBe(false);
    expect(watched[0].cancel).toHaveBeenCalled();
  });

  it("stays when the whole page is left, as a reload out of a stall does", async () => {
    const { flow, stored } = setup();
    flow.show(v1);
    await answered();
    flow.pageHidden();
    flow.show();
    expect(stored.has(mark)).toBe(true);
  });

  it("keeps the preview off until asked, through saves and closing", async () => {
    const { api, view, flow, stored } = setup(new Map([[mark, "1"]]));
    flow.show(v1);
    flow.show(v2);
    flow.change({ state: "denied", scheme: "light" });
    await answered();
    expect(view.showOff).toHaveBeenCalledTimes(1);
    expect(api.preview).not.toHaveBeenCalled();
    expect(view.load).not.toHaveBeenCalled();
    flow.show();
    expect(stored.has(mark)).toBe(true);

    flow.show(v2);
    flow.turnOn();
    await answered();
    expect(view.load).toHaveBeenLastCalledWith(path("v2", "denied", "denied"));
  });

  it("is not read again for a save before the first load settles", async () => {
    const { api, view, flow } = setup();
    flow.show(v1);
    await answered();
    flow.show(v2);
    await answered();
    expect(view.showOff).not.toHaveBeenCalled();
    expect(api.preview).toHaveBeenCalledTimes(2);
  });

  it("leaves the preview on where the storage throws", async () => {
    const view = { load: vi.fn(), showOff: vi.fn(), showHidden: vi.fn(), showFaults: vi.fn() };
    const flow = createThemePreviewFlow({
      api: { preview: async () => ok },
      look: { state: "form", scheme: "light" },
      view: { ...view, showFailure: vi.fn(), clear: vi.fn() },
      storage: () => {
        throw new Error("SecurityError");
      },
      settled: () => () => {},
    });
    flow.show(v1);
    await answered();
    expect(view.load).toHaveBeenCalledTimes(1);
  });
});

describe("a preview hidden by hand", () => {
  const hidden = HIDDEN + "t";

  it("asks for nothing more: not on a save, another state or the next opening", async () => {
    const { api, view, flow, stored } = setup();
    flow.show(v1);
    await answered();
    flow.turnOff();
    expect(view.showHidden).toHaveBeenCalledTimes(1);
    flow.show(v2);
    flow.change({ state: "denied", scheme: "light" });
    flow.show();
    flow.show(v2);
    await answered();
    expect(api.preview).toHaveBeenCalledTimes(1);
    expect(view.load).toHaveBeenCalledTimes(1);
    expect(view.showHidden).toHaveBeenCalledTimes(2);
    expect(view.showOff).not.toHaveBeenCalled();
    expect(stored.has(hidden)).toBe(true);
    // Hidden on purpose is not a stall.
    expect(stored.has(mark)).toBe(false);
  });

  it("drops the answer on its way, and is only hidden for its own theme", async () => {
    const { api, view, flow } = setup();
    const late = deferred<PublishResult>();
    api.preview.mockReturnValueOnce(late.promise);
    flow.show(v1);
    flow.turnOff();
    late.resolve(ok);
    await answered();
    expect(view.load).not.toHaveBeenCalled();
    flow.show({ themeId: "u", version: "u1" });
    await answered();
    expect(view.load).toHaveBeenCalledTimes(1);
  });

  it("comes back when asked, and stays on for the next opening", async () => {
    const { view, flow, stored, watched } = setup();
    flow.show(v1);
    await answered();
    flow.loaded();
    flow.turnOff();
    expect(watched[0].cancel).toHaveBeenCalled();
    flow.turnOn();
    await answered();
    expect(view.load).toHaveBeenCalledTimes(2);
    expect(stored.has(hidden)).toBe(false);
    expect(stored.has(mark)).toBe(true);
  });
});

describe("a responsive page", () => {
  afterEach(() => void vi.unstubAllGlobals());

  function frames() {
    let now = 0;
    let next: (() => void) | undefined;
    const document = { hidden: false };
    vi.stubGlobal("document", document);
    vi.stubGlobal("performance", { now: () => now });
    vi.stubGlobal("requestAnimationFrame", (callback: () => void) => {
      next = callback;
      return 1;
    });
    vi.stubGlobal("cancelAnimationFrame", () => (next = undefined));
    const run = (time: number, gap = 100) => {
      for (const end = now + time; now < end; ) {
        now += gap;
        // A frame is asked for once.
        const answer = next;
        next = undefined;
        answer?.();
      }
    };
    return { document, run };
  }

  it("is one whose frames came in time for a while", () => {
    const { run } = frames();
    const done = vi.fn();
    whenResponsive(done);
    run(QUIET_MS);
    expect(done).not.toHaveBeenCalled();
    run(200);
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("starts over after a late frame, and does not count hidden time", () => {
    const { document, run } = frames();
    const done = vi.fn();
    whenResponsive(done);
    run(2000);
    run(1000, 1000);
    run(2000);
    document.hidden = true;
    run(QUIET_MS * 2);
    document.hidden = false;
    run(2000);
    expect(done).not.toHaveBeenCalled();
    run(1200);
    expect(done).toHaveBeenCalledTimes(1);
  });

  it("can be given up", () => {
    const { run } = frames();
    const done = vi.fn();
    whenResponsive(done)();
    run(QUIET_MS * 2);
    expect(done).not.toHaveBeenCalled();
  });
});
