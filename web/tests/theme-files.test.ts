import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it, vi } from "vitest";
import type { UploadOutcome } from "../src/theme-editor-flow";
import { createThemeEditorView, type EditorActions } from "../src/views/theme-editor";
import { failureText, proposedName, quotaText, sizeText } from "../src/views/theme-files";

const html = readFileSync(fileURLToPath(new URL("../themes.html", import.meta.url)), "utf8");

interface Fake {
  id: string;
  textContent: string;
  value: string;
  hidden: boolean;
  open: boolean;
  returnValue: string;
  files?: File[];
  dataset: Record<string, string>;
  children: (Fake | string)[];
  attributes: Record<string, string>;
  focus(): void;
  emit(type: string): void;
}

/** Elements that keep their children and know which one has the focus. */
function setup(answer: { upload?: UploadOutcome; addFiles?: UploadOutcome } = {}) {
  const focused: Fake[] = [];
  const fake = (id = ""): Fake => {
    const listeners: Record<string, ((event: unknown) => void)[]> = {};
    const node = {
      id,
      textContent: "",
      value: "",
      hidden: false,
      open: false,
      returnValue: "",
      dataset: {},
      children: [] as (Fake | string)[],
      attributes: {} as Record<string, string>,
      addEventListener: (type: string, listener: (event: unknown) => void) =>
        (listeners[type] ??= []).push(listener),
      emit(type: string) {
        for (const listener of [...(listeners[type] ?? [])]) listener({ preventDefault() {} });
      },
      setAttribute(name: string, value: string) {
        node.attributes[name] = value;
      },
      removeAttribute(name: string) {
        delete node.attributes[name];
      },
      append(...more: (Fake | string)[]) {
        node.children.push(...more);
      },
      replaceChildren(...more: (Fake | string)[]) {
        node.children = more;
      },
      showModal: () => (node.open = true),
      close: () => (node.open = false),
      focus: () => void focused.push(node),
    };
    return node;
  };
  const elements = new Map<string, Fake>();
  const at = (id: string) => {
    const found = elements.get(id) ?? fake(id);
    elements.set(id, found);
    return found;
  };
  const root = { getElementById: at, createElement: () => fake(), activeElement: null, body: {} };
  const page = { choose: vi.fn(), themeIds: () => ["r"], changed: vi.fn() };
  const view = createThemeEditorView(root as unknown as Document, page);
  const none: UploadOutcome = { outcome: "done", result: { version: "v", saved: [], failed: [] } };
  const actions = {
    upload: vi.fn(async (_n: string, _f: File[], _k: string[], created: () => void) => {
      const outcome = answer.upload ?? none;
      if (outcome.result) created();
      return outcome;
    }),
    addFiles: vi.fn(async () => answer.addFiles ?? none),
    removeFile: vi.fn(async () => "done" as const),
    open: vi.fn(),
    unsaved: vi.fn(() => false),
  };
  view.bind(actions as unknown as EditorActions);
  view.showTheme({ themeId: "t", name: "test-theme", state: "draft" });
  const settle = () => new Promise((resolve) => setTimeout(resolve));
  /** The `Remove` buttons on screen. */
  const removers = () =>
    at("file-list").children.map((row) => (row as Fake).children.at(-1) as Fake);
  const text = (node: Fake): string =>
    node.children.length
      ? node.children.map((each) => (typeof each === "string" ? each : text(each))).join("")
      : node.textContent;
  const names = () => ["a.png", "b.woff2", "c.svg"].map((name) => ({ name, size: 2048 }));
  return { at, view, actions, page, settle, removers, focused, text, names };
}

describe("files tab", () => {
  it("lists only fonts and images, and counts every file", () => {
    const { at, view, removers, text, names } = setup();
    view.showFiles([{ name: "login.html", size: 10 }, ...names()]);
    expect(at("files-count").textContent).toBe("4 of 20 files, 0.1 of 3 MB");
    expect(removers().map((each) => each.attributes["aria-label"])).toEqual([
      "Remove a.png",
      "Remove b.woff2",
      "Remove c.svg",
    ]);
    expect(text(at("file-list").children[1] as Fake)).toBe("b.woff2Font2 KBRemove");
    expect(at("no-files").hidden).toBe(true);
    view.showFiles([]);
    expect(at("no-files").hidden).toBe(false);
  });

  it("keeps the rows while only a code file changes", () => {
    const { at, view, names } = setup();
    view.showFiles(names());
    const rows = at("file-list").children;
    view.showFiles([...names(), { name: "theme.css", size: 9 }]);
    expect(at("file-list").children).toBe(rows);
  });

  it("shows a built-in theme without any way to change its files", () => {
    const { at, view, removers, names } = setup();
    view.showTheme({ themeId: "n", name: "nostromo", state: "built_in" });
    view.showFiles(names());
    expect(at("add-files").hidden).toBe(true);
    expect(removers().every((each) => each.textContent !== "Remove")).toBe(true);
    expect((at("panel-3") as unknown as HTMLElement).tabIndex).toBe(0);
  });

  it.each([
    [0, "Remove b.woff2"],
    [2, "Remove b.woff2"],
  ])("asks before removing row %i, and moves to a neighbour", async (index, next) => {
    const { at, view, actions, removers, focused, names, settle } = setup();
    view.showFiles(names());
    const name = names()[index].name;
    actions.removeFile.mockImplementation(async () => {
      view.showFiles(names().filter((file) => file.name !== name));
      return "done";
    });
    removers()[index].emit("click");
    expect(at("confirm-note").textContent).toBe(
      "Publishing stops if login.html or theme.css still names it.",
    );
    at("confirm-dialog").returnValue = "yes";
    at("confirm-dialog").emit("close");
    await settle();
    expect(actions.removeFile).toHaveBeenCalledWith(name);
    expect(at("theme-outcome").textContent).toBe(`Removed ${name}.`);
    expect(focused.at(-1)!.attributes["aria-label"]).toBe(next);
  });

  it("opens Files and focuses the row of a faulty SVG", () => {
    const { at, view, focused, names } = setup();
    view.showFiles(names());
    view.showFaults([{ file: "c.svg", line: 3, fault: "other_site", detail: null }]);
    ((at("fault-list").children[0] as Fake).children[0] as Fake).emit("click");
    expect(at("panel-3").hidden).toBe(false);
    expect(focused.at(-1)!.attributes["aria-label"]).toBe("Remove c.svg");
  });

  it("names each refused file and why, outside the editor, and focuses the list", async () => {
    const result = {
      version: "v",
      saved: [{ name: "a.png", size: 1 }],
      failed: [{ name: "photo.gif", reason: "file_type_refused" as const }],
    };
    const { at, focused, settle } = setup({ addFiles: { outcome: "done", result } });
    at("files-input").files = [new File([""], "photo.gif")];
    at("files-input").emit("change");
    await settle();
    expect(at("upload-report-title").textContent).toBe("1 of 2 files uploaded. These were not:");
    expect((at("upload-refused").children[0] as Fake).textContent).toBe(
      "photo.gif: only WOFF2, PNG, JPEG, WebP and SVG, with the extension in lower case.",
    );
    expect(focused.at(-1)).toBe(at("upload-report"));
    expect(html.indexOf('id="upload-report"')).toBeLessThan(html.indexOf('id="editor"'));
  });

  it("says the count only to the eye, and drops the line when the files are gone", () => {
    const { at, view, page, text } = setup();
    view.showProgress({ done: 1, total: 6, adding: false });
    expect(text(at("status"))).toBe("Uploading 2 of 6.");
    const counter = at("status").children[1] as Fake;
    expect(counter.attributes["aria-hidden"]).toBe("true");
    view.showProgress();
    expect(at("status").children).toEqual([]);
    expect(page.changed).toHaveBeenCalled();
  });
});

describe("upload dialog", () => {
  const settings = new File(['{"name":"harbor"}'], "theme.json");

  async function choose(context: ReturnType<typeof setup>, files: File[]) {
    context.at("upload-files").files = files;
    context.at("upload-files").emit("change");
    await context.settle();
  }

  it("proposes the name of theme.json unless one was typed", async () => {
    const context = setup();
    context.at("upload").emit("click");
    await choose(context, [settings]);
    expect(context.at("upload-name").value).toBe("harbor");
    context.at("upload-name").value = "mine";
    context.at("upload-name").emit("input");
    await choose(context, [settings]);
    expect(context.at("upload-name").value).toBe("mine");
  });

  it("closes once created, and says that all went in", async () => {
    const result = { version: "v", saved: [{ name: "a.png", size: 1 }], failed: [] };
    const context = setup({ upload: { outcome: "done", result } });
    context.at("upload").emit("click");
    context.at("upload-files").files = [new File(["a"], "a.png")];
    context.at("upload-form").emit("submit");
    await context.settle();
    expect(context.at("upload-dialog").open).toBe(false);
    expect(context.at("theme-outcome").textContent).toBe("Draft created with 1 file.");
    expect(context.focused.at(-1)).toBe(context.at("theme-title"));
  });

  it("opens a partial new draft and names what did not go in", async () => {
    const failed = [{ name: "x.gif", reason: "file_type_refused" as const }];
    const context = setup({ upload: { outcome: "done", result: { version: "v", saved: [], failed } } });
    context.at("upload-files").files = [new File(["a"], "x.gif")];
    context.at("upload-form").emit("submit");
    await context.settle();
    expect(context.at("upload-report").hidden).toBe(false);
    expect(context.focused.at(-1)).toBe(context.at("upload-report"));
  });

  it("closes a confirmation about a theme that is no longer in the editor", () => {
    const { at, view } = setup();
    at("discard").emit("click");
    expect(at("confirm-dialog").open).toBe(true);
    view.showTheme({ themeId: "u", name: "test-new", state: "draft" });
    expect(at("confirm-dialog").open).toBe(false);
  });

  it("says why a second creation does nothing", async () => {
    const context = setup({ upload: { outcome: "ignored" } });
    context.at("upload-files").files = [settings];
    context.at("upload-form").emit("submit");
    await context.settle();
    expect(context.at("upload-error").textContent).toBe("Wait for the current upload to finish.");
  });

  it("keeps the files chosen when the creation is refused", async () => {
    const context = setup({ upload: { outcome: "theme_name_taken" } });
    context.at("upload").emit("click");
    context.at("upload-files").files = [settings];
    context.at("upload-form").emit("submit");
    await context.settle();
    expect(context.at("upload-dialog").open).toBe(true);
    expect(context.at("upload-error").textContent).toBe("That name is taken.");
    expect(context.at("upload-files").files).toHaveLength(1);
    expect(context.at("upload-name").attributes["aria-invalid"]).toBe("true");
  });

  it("does not mark the name invalid for a failure that is not about it", async () => {
    const context = setup({ upload: { outcome: "unavailable" } });
    context.at("upload").emit("click");
    context.at("upload-files").files = [settings];
    context.at("upload-form").emit("submit");
    await context.settle();
    expect(context.at("upload-error").textContent).toBe("The service is unavailable.");
    expect(context.at("upload-name").attributes["aria-invalid"]).toBeUndefined();
  });

  it("says outside the editor that a created draft could not be opened", async () => {
    const result = { version: "v", saved: [{ name: "a.png", size: 1 }], failed: [] };
    const context = setup({ upload: { outcome: "no_answer", result } });
    context.at("upload-files").files = [new File(["a"], "a.png")];
    context.at("upload-form").emit("submit");
    await context.settle();
    expect(context.at("status").textContent).toBe(
      "Draft created with 1 file. It could not be opened.",
    );
  });
});

describe("file wording", () => {
  it("proposes only a text name from a readable theme.json", async () => {
    const of = (content: string) => proposedName([new File([content], "theme.json")]);
    expect(await of('{"name":"harbor"}')).toBe("harbor");
    for (const content of ['{"name":1}', "null", "{", "[]"]) {
      expect(await of(content)).toBeUndefined();
    }
  });

  it("words sizes and every reason", () => {
    expect([sizeText(12), sizeText(2048), sizeText(1024 * 1024)]).toEqual(["12 B", "2 KB", "1 MB"]);
    expect(quotaText([])).toBe("0 of 20 files, 0 of 3 MB");
    expect(failureText({ name: "a.css", reason: "code_file" })).toBe("a.css: change it in its tab.");
    expect(failureText({ name: "a", reason: "internal" })).toBe("a: something went wrong.");
  });
});
