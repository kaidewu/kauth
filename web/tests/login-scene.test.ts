import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const ADDRESS = "/theme-files/00000000-0000-0000-0000-000000000005/scene";

class FakeDocument extends EventTarget {
  hidden = false;
  documentElement = new EventTarget();
  children: object[] = [];
  frame = {
    id: "",
    src: "",
    inert: false,
    dataset: {} as Record<string, string>,
    attributes: {} as Record<string, string>,
    contentWindow: { postMessage: vi.fn() },
    setAttribute: (name: string, value: string) => {
      this.frame.attributes[name] = value;
    },
    remove: () => {
      this.children = this.children.filter((child) => child !== this.frame);
    },
  };
  page = {
    dataset: { state: "form" },
    append: (child: object) => this.children.push(child),
  };

  constructor(private metas: Record<string, string>) {
    super();
  }

  querySelector(selector: string) {
    if (selector === ".page") return this.page;
    return selector in this.metas ? { content: this.metas[selector] } : null;
  }

  createElement(tag: string) {
    if (tag === "iframe") return this.frame;
    const probe = {
      hidden: false,
      style: { color: "" },
      remove: () => {
        this.children = this.children.filter((child) => child !== probe);
      },
    };
    return probe;
  }
}

let frameDelay: number | null;
let stored: Map<string, string>;
let windowEvents: EventTarget;
let calm: EventTarget & { matches: boolean };
let pageChanged: () => void;
let observers: number;
let intersect: (isIntersecting: boolean) => void;

async function load(metas: Record<string, string> = { "head > meta[name=kauth-scene]": ADDRESS }) {
  const document = new FakeDocument(metas);
  vi.stubGlobal("document", document);
  vi.resetModules();
  await import("../src/login-scene");
  return document;
}

const mounted = (document: FakeDocument) => document.children.includes(document.frame);
const wait = (ms: number) => vi.advanceTimersByTime(ms);

function message(source: unknown, data: unknown) {
  windowEvents.dispatchEvent(Object.assign(new Event("message"), { source, data }));
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "setInterval", "clearInterval", "performance"] });
  frameDelay = 16;
  stored = new Map();
  windowEvents = new EventTarget();
  calm = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("addEventListener", windowEvents.addEventListener.bind(windowEvents));
  vi.stubGlobal("matchMedia", () => calm);
  observers = 0;
  vi.stubGlobal("window", windowEvents);
  vi.stubGlobal("parent", windowEvents);
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(callback: (entries: { isIntersecting: boolean }[]) => void) {
        observers += 1;
        intersect = (isIntersecting) => callback([{ isIntersecting }]);
      }
      observe() {}
      disconnect() {}
    },
  );
  vi.stubGlobal("requestAnimationFrame", (callback: () => void) => {
    if (frameDelay !== null) setTimeout(callback, frameDelay);
  });
  vi.stubGlobal("getComputedStyle", (probe: { style: { color: string } }) => ({
    color: `resolved ${probe.style.color}`,
  }));
  vi.stubGlobal("sessionStorage", {
    getItem: (key: string) => stored.get(key) ?? null,
    setItem: (key: string, value: string) => stored.set(key, value),
  });
  vi.stubGlobal(
    "MutationObserver",
    class {
      constructor(callback: () => void) {
        pageChanged = callback;
      }
      observe() {}
    },
  );
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("scene frame", () => {
  it("is sandboxed, inert and last in the page", async () => {
    const document = await load();
    expect(document.children.at(-1)).toBe(document.frame);
    expect(document.frame).toMatchObject({ id: "scene", src: ADDRESS, inert: true });
    expect(document.frame.attributes).toEqual({ sandbox: "allow-scripts" });
  });

  it.each([
    ["no meta", {}],
    ["a meta outside the head", { "meta[name=kauth-scene]": ADDRESS }],
    ["another page", { "head > meta[name=kauth-scene]": "/console" }],
    ["another host", { "head > meta[name=kauth-scene]": `https://evil.test${ADDRESS}` }],
    ["a query", { "head > meta[name=kauth-scene]": `${ADDRESS}?next=/` }],
    ["no uuid", { "head > meta[name=kauth-scene]": "/theme-files/../scene" }],
  ])("is not made with %s", async (_, metas: Record<string, string>) => {
    const document = await load(metas);
    expect(document.children).toEqual([]);
  });

  it("answers ready once, from the frame only, and follows the page", async () => {
    const document = await load();
    const { postMessage } = document.frame.contentWindow;
    message({}, "ready");
    message(document.frame.contentWindow, "other");
    expect(postMessage).not.toHaveBeenCalled();

    message(document.frame.contentWindow, "ready");
    message(document.frame.contentWindow, "ready");
    expect(document.frame.dataset.ready).toBe("");
    expect(postMessage).toHaveBeenCalledTimes(1);
    expect(postMessage).toHaveBeenLastCalledWith(
      {
        state: "form",
        reducedMotion: false,
        tokens: expect.objectContaining({ "accent-ink": "resolved var(--accent-ink)" }),
      },
      "*",
    );
    expect(document.children).toEqual([document.frame]);

    document.page.dataset.state = "working";
    pageChanged();
    expect(postMessage.mock.lastCall?.[0]).toMatchObject({ state: "working" });
    calm.matches = true;
    calm.dispatchEvent(new Event("change"));
    expect(postMessage.mock.lastCall?.[0]).toMatchObject({ reducedMotion: true });
    document.documentElement.dispatchEvent(new Event("schemechange"));
    expect(postMessage).toHaveBeenCalledTimes(4);
  });
});

describe("scene watchdog", () => {
  it("keeps a scene whose frames come in time", async () => {
    const document = await load();
    wait(60_000);
    expect(mounted(document)).toBe(true);
    expect(stored.size).toBe(0);
  });

  it.each([
    ["slow", 300],
    ["stopped", null],
  ])("removes a %s scene and does not start it again in the tab", async (_, delay) => {
    frameDelay = delay;
    const document = await load();
    wait(2000);
    expect(mounted(document)).toBe(true);
    wait(1000);
    expect(mounted(document)).toBe(false);

    frameDelay = 16;
    expect((await load()).children).toEqual([]);
  });

  it("keeps a scene with a late frame now and then", async () => {
    const document = await load();
    for (let turn = 0; turn < 8; turn += 1) {
      frameDelay = 300;
      wait(500);
      frameDelay = 16;
      wait(1500);
    }
    expect(mounted(document)).toBe(true);
  });

  it("does not count hidden time", async () => {
    frameDelay = null;
    const document = await load();
    document.hidden = true;
    wait(60_000);
    expect(mounted(document)).toBe(true);
  });

  it("forgets the late frames from before a hidden spell", async () => {
    frameDelay = 300;
    const document = await load();
    wait(1900);
    document.hidden = true;
    document.dispatchEvent(new Event("visibilitychange"));
    wait(1000);
    document.hidden = false;
    document.dispatchEvent(new Event("visibilitychange"));
    wait(700);
    expect(mounted(document)).toBe(true);
  });

  it("does not watch its place on a page of its own", async () => {
    await load();
    wait(5000);
    expect(observers).toBe(0);
  });

  it("in a frame, counts only while the page is on screen", async () => {
    vi.stubGlobal("parent", {});
    frameDelay = null;
    const document = await load();
    expect(observers).toBe(1);
    intersect(false);
    wait(60_000);
    expect(mounted(document)).toBe(true);
    intersect(true);
    wait(3000);
    expect(mounted(document)).toBe(false);
  });

  it("works where the storage throws", async () => {
    const refuse = () => {
      throw new Error("SecurityError");
    };
    vi.stubGlobal("sessionStorage", { getItem: refuse, setItem: refuse });
    frameDelay = null;
    const document = await load();
    expect(mounted(document)).toBe(true);
    wait(3000);
    expect(mounted(document)).toBe(false);
  });
});
