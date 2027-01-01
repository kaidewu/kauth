import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import type { ThemeOverviewResponse } from "../src/types/theme";
import {
  assignable,
  createThemesView,
  PLATES,
  STATE_LABELS,
  statusText,
  THEME_MESSAGES,
  usedBy,
  keptBy,
} from "../src/views/themes";
import { wiring, WIRING_LIMIT } from "../src/views/wiring";

const read = (path: string) =>
  readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
const html = read("../themes.html");

function overview(choices: (string | null)[]): ThemeOverviewResponse {
  return {
    themes: [
      { theme_id: "n", name: "nostromo", state: "built_in" },
      { theme_id: "g", name: "graphite", state: "built_in" },
    ],
    default_theme_id: "n",
    applications: choices.map((theme_id, index) => ({
      client_id: `id-${index}`,
      name: `test-app-${index}`,
      theme_id,
    })),
  };
}

describe("themes page", () => {
  it("has the language, landmark, heading, one live region and nothing inline", () => {
    expect(html).toContain('<html lang="en">');
    expect(html).toMatch(/<main>[\s\S]*<h1>Themes<\/h1>[\s\S]*<\/main>/);
    expect(html.match(/role="status"/g)).toHaveLength(1);
    expect(html).not.toMatch(/<script(?![^>]*\ssrc=)/);
    expect(html).not.toMatch(/<style|\sstyle=|\son\w+=/);
    expect(html).toContain('<div id="management" hidden>');
    expect(html).toContain('<fieldset id="actions" disabled>');
    expect(html.match(/<a [^>]*>/g)!.at(-2)).toBe('<a href="/themes" aria-current="page">');
    expect(html).toContain('class="wiring" aria-hidden="true" hidden');
    expect(html.replace(/\s+/g, " ")).toContain(
      "Opening Kauth directly always shows today's page, so a theme cannot lock you out of the console.",
    );
  });

  it("says who uses each theme, through the default or not", () => {
    const shown = overview(["g", null, "g"]);
    expect(usedBy(shown, "g")).toBe("Used by test-app-0 and test-app-2.");
    expect(usedBy(shown, "n")).toBe("Default. Used by test-app-1.");
    expect(usedBy(overview([]), "g")).toBe("No application uses it.");
    expect(usedBy(overview(Array(7).fill("g")), "g")).toContain("test-app-4 and 2 more.");
  });

  it("says what keeps a theme from being deleted, by own choice or as the default", () => {
    expect(keptBy(overview([null, null]), "g")).toBe("");
    // Applications that only follow the default do not keep it: the default itself does.
    expect(keptBy(overview([null]), "n")).toBe(
      "It is the default theme. Choose another default to delete this one.",
    );
    expect(keptBy(overview(["g", null]), "g")).toBe(
      "Used by test-app-0. Give it another theme to delete this one.",
    );
    expect(keptBy(overview(Array(6).fill("g")), "g")).toBe(
      "Used by test-app-0, test-app-1, test-app-2, test-app-3, test-app-4 and 1 more. " +
        "Give them another theme to delete this one.",
    );
    expect(keptBy(overview(["n", null]), "n")).toBe(
      "Used by test-app-0. Give it another theme to delete this one. " +
        "It is the default theme. Choose another default to delete this one.",
    );
  });

  it("draws an own choice solid and the default dashed, all through the default row", () => {
    const drawing = wiring(overview(["g", null]))!;
    expect(drawing.rows).toEqual(["Default", "test-app-0", "test-app-1"]);
    expect(drawing.themes).toEqual(["nostromo", "graphite"]);
    expect(drawing.wires).toEqual([
      { key: "default", path: "M0 0.5 L50 0.5 L100 0.75", own: false },
      { key: "id-0", path: "M0 1.5 L100 2.25", own: true },
      { key: "id-1", path: "M0 2.5 L50 0.5", own: false },
    ]);
    expect(wiring(overview([null]))!.themes).toEqual(["nostromo"]);
  });

  it("draws nothing without applications or above the limit", () => {
    expect(wiring(overview([]))).toBeUndefined();
    expect(wiring(overview(Array(WIRING_LIMIT).fill(null)))).toBeDefined();
    expect(wiring(overview(Array(WIRING_LIMIT + 1).fill(null)))).toBeUndefined();
  });

  it("has a drawing for the built-in themes and one for any other", () => {
    expect(Object.keys(PLATES)).toEqual([
      "nostromo",
      "graphite",
      "poster",
      "orchard",
      "ridge",
      "other",
    ]);
  });

  it("words the state of a theme", () => {
    expect(STATE_LABELS).toEqual({
      built_in: "Built in",
      draft: "Draft",
      published: "Published",
      changed: "Published, with changes",
    });
  });

  it("words every state", () => {
    expect(statusText({ name: "saved" })).toBe("Theme saved.");
    expect(statusText({ name: "saved", stale: true })).toContain("may be out of date");
    expect(Object.keys(THEME_MESSAGES)).toHaveLength(9);
  });

  it("offers for assignment only what was built in or published", () => {
    const states = ["built_in", "draft", "published", "changed"] as const;
    const themes = states.map((state) => ({ theme_id: state, name: state, state }));
    expect(assignable(themes).map((theme) => theme.state)).toEqual([
      "built_in",
      "published",
      "changed",
    ]);
  });

  it("keeps the editor and the dialogs outside what is disabled while working", () => {
    const actions = html.slice(html.indexOf('<fieldset id="actions"'));
    const fieldset = actions.slice(0, actions.indexOf("</fieldset>"));
    expect(fieldset).toContain('id="uses"');
    expect(fieldset).not.toMatch(/id="editor"|<dialog|<textarea/);
    expect(html.indexOf('id="themes"')).toBeLessThan(html.indexOf('id="editor"'));
    expect(html.indexOf('id="editor"')).toBeLessThan(html.indexOf('id="uses"'));
  });

  it("takes the focus back after a save only when the user did not move to the editor", () => {
    const elements = new Map<string, { focus: ReturnType<typeof vi.fn> }>();
    const at = (id: string) => {
      const found = elements.get(id) ?? {
        focus: vi.fn(),
        dataset: {},
        // The wiring builds its columns as soon as the view exists.
        ownerDocument: { createElement: () => ({}), createElementNS: () => ({ setAttribute() {} }) },
        append() {},
        replaceChildren() {},
        contains: (node: unknown) => node === "a select",
      };
      elements.set(id, found);
      return found;
    };
    const root = { getElementById: at, body: "body", activeElement: "a textarea" };
    const view = createThemesView(root as unknown as Document);
    view.show({ name: "saved" }, true);
    expect(at("status").focus).not.toHaveBeenCalled();
    root.activeElement = "a select";
    view.show({ name: "saved" }, true);
    expect(at("status").focus).toHaveBeenCalledTimes(1);
  });

  it("parses no markup and sets no style from script", () => {
    const sources = ["views/themes.ts", "views/wiring.ts", "views/theme-editor.ts"];
    const files = ["views/theme-files.ts", "theme-upload.ts", "theme-editor-flow.ts"];
    const preview = ["theme-preview-flow.ts", "api/themes.ts"];
    for (const source of [...sources, ...files, ...preview, "themes.ts", "themes-flow.ts"]) {
      expect(read(`../src/${source}`)).not.toMatch(/innerHTML|insertAdjacentHTML|\.style\b/);
    }
  });
});
