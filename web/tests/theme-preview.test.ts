import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  createThemePreviewView,
  failureText,
  frameTitle,
  PREVIEW_FAULTY,
  PREVIEW_HIDDEN,
  PREVIEW_OFF,
  PREVIEW_SHOWN,
} from "../src/views/theme-preview";

const at = (path: string) => fileURLToPath(new URL(path, import.meta.url));
const html = readFileSync(at("../themes.html"), "utf8");

function fake() {
  const listeners: Record<string, ((event?: unknown) => void)[]> = {};
  const node = {
    textContent: "",
    value: "",
    hidden: false,
    title: "",
    id: "",
    type: "",
    clientWidth: 640,
    dataset: {} as Record<string, string>,
    attributes: {} as Record<string, string>,
    children: [] as object[],
    style: { colorScheme: "", setProperty: vi.fn() },
    contentWindow: { location: { replace: vi.fn() } },
    focus: vi.fn(),
    addEventListener: (type: string, listener: (event?: unknown) => void) =>
      (listeners[type] ??= []).push(listener),
    emit: (type: string, event?: unknown) => listeners[type]?.forEach((listener) => listener(event)),
    setAttribute: (name: string, value: string) => void (node.attributes[name] = value),
    append: (...children: object[]) => void node.children.push(...children),
    replaceChildren: (...children: object[]) => void (node.children = children),
    remove: vi.fn(),
    contains: (other: object): boolean => other === node || node.children.includes(other),
  };
  return node;
}

function setup() {
  const elements = new Map<string, ReturnType<typeof fake>>();
  const element = (id: string) => {
    const found = elements.get(id) ?? fake();
    elements.set(id, found);
    return found;
  };
  element("preview-state").value = "form";
  element("preview-size").value = "desktop";
  const made: ReturnType<typeof fake>[] = [];
  const createElement = () => (made.push(fake()), made.at(-1)!);
  const root = {
    getElementById: element,
    createElement,
    documentElement: fake(),
    activeElement: null as object | null,
    defaultView: fake(),
  };
  const goTo = vi.fn();
  const resolved = vi.fn();
  const view = createThemePreviewView(root as unknown as Document, goTo, resolved);
  const actions = { change: vi.fn(), retry: vi.fn(), turnOn: vi.fn(), turnOff: vi.fn(), loaded: vi.fn() };
  view.bind(actions);
  return { view, element, made, actions, goTo, resolved, root };
}

beforeEach(() => {
  vi.stubGlobal("matchMedia", () => ({ matches: true }));
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
    },
  );
});
afterEach(() => void vi.unstubAllGlobals());

describe("preview view", () => {
  it("frames the page with only scripts, names it and fits it", () => {
    const { view, element, made, actions } = setup();
    view.load("/api/v1/themes/t/preview/sign-in?base=v#state=form");
    view.load("/api/v1/themes/t/preview/denied?base=v#state=denied");
    expect(made).toHaveLength(1);
    const [frame] = made;
    expect(frame.attributes).toEqual({ sandbox: "allow-scripts" });
    expect(frame.title).toBe("Preview of the access denied page");
    expect(frame.contentWindow.location.replace).toHaveBeenCalledTimes(2);
    frame.emit("load");
    expect(actions.loaded).toHaveBeenCalledTimes(1);
    expect(element("preview-stage").hidden).toBe(false);
    expect(element("preview-stage").style.setProperty).toHaveBeenLastCalledWith("--fit", "0.5");
    expect(frameTitle("/preview/sign-in?x")).toBe("Preview of the sign-in page");
  });

  it("starts in the scheme of the console and reports the controls", () => {
    const { view, element, actions } = setup();
    expect(view.look()).toEqual({ state: "form", scheme: "dark" });
    element("preview-state").value = "working";
    element("preview-state").emit("change");
    expect(actions.change).toHaveBeenLastCalledWith({ state: "working", scheme: "dark" });
    element("preview-size").value = "phone";
    element("preview-size").emit("change");
    expect(element("preview-stage").dataset.size).toBe("phone");
    expect(actions.change).toHaveBeenCalledTimes(1);
  });

  it("puts faults where the frame was, each leading to its line", () => {
    const { view, element, made, goTo } = setup();
    view.load("/preview/sign-in");
    const fault = { file: "login.html", line: 3, fault: "mark_missing" as const, detail: null };
    view.showFaults([fault]);
    expect(made[0].remove).toHaveBeenCalled();
    expect(element("preview-stage").hidden).toBe(true);
    expect(element("preview-faults").hidden).toBe(false);
    expect(element("preview-line").textContent).toBe(PREVIEW_FAULTY);
    made[2].emit("click");
    expect(goTo).toHaveBeenCalledWith(fault);
  });

  it("offers to show a preview that is off, and to try a failed one again", () => {
    const { view, element, actions } = setup();
    view.showOff();
    expect(element("preview-line").textContent).toBe(PREVIEW_OFF);
    expect(element("preview-show").hidden).toBe(false);
    element("preview-show").emit("click");
    expect(actions.turnOn).toHaveBeenCalled();
    expect(element("preview-hide").focus).toHaveBeenCalled();

    view.showFailure("forbidden");
    expect(element("preview-line").textContent).toBe(failureText("forbidden"));
    expect(element("preview-show").hidden).toBe(true);
    expect(element("preview-retry").hidden).toBe(false);
    element("preview-retry").emit("click");
    expect(actions.retry).toHaveBeenCalled();
    view.clear();
    expect(element("preview-line").textContent).toBe("");
    expect(element("preview-retry").hidden).toBe(true);
  });
});

describe("preview focus and announcements", () => {
  it("moves the focus to State only when what holds it goes away", () => {
    const { view, element, made, root } = setup();
    const state = element("preview-state");

    view.load("/preview/sign-in");
    root.activeElement = fake();
    view.showFaults([]);
    expect(state.focus).not.toHaveBeenCalled();

    view.load("/preview/sign-in");
    root.activeElement = made.at(-1)!;
    view.showFaults([]);
    expect(state.focus).toHaveBeenCalledTimes(1);

    root.activeElement = element("preview-retry");
    view.showFailure("unavailable");
    expect(state.focus).toHaveBeenCalledTimes(1);
    view.load("/preview/sign-in");
    expect(state.focus).toHaveBeenCalledTimes(2);

    const fault = { file: "login.html", line: 1, fault: "mark_missing" as const, detail: null };
    root.activeElement = null;
    view.showFaults([fault]);
    root.activeElement = element("preview-fault-list").children[0];
    view.showFaults([fault]);
    expect(state.focus).toHaveBeenCalledTimes(3);
  });

  it("swaps Hide and Show, moving the focus and saying which it is", () => {
    const { view, element, made, actions } = setup();
    const line = element("preview-line");
    const hide = element("preview-hide");
    const show = element("preview-show");

    view.load("/preview/sign-in");
    expect(hide.hidden).toBe(false);
    hide.emit("click");
    expect(show.focus).toHaveBeenCalledTimes(1);
    expect(actions.turnOff).toHaveBeenCalled();
    view.showHidden();
    expect(made[0].remove).toHaveBeenCalled();
    expect(line.textContent).toBe(PREVIEW_HIDDEN);
    expect([hide.hidden, show.hidden]).toEqual([true, false]);

    show.emit("click");
    expect(hide.focus).toHaveBeenCalledTimes(1);
    expect([hide.hidden, show.hidden]).toEqual([false, true]);
    view.load("/preview/sign-in");
    expect(line.textContent).toBe(PREVIEW_SHOWN);
    view.load("/preview/sign-in");
    expect(line.textContent).toBe("");
  });

  it("has nothing to hide without a frame", () => {
    const { view, element, root } = setup();
    view.load("/preview/sign-in");
    root.activeElement = element("preview-hide");
    view.showFaults([]);
    expect(element("preview-hide").hidden).toBe(true);
    expect(element("preview-state").focus).toHaveBeenCalled();
  });

  it("marks the stage while the frame holds the focus", () => {
    vi.useFakeTimers();
    const { view, element, made, root } = setup();
    view.load("/preview/sign-in");
    root.activeElement = made[0];
    root.defaultView.emit("blur");
    vi.runAllTimers();
    expect(element("preview-stage").dataset.held).toBe("");
    root.activeElement = null;
    root.defaultView.emit("focus");
    vi.runAllTimers();
    expect(element("preview-stage").dataset.held).toBeUndefined();
    vi.useRealTimers();
  });

  it("clears the line on Try again, so the same failure is said again", () => {
    const { view, element } = setup();
    view.showFailure("unavailable");
    element("preview-retry").emit("click");
    expect(element("preview-line").textContent).toBe("");
  });
});

describe("preview markup", () => {
  it("is after the code, inside the editor, with labelled native controls", () => {
    expect(html.indexOf('id="code"')).toBeLessThan(html.indexOf('id="preview"'));
    expect(html.indexOf('id="preview"')).toBeLessThan(html.indexOf('<fieldset id="actions"'));
    for (const id of ["state", "size", "scheme"]) {
      expect(html).toMatch(new RegExp(`<label>\\w+\\s*<select id="preview-${id}">`));
    }
    expect(html).toContain('<p id="preview-line" aria-live="polite">');
    expect(html).not.toContain("<iframe");
  });

  it("has one message listener in the console, that of the preview view", () => {
    const own = readdirSync(at("../src"), { recursive: true, encoding: "utf8" });
    const sources = own.filter((name) => /^(themes|theme-|views\/theme|api\/).*\.ts$/.test(name));
    expect(sources).toContain("theme-preview-flow.ts");
    const listening = sources.filter((source) =>
      /"message"|onmessage/.test(readFileSync(at(`../src/${source}`), "utf8")),
    );
    expect(listening).toEqual(["views/theme-preview.ts"]);
  });

  it("takes colours only from its own frame, and only in the expected shape", () => {
    const { view, made, resolved, root } = setup();
    const colours = { bg: "#ffffff", ink: "#000000", accent: "#123456" };
    const scheme = { ...colours, "accent-ink": "#ffffff", field: "#eeeeee" };
    const data = { light: scheme, dark: scheme, radius: 6 };
    const post = (source: unknown, sent: unknown) =>
      root.defaultView.emit("message", { source, data: sent });

    post(made[0]?.contentWindow ?? null, data);
    view.load("/preview/sign-in");
    const frame = made[0].contentWindow;
    post({}, data);
    post(frame, { ...data, radius: "6" });
    expect(resolved).not.toHaveBeenCalled();
    post(frame, data);
    expect(resolved).toHaveBeenCalledExactlyOnceWith(data);
    view.clear();
    expect(resolved).toHaveBeenLastCalledWith();
    post(frame, data);
    expect(resolved).toHaveBeenCalledTimes(2);
  });
});
