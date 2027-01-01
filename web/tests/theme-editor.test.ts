import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import type { ActionOutcome, OpenTheme } from "../src/theme-editor-flow";
import {
  createThemeEditorView,
  faultText,
  lineRange,
  nextTab,
  outcomeText,
  saveActions,
  saveText,
  type EditorActions,
} from "../src/views/theme-editor";

const html = readFileSync(fileURLToPath(new URL("../themes.html", import.meta.url)), "utf8");

/** Just enough of the elements the editor touches. */
function fake() {
  const listeners: Record<string, ((event: unknown) => unknown)[]> = {};
  const node = {
    listeners,
    textContent: "",
    value: "",
    hidden: false,
    disabled: false,
    readOnly: false,
    returnValue: "",
    tabIndex: 0,
    dataset: {} as Record<string, string>,
    addEventListener: (type: string, listener: (event: unknown) => unknown) =>
      (listeners[type] ??= []).push(listener),
    emit(type: string, event: unknown = { preventDefault: () => {} }) {
      for (const listener of listeners[type]?.splice(0) ?? []) {
        (listeners[type] ??= []).push(listener);
        listener(event);
      }
    },
    open: false,
    setAttribute: vi.fn(),
    removeAttribute: vi.fn(),
    setSelectionRange: vi.fn(),
    select: vi.fn(),
    append: vi.fn(),
    replaceChildren: vi.fn(),
    showModal: vi.fn(),
    close: vi.fn(),
    focus: vi.fn(),
    scrollTop: 0,
    scrollLeft: 0,
  };
  return node;
}

function setup(outcomes: Partial<Record<keyof EditorActions, unknown>> = {}) {
  const elements = new Map<string, ReturnType<typeof fake>>();
  const at = (id: string) => {
    const found = elements.get(id) ?? fake();
    elements.set(id, found);
    return found;
  };
  const root = { getElementById: at, createElement: fake, activeElement: null, body: {} };
  const page = { choose: vi.fn(), themeIds: () => ["r"], changed: vi.fn() };
  const view = createThemeEditorView(root as unknown as Document, page);
  const answer = (name: keyof EditorActions, fallback: unknown) =>
    vi.fn(async () => outcomes[name] ?? fallback);
  const actions = {
    open: answer("open", "done"),
    edit: vi.fn(),
    publish: answer("publish", "done"),
    discard: answer("discard", "done"),
    create: answer("create", "done"),
    saveMine: answer("saveMine", "done"),
    loadSaved: answer("loadSaved", "done"),
    abandon: vi.fn(),
    flush: answer("flush", true),
    unsaved: vi.fn(() => outcomes.unsaved === true),
    rename: answer("rename", "done"),
    refreshName: answer("refreshName", true),
    destroy: answer("destroy", "done"),
  };
  view.bind(actions as unknown as EditorActions);
  const theme: OpenTheme = { themeId: "t", name: "test-copy", state: "changed" };
  const settle = () => new Promise((resolve) => setTimeout(resolve));
  /** Closes the open confirmation with `value`. */
  const reply = async (value: string) => {
    at("confirm-dialog").returnValue = value;
    at("confirm-dialog").emit("close");
    await settle();
  };
  return { at, root, view, actions, page, theme, settle, reply };
}

describe("editor page", () => {
  it("has Basics first of five tabs, three of them with a textarea that does not wrap", () => {
    expect(html.match(/role="tab"/g)).toHaveLength(5);
    expect(html.indexOf('id="tab-basics"')).toBeLessThan(html.indexOf('id="tab-0"'));
    expect(html.match(/<textarea [^>]*wrap="off" spellcheck="false"/g)).toHaveLength(3);
    expect(html.match(/<dialog /g)).toHaveLength(5);
  });

  it("shows a built-in theme read-only, with only the way to duplicate it", () => {
    const { at, view, theme } = setup();
    view.showTheme({ ...theme, state: "built_in" });
    expect(at("publish").hidden).toBe(true);
    expect(at("discard").hidden).toBe(true);
    expect(at("duplicate").hidden).toBe(false);
    expect(at("built-in-note").hidden).toBe(false);
    expect(at("code-0").readOnly).toBe(true);
  });

  it("keeps the chosen tab while the state of the theme changes", () => {
    const { at, view, theme } = setup();
    view.showTheme(theme);
    at("tab-1").emit("click");
    view.showTheme({ ...theme, state: "published" });
    expect(at("panel-1").hidden).toBe(false);
    expect(at("panel-0").hidden).toBe(true);
    view.showTheme({ ...theme, themeId: "other" });
    expect(at("panel-basics").hidden).toBe(false);
    expect(at("panel-1").hidden).toBe(true);
  });

  it("passes what is typed to the flow", () => {
    const { at, actions } = setup();
    at("code-1").value = "a{}";
    at("code-1").emit("input");
    expect(actions.edit).toHaveBeenCalledWith("theme.css", "a{}");
  });

  it.each([
    ["discard", "discard"],
    ["load-saved", "loadSaved"],
    ["close-theme", "abandon"],
  ] as const)("asks before %s", async (id, action) => {
    const { at, view, actions, theme, reply } = setup();
    view.showTheme(theme);
    at(id).emit("click");
    await reply("");
    expect(actions[action]).not.toHaveBeenCalled();
    at(id).emit("click");
    await reply("yes");
    expect(actions[action]).toHaveBeenCalledTimes(1);
  });

  const listed = (themeId: string | null) => ({
    themes: [],
    default_theme_id: "n",
    applications: [{ client_id: "c", name: "test-wiki", theme_id: themeId }],
  });

  it.each([
    ["built_in", true, true, true],
    ["draft", false, false, true],
    ["published", false, false, true],
    ["changed", false, false, false],
  ] as const)("offers what a %s theme allows", (state, rename, remove, discard) => {
    const { at, view, theme } = setup();
    view.showUses(listed(null));
    view.showTheme({ ...theme, state });
    expect(at("theme-rename").hidden).toBe(rename);
    expect(at("theme-delete").hidden).toBe(remove);
    expect(at("discard").hidden).toBe(discard);
    expect(at("theme-uses").hidden).toBe(true);
  });

  it("takes the delete away and says why, on a new list and on another theme", () => {
    const { at, view, theme } = setup();
    view.showTheme(theme);
    expect(at("theme-delete").hidden).toBe(true);
    expect(at("theme-uses").textContent).toContain("could not be read");
    view.showUses(listed(null));
    expect(at("theme-delete").hidden).toBe(false);
    view.showUses(listed("t"));
    expect(at("theme-delete").hidden).toBe(true);
    expect(at("theme-uses").textContent).toContain("test-wiki");
    view.showTheme({ ...theme, themeId: "other" });
    expect(at("theme-delete").hidden).toBe(false);
    expect(at("theme-uses").hidden).toBe(true);
  });

  it("keeps the focus when the delete that has it goes away", () => {
    const { at, root, view, theme } = setup();
    view.showUses(listed(null));
    view.showTheme(theme);
    root.activeElement = at("theme-delete") as never;
    view.showUses(listed("t"));
    expect(at("theme-title").focus).toHaveBeenCalled();
  });

  it("deletes only with the exact name, and says so", async () => {
    const { at, view, actions, theme, settle } = setup();
    view.showUses(listed(null));
    view.showTheme(theme);
    at("theme-delete").emit("click");
    await settle();
    expect(at("delete-dialog").showModal).toHaveBeenCalled();
    expect(at("delete-note").textContent).toContain("published version");
    for (const typed of ["Test-copy", "test-copy "]) {
      at("delete-typed").value = typed;
      at("delete-typed").emit("input");
      expect(at("delete-submit").disabled).toBe(true);
      // As Enter does.
      at("delete-form").emit("submit");
    }
    expect(actions.destroy).not.toHaveBeenCalled();
    at("delete-typed").value = "test-copy";
    at("delete-typed").emit("input");
    expect(at("delete-submit").disabled).toBe(false);
    at("delete-form").emit("submit");
    await settle();
    expect(actions.destroy).toHaveBeenCalledTimes(1);
    expect(at("status").textContent).toBe("Theme deleted.");
    expect(at("status").focus).toHaveBeenCalled();
  });

  it("says a refused delete in the line of the theme", async () => {
    const { at, view, theme, settle } = setup({ destroy: "theme_in_use" });
    view.showUses(listed(null));
    view.showTheme({ ...theme, state: "draft" });
    at("theme-delete").emit("click");
    await settle();
    expect(at("delete-note").textContent).not.toContain("published");
    at("delete-typed").value = "test-copy";
    at("delete-form").emit("submit");
    await settle();
    expect(at("theme-outcome").textContent).toBe(
      "Something uses this theme, so it was not deleted.",
    );
  });

  it("keeps a refused name in the rename dialog, and closes it for the same one", async () => {
    const { at, view, actions, theme, settle } = setup({ rename: "theme_name_taken" });
    view.showTheme(theme);
    at("theme-rename").emit("click");
    await settle();
    expect(at("rename-name").value).toBe("test-copy");
    at("rename-name").value = " TEST-copy ";
    at("rename-form").emit("submit");
    await settle();
    expect(actions.rename).not.toHaveBeenCalled();
    expect(at("rename-dialog").close).toHaveBeenCalledTimes(1);
    at("rename-dialog").open = true;
    at("rename-name").value = "test-other";
    at("rename-form").emit("submit");
    await settle();
    expect(at("rename-error").textContent).toBe("That name is taken.");
    expect(at("rename-name").setAttribute).toHaveBeenCalledWith("aria-invalid", "true");
    expect(at("rename-name").focus).toHaveBeenCalled();
    const [marked] = vi.mocked(at("rename-name").setAttribute).mock.invocationCallOrder;
    const [focused] = vi.mocked(at("rename-name").focus).mock.invocationCallOrder;
    expect(marked).toBeLessThan(focused);
    expect(at("rename-dialog").close).toHaveBeenCalledTimes(1);
  });

  it("announces a rename on the title, and sends it once", async () => {
    const { at, view, actions, theme, settle } = setup();
    view.showTheme(theme);
    at("rename-name").value = "test-other";
    at("rename-form").emit("submit");
    at("rename-form").emit("submit");
    await settle();
    expect(actions.rename).toHaveBeenCalledTimes(1);
    expect(at("theme-outcome").textContent).toBe("Renamed.");
    expect(at("theme-title").focus).toHaveBeenCalled();
  });

  it("keeps the duplicate dialog open with the refusal inside", async () => {
    const { at, view, actions, theme, settle } = setup({ create: "theme_name_taken" });
    view.showTheme(theme);
    at("duplicate-dialog").open = true;
    at("duplicate-name").value = "test-copy";
    at("duplicate-form").emit("submit");
    await settle();
    expect(at("duplicate-name").focus).toHaveBeenCalled();
    expect(at("duplicate-name").setAttribute).toHaveBeenCalledWith("aria-invalid", "true");
    expect(actions.create).toHaveBeenCalledWith("test-copy", "t", ["r"]);
    expect(at("duplicate-error").textContent).toBe("That name is taken.");
    expect(at("duplicate-dialog").close).not.toHaveBeenCalled();
    expect(at("duplicate-submit").disabled).toBe(false);
  });

  it("offers to leave a theme that cannot be saved before opening another", async () => {
    const { view, actions, settle, reply } = setup({ open: "unsaved" });
    void view.open("other");
    await settle();
    await reply("yes");
    expect(actions.abandon).toHaveBeenCalledTimes(1);
    expect(actions.open).toHaveBeenCalledTimes(2);
  });

  it("stays signed in when unsaved text is not given up", async () => {
    const { view, actions, settle, reply } = setup({ unsaved: true, flush: false });
    const leaving = view.leaving();
    await settle();
    await reply("");
    expect(await leaving).toBe(false);
    expect(actions.abandon).not.toHaveBeenCalled();
  });

  it("announces only failures of saving", () => {
    const { at, view, page } = setup();
    view.showSave({ name: "saving" });
    expect(at("save-failure").textContent).toBe("");
    view.showSave({ name: "conflict" });
    expect(at("save-failure").textContent).toContain("Someone else");
    expect(at("save-mine").hidden).toBe(false);
    expect(page.changed).toHaveBeenCalled();
  });

  it("says a failed first open outside the closed editor, until the next one", async () => {
    const { at, view } = setup({ open: "no_answer" });
    await view.open("t");
    expect(at("status").textContent).toContain("could not be read");
    expect(at("status").dataset.state).toBe("failed");
    expect(at("theme-title").focus).not.toHaveBeenCalled();
    const next = view.open("t");
    expect(at("status").textContent).toBe("");
    await next;
  });

  it("moves to the editor once a theme is open", async () => {
    const { at, view } = setup();
    await view.open("t");
    expect(at("theme-title").focus).toHaveBeenCalled();
  });

  it("says a refusal that comes after the duplicate dialog was closed", async () => {
    const { at, view, theme, settle } = setup({ create: "theme_name_taken" });
    view.showTheme(theme);
    at("duplicate-form").emit("submit");
    await settle();
    expect(at("theme-outcome").textContent).toBe("That name is taken.");
    expect(at("duplicate-error").textContent).toBe("");
  });

  it("keeps a save failure through the next try, and announces the recovery once", () => {
    const { at, view, theme } = setup();
    view.showTheme(theme);
    view.showSave({ name: "saved" });
    expect(at("save-recovery").textContent).toBe("");
    view.showSave({ name: "not_saved", error: "unavailable" });
    view.showSave({ name: "saving" });
    expect(at("save-failure").textContent).toContain("unavailable");
    view.showSave({ name: "saved" });
    expect(at("save-failure").textContent).toBe("");
    expect(at("save-recovery").textContent).toBe("All changes saved");
    view.showSave({ name: "conflict" });
    expect(at("save-recovery").textContent).toBe("");
    view.showTheme({ ...theme, themeId: "other" });
    view.showSave({ name: "saved" });
    expect(at("save-recovery").textContent).toBe("");
  });

  it("clears the failure for a retry that was asked for", async () => {
    const { at, view, theme, settle } = setup();
    view.showTheme(theme);
    view.showSave({ name: "not_saved", error: "unavailable" });
    at("try-again").emit("click");
    expect(at("save-failure").textContent).toBe("");
    await settle();
  });

  it("says that the theme was closed without saving", async () => {
    const { at, view, actions, theme, reply } = setup();
    view.showTheme(theme);
    actions.abandon.mockImplementation(() => view.showTheme());
    at("close-theme").emit("click");
    await reply("yes");
    expect(at("status").textContent).toBe("Closed without saving.");
    expect(at("status").focus).toHaveBeenCalled();
    await view.open("t");
    expect(at("status").textContent).toBe("");
  });

  it("leaves an arrow with a modifier to the browser", () => {
    const { at } = setup();
    const preventDefault = vi.fn();
    at("tab-0").emit("keydown", { key: "ArrowLeft", altKey: true, preventDefault });
    at("tab-0").emit("keydown", { key: "ArrowRight", metaKey: true, preventDefault });
    expect(preventDefault).not.toHaveBeenCalled();
  });

  it("lists each fault as a button that selects its line, and takes the focus", () => {
    const { at, view } = setup();
    at("code-1").value = "a\nb\nc";
    vi.stubGlobal("getComputedStyle", () => ({ lineHeight: "20px" }));
    const made: ReturnType<typeof fake>[] = [];
    const list = at("fault-list");
    list.replaceChildren.mockImplementation((...items) => {
      for (const item of items) made.push(item.append.mock.calls[0][0]);
    });
    view.showFaults([{ file: "theme.css", line: 2, fault: "import", detail: null }]);
    expect(at("faults").focus).toHaveBeenCalled();
    expect(made[0].textContent).toBe("theme.css, line 2: uses @import.");
    made[0].emit("click");
    expect(at("panel-1").hidden).toBe(false);
    expect(at("code-1").setSelectionRange).toHaveBeenCalledWith(2, 3);
    vi.unstubAllGlobals();
  });
});

describe("editor wording", () => {
  it("words the save line, and offers a way out of each stop", () => {
    expect(saveText({ name: "saved" })).toBe("All changes saved");
    expect(saveText({ name: "not_saved", error: "file_too_large" })).toContain("larger than 1 MB");
    expect(saveActions({ name: "conflict" })).toMatchObject({ saveMine: true, loadSaved: true });
    expect(saveActions({ name: "deleted" })).toMatchObject({ close: true });
    expect(saveActions({ name: "not_saved", error: "no_answer" }).tryAgain).toBe(true);
    expect(saveActions({ name: "not_saved", error: "theme_too_large" }).tryAgain).toBe(false);
    for (const error of ["theme_too_many_files", "file_content_refused"] as const) {
      expect(saveActions({ name: "not_saved", error })).toMatchObject({ tryAgain: false, loadSaved: true });
    }
  });

  it("names the file, the line and the fault", () => {
    const fault = { file: "theme.css", line: 12, fault: "missing_file", detail: "photo.png" };
    expect(faultText(fault as never)).toBe(
      "theme.css, line 12: names photo.png, which the theme does not have.",
    );
  });

  it("is silent where the page already says it", () => {
    for (const outcome of ["done", "ignored", "theme_faulty"] as ActionOutcome[]) {
      expect(outcomeText(outcome)).toBe("");
    }
    expect(outcomeText("theme_name_taken")).toBe("That name is taken.");
    expect(outcomeText("internal")).not.toBe("");
  });

  it("moves between the tabs with the arrows, Home and End", () => {
    expect(["ArrowRight", "ArrowLeft", "Home", "End", "Tab"].map((k) => nextTab(k, 0, 3))).toEqual([
      1, 2, 0, 2, undefined,
    ]);
  });

  it("finds a line, and takes the last one for a line past the end", () => {
    expect(lineRange("ab\ncd\n\ne", 2)).toEqual({ start: 3, end: 5, row: 1 });
    expect(lineRange("ab\ncd", 9)).toEqual({ start: 3, end: 5, row: 1 });
    expect(lineRange("ab", 0)).toEqual({ start: 0, end: 2, row: 0 });
  });
});
