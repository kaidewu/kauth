import { describe, expect, it, vi } from "vitest";
import type { Resolved } from "../src/preview-colours";
import { readSettings } from "../src/theme-upload";
import {
  createThemeBasicsView,
  FROM_THEME,
  NOT_READ,
  RADIUS_RANGE,
} from "../src/views/theme-basics";

function fake() {
  const listeners: Record<string, (() => void)[]> = {};
  const node = {
    id: "",
    value: "",
    textContent: "",
    hidden: false,
    disabled: false,
    validity: { badInput: false },
    attributes: {} as Record<string, string>,
    addEventListener: (type: string, listener: () => void) =>
      (listeners[type] ??= []).push(listener),
    emit: (type: string) => listeners[type]?.forEach((listener) => listener()),
    setAttribute: (name: string, value: string) => void (node.attributes[name] = value),
    removeAttribute: (name: string) => void delete node.attributes[name],
    append: vi.fn(),
    focus: vi.fn(),
  };
  return node;
}

function setup(settings = "{}", builtIn = false) {
  const elements = new Map<string, ReturnType<typeof fake>>();
  const made: ReturnType<typeof fake>[] = [];
  const root = {
    getElementById: (id: string) => {
      const found = elements.get(id) ?? made.find((each) => each.id === id) ?? fake();
      elements.set(id, found);
      return found;
    },
    createElement: () => (made.push(fake()), made.at(-1)!),
  };
  const edit = vi.fn();
  const view = createThemeBasicsView(root as unknown as Document, edit);
  view.show(readSettings(settings), builtIn);
  return { view, edit, at: root.getElementById };
}

const colours = (accent: string) => ({
  bg: "#ffffff",
  ink: "#000000",
  accent,
  "accent-ink": "#ffffff",
  field: "#eeeeee",
});
const found = (radius: number | null = 12): Resolved => ({
  light: colours("#000000"),
  dark: colours("#999999"),
  radius,
});

describe("Basics", () => {
  it("shows the set value, else the one of the theme, else that none was read", () => {
    const { view, at } = setup('{"tokens":{"bg":{"light":"#0C1014"}}}');
    expect(at("state-light-bg").textContent).toBe("#0C1014");
    expect(at("state-dark-bg").textContent).toBe(NOT_READ);
    expect(at("clear-light-bg").hidden).toBe(false);
    expect(at("clear-dark-bg").hidden).toBe(true);
    view.resolved(found());
    expect(at("colour-light-bg").value).toBe("#0C1014");
    expect(at("colour-dark-bg").value).toBe("#ffffff");
    expect(at("state-dark-bg").textContent).toBe(FROM_THEME);
    expect(at("radius").value).toBe("12");
    view.resolved();
    expect(at("state-dark-bg").textContent).toBe(NOT_READ);
  });

  it("writes a picked colour, and clearing it returns to the theme's", () => {
    const { view, edit, at } = setup();
    view.resolved(found());
    at("colour-dark-accent").value = "#123456";
    at("colour-dark-accent").emit("input");
    expect(edit).toHaveBeenLastCalledWith('{"tokens":{"accent":{"dark":"#123456"}}}');
    at("clear-dark-accent").emit("click");
    expect(edit).toHaveBeenLastCalledWith('{"tokens":{}}');
    expect(at("colour-dark-accent").focus).toHaveBeenCalled();
    expect(at("state-dark-accent").textContent).toBe(NOT_READ);
  });

  it("saves only a radius from 0 to 24", () => {
    const { edit, at } = setup();
    const type = (value: string) => {
      at("radius").value = value;
      at("radius").emit("input");
    };
    for (const value of ["25", "-1", "1.5"]) {
      type(value);
      expect(at("radius-error").textContent).toBe(RADIUS_RANGE);
      expect(at("radius").value).toBe(value);
    }
    expect(edit).not.toHaveBeenCalled();
    type("0");
    expect(at("radius-error").textContent).toBe("");
    expect(edit).toHaveBeenLastCalledWith('{"tokens":{"radius":0}}');
    type("");
    expect(edit).toHaveBeenLastCalledWith('{"tokens":{}}');
  });

  it("writes the same radius refusal once, so that it is announced once", () => {
    const { at } = setup();
    const line = at("radius-error");
    let text = "";
    let writes = 0;
    Object.defineProperty(line, "textContent", {
      get: () => text,
      set: (next: string) => {
        text = next;
        writes += 1;
      },
    });
    for (const value of ["25", "250"]) {
      at("radius").value = value;
      at("radius").emit("input");
    }
    expect(text).toBe(RADIUS_RANGE);
    expect(writes).toBe(1);
  });

  it("keeps nothing of the digits typed on the way to a refused radius", () => {
    const { edit, at } = setup('{"tokens":{"radius":6}}');
    for (const value of ["2", "25"]) {
      at("radius").value = value;
      at("radius").emit("input");
    }
    expect(edit).toHaveBeenLastCalledWith('{"tokens":{"radius":6}}');
    expect(at("radius-state").textContent).toBe("6 px");
  });

  it("says a radius of the theme over 24 beside an empty box", () => {
    const { view, at } = setup();
    view.resolved(found(999));
    expect(at("radius").value).toBe("");
    expect(at("radius-state").textContent).toBe(`${FROM_THEME}: 999 px`);
  });

  it("warns of the set values over those of the theme, once all four are known", () => {
    const { view, at } = setup('{"tokens":{"accent":{"light":"#ffffff"}}}');
    expect(at("contrast").textContent).toBe("");
    view.resolved(found());
    expect(at("contrast").textContent).toContain("1.0 in light, 2.8 in dark");
    view.clear();
    expect(at("contrast").textContent).toBe("");
  });

  it("changes nothing in a built-in theme, and warns of nothing", () => {
    const { view, edit, at } = setup("{}", true);
    view.resolved(found());
    expect(at("colour-light-bg").disabled).toBe(true);
    expect(at("radius").disabled).toBe(true);
    expect(at("contrast").textContent).toBe("");
    at("colour-light-bg").emit("input");
    expect(edit).not.toHaveBeenCalled();
  });
});
