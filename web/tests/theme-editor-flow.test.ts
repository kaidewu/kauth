import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PublishResult, ThemesApi } from "../src/api/themes";
import { createThemeEditorFlow, MAX_THEME_FILE, SAVE_DELAY_MS } from "../src/theme-editor-flow";
import type { ApiFailure, ApiResult } from "../src/types/api";
import type {
  SavedThemeResponse,
  ThemeDetailResponse,
  ThemeDraftResponse,
  ThemeOverviewResponse,
} from "../src/types/theme";

const ok = <T>(value: T) => ({ ok: true as const, value });
const failed = (error: ApiFailure) => ({ ok: false as const, error });
const done = ok(undefined);
const saved = (version: string) => ok<SavedThemeResponse>({ version, state: "draft" });
const detail = (change: Partial<ThemeDetailResponse> = {}) =>
  ok<ThemeDetailResponse>({
    theme_id: "t",
    name: "test-theme",
    state: "draft",
    version: "v1",
    files: [],
    login_html: "html",
    theme_css: "css",
    scene_js: "",
    settings: unset(),
    ...change,
  });

const unset = (): ThemeDetailResponse["settings"] => {
  const pair = () => ({ light: null, dark: null });
  return {
    name: null,
    bg: pair(),
    ink: pair(),
    accent: pair(),
    accent_ink: pair(),
    field: pair(),
    radius: null,
  };
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
}

async function setup(first = detail()) {
  const api = {
    list: vi.fn<ThemesApi["list"]>(),
    create: vi.fn<ThemesApi["create"]>(async () =>
      ok<ThemeDraftResponse>({ theme_id: "u", version: "u1" }),
    ),
    read: vi.fn<ThemesApi["read"]>(async () => first),
    save: vi.fn<ThemesApi["save"]>(async () => saved("v2")),
    publish: vi.fn<ThemesApi["publish"]>(async () => done),
    discard: vi.fn<ThemesApi["discard"]>(async () => done),
    rename: vi.fn<ThemesApi["rename"]>(async () => done),
    destroy: vi.fn<ThemesApi["destroy"]>(async () => done),
    remove: vi.fn<ThemesApi["remove"]>(async () => saved("v3")),
  };
  const view = {
    showTheme: vi.fn(),
    setText: vi.fn(),
    showSave: vi.fn(),
    showFaults: vi.fn(),
    showFiles: vi.fn(),
    showProgress: vi.fn(),
    showPreview: vi.fn(),
  };
  const navigate = vi.fn();
  const themesChanged = vi.fn();
  const flow = createThemeEditorFlow({
    api: api as unknown as ThemesApi,
    view,
    navigate,
    themesChanged,
  });
  await flow.open("t");
  const line = () => view.showSave.mock.lastCall![0];
  return { api, view, navigate, themesChanged, flow, line };
}

const pause = () => vi.advanceTimersByTimeAsync(SAVE_DELAY_MS);

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

/** A change that the server has not taken yet because someone else wrote first. */
async function conflicted() {
  const context = await setup();
  context.api.save.mockResolvedValueOnce(failed("theme_changed"));
  context.flow.edit("theme.css", "mine");
  await pause();
  context.api.read.mockResolvedValue(
    detail({ version: "v7", theme_css: "theirs", login_html: "their html" }),
  );
  return context;
}

describe("the preview", () => {
  it("is told the version after each operation, a refused file of a save too", async () => {
    const { api, view, flow } = await setup();
    const shown = () => view.showPreview.mock.lastCall![0];
    expect(shown()).toEqual({ themeId: "t", version: "v1" });
    api.save.mockResolvedValueOnce(saved("v2")).mockResolvedValueOnce(failed("file_too_large"));
    flow.edit("login.html", "a");
    flow.edit("theme.css", "b");
    await pause();
    expect(shown()).toEqual({ themeId: "t", version: "v2" });
  });

  it("is told of a removed file, a discard and a close", async () => {
    const { api, view, flow } = await setup(detail({ files: [{ name: "a.png", size: 3 }] }));
    const shown = () => view.showPreview.mock.lastCall![0];
    await flow.removeFile("a.png");
    expect(shown()).toEqual({ themeId: "t", version: "v3" });
    api.read.mockResolvedValue(detail({ version: "v9", state: "published" }));
    await flow.discard();
    expect(shown()).toEqual({ themeId: "t", version: "v9" });
    flow.abandon();
    expect(shown()).toBeUndefined();
  });
});

describe("conflict and deletion", () => {
  it("keeps the text and stops saving on a conflict", async () => {
    const { api, flow, line } = await conflicted();
    flow.edit("theme.css", "mine, more");
    await pause();
    expect(api.save).toHaveBeenCalledTimes(1);
    expect(line()).toEqual({ name: "conflict" });
    expect(flow.unsaved()).toBe(true);
    expect(await flow.publish()).toBe("unsaved");
    expect(await flow.open("u")).toBe("unsaved");
    expect(api.publish).not.toHaveBeenCalled();
  });

  it("saves mine over it and reloads the files not changed here", async () => {
    const { api, flow, view, line } = await conflicted();
    view.setText.mockClear();
    expect(await flow.saveMine()).toBe("done");
    expect(view.setText.mock.calls).toEqual([["login.html", "their html"]]);
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v7", "mine");
    expect(line()).toEqual({ name: "saved" });
  });

  it("returns to the conflict when another write lands between those saves", async () => {
    const { api, flow, line } = await conflicted();
    api.save.mockResolvedValueOnce(failed("theme_changed"));
    expect(await flow.saveMine()).toBe("unsaved");
    expect(line()).toEqual({ name: "conflict" });
  });

  it("stays in the conflict when the saved one cannot be read", async () => {
    const { api, flow, line } = await conflicted();
    api.read.mockResolvedValueOnce(failed("unavailable"));
    expect(await flow.saveMine()).toBe("unavailable");
    expect(line()).toEqual({ name: "conflict" });
    expect(await flow.saveMine()).toBe("done");
  });

  it("loads the saved one over what was changed here", async () => {
    const { flow, view, line } = await conflicted();
    await flow.loadSaved();
    expect(view.setText).toHaveBeenCalledWith("theme.css", "theirs");
    expect(line()).toEqual({ name: "saved" });
    expect(flow.unsaved()).toBe(false);
  });

  it.each(["save", "saveMine", "lost answer"])(
    "keeps the text of a theme deleted elsewhere, found on %s",
    async (where) => {
      const context = where === "saveMine" ? await conflicted() : await setup();
      const { api, flow, view, line } = context;
      api.read.mockResolvedValue(failed("not_found"));
      if (where === "saveMine") await flow.saveMine();
      else {
        api.save.mockResolvedValueOnce(failed(where === "save" ? "not_found" : "no_answer"));
        flow.edit("theme.css", "mine");
        await pause();
      }
      view.setText.mockClear();
      flow.edit("theme.css", "mine, more");
      await pause();
      expect(line()).toEqual({ name: "deleted" });
      expect(flow.unsaved()).toBe(true);
      expect(view.setText).not.toHaveBeenCalled();
      expect(view.showTheme).not.toHaveBeenLastCalledWith();
      flow.abandon();
      expect(flow.unsaved()).toBe(false);
    },
  );

  it("keeps unsaved text when the session ends, and leaves when there is none", async () => {
    const { api, flow, navigate, line } = await setup();
    api.save.mockResolvedValueOnce(failed("unauthenticated"));
    flow.edit("theme.css", "mine");
    await pause();
    flow.hidden();
    expect(line()).toEqual({ name: "session_ended" });
    expect(flow.unsaved()).toBe(true);
    expect(navigate).not.toHaveBeenCalled();

    const clean = await setup();
    clean.api.read.mockResolvedValue(failed("forbidden"));
    await clean.flow.open("u");
    expect(clean.navigate).toHaveBeenCalledWith("/");
    expect(clean.view.showTheme).toHaveBeenLastCalledWith();
  });
});

describe("publish, discard and leaving", () => {
  it("saves first, and keeps the address as the base of what follows", async () => {
    const { api, flow, view, themesChanged } = await setup();
    flow.edit("theme.css", "a");
    expect(await flow.publish()).toBe("done");
    expect(api.publish).toHaveBeenCalledWith("t", "v2");
    expect(view.showTheme).toHaveBeenLastCalledWith(
      expect.objectContaining({ state: "published" }),
    );
    expect(themesChanged).toHaveBeenCalled();
    flow.edit("theme.css", "ab");
    await pause();
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v2", "ab");
  });

  it("saves what is typed during a publication afterwards", async () => {
    const { api, flow, line } = await setup();
    const publication = deferred<PublishResult>();
    api.publish.mockReturnValueOnce(publication.promise);
    const outcome = flow.publish();
    await vi.advanceTimersByTimeAsync(0);
    flow.edit("theme.css", "late");
    await pause();
    expect(api.save).not.toHaveBeenCalled();
    publication.resolve(done);
    await outcome;
    await vi.advanceTimersByTimeAsync(0);
    expect(api.save).toHaveBeenCalledWith("t", "theme.css", "v1", "late");
    expect(line()).toEqual({ name: "saved" });
  });

  it("does not publish what could not be saved, and answers the faults", async () => {
    const { api, flow, view } = await setup();
    api.save.mockResolvedValueOnce(failed("unavailable"));
    flow.edit("theme.css", "a");
    expect(await flow.publish()).toBe("unsaved");
    expect(api.publish).not.toHaveBeenCalled();
    const faults = [
      { file: "theme.css" as const, line: 1, fault: "import" as const, detail: null },
    ];
    api.publish.mockResolvedValueOnce({ ok: false, error: "theme_faulty", faults });
    expect(await flow.publish()).toBe("theme_faulty");
    expect(view.showFaults).toHaveBeenLastCalledWith(faults);
  });

  it("discards after the save in flight, with its version, and saves no more", async () => {
    const { api, flow, view, line } = await setup(detail({ state: "changed" }));
    const first = deferred<ApiResult<SavedThemeResponse>>();
    api.save.mockReturnValueOnce(first.promise);
    flow.edit("theme.css", "a");
    await pause();
    flow.edit("login.html", "not yet sent");
    api.read.mockResolvedValue(detail({ state: "published", version: "p1" }));
    const outcome = flow.discard();
    expect(api.discard).not.toHaveBeenCalled();
    view.setText.mockClear();
    first.resolve(saved("v2"));
    expect(await outcome).toBe("done");
    await pause();
    expect(api.discard).toHaveBeenCalledWith("t", "v2");
    expect(api.save).toHaveBeenCalledTimes(1);
    expect(view.setText.mock.calls).toEqual([
      ["login.html", "html"],
      ["theme.css", "css"],
    ]);
    expect(line()).toEqual({ name: "saved" });
    flow.edit("theme.css", "again");
    await pause();
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "p1", "again");
  });

  it.each(["answered", "lost"])("closes a theme that a discard removed, %s", async (answer) => {
    const { api, flow, view } = await setup();
    if (answer === "lost") api.discard.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValue(failed("not_found"));
    flow.edit("theme.css", "a");
    expect(await flow.discard()).toBe("done");
    await pause();
    expect(api.save).not.toHaveBeenCalled();
    expect(view.showTheme).toHaveBeenLastCalledWith();
    expect(flow.unsaved()).toBe(false);
  });

  it("counts a confirmed discard as done when the theme cannot be read", async () => {
    const { api, flow, view, themesChanged } = await setup();
    api.read.mockResolvedValue(failed("unavailable"));
    expect(await flow.discard()).toBe("done");
    expect(themesChanged).toHaveBeenCalled();
    expect(view.showTheme).toHaveBeenLastCalledWith();
  });

  it("keeps the text of a discard that did not happen, and does not send it again", async () => {
    const { api, flow } = await setup();
    api.discard.mockResolvedValueOnce(failed("no_answer"));
    flow.edit("theme.css", "a");
    expect(await flow.discard()).toBe("no_answer");
    expect(api.discard).toHaveBeenCalledTimes(1);
    await pause();
    expect(api.save).toHaveBeenCalledWith("t", "theme.css", "v1", "a");
  });

  it("saves before it changes theme, and keeps what is typed meanwhile", async () => {
    const { api, flow } = await setup();
    const other = deferred<ReturnType<typeof detail>>();
    api.read.mockReturnValueOnce(other.promise);
    const opened = flow.open("u");
    await vi.advanceTimersByTimeAsync(0);
    flow.edit("theme.css", "while reading");
    other.resolve(detail({ theme_id: "u" }));
    expect(await opened).toBe("done");
    expect(api.save).toHaveBeenCalledWith("t", "theme.css", "v1", "while reading");
  });

  it("never reads over unsaved text, and reads again a clean page that returns", async () => {
    const { api, flow, view } = await setup();
    flow.edit("theme.css", "a");
    flow.hidden();
    await flow.restored(true);
    await flow.open("t");
    expect(api.read).toHaveBeenCalledTimes(1);
    await pause();
    flow.hidden();
    expect(view.showTheme).toHaveBeenLastCalledWith();
    await flow.restored(true);
    expect(api.read).toHaveBeenCalledTimes(2);
  });
});

describe("the values of theme.json", () => {
  const radius = (value: number) => `{"tokens":{"radius":${value}}}`;
  const held = (value: number) => ({ ...unset(), radius: value });

  it("are saved as a text, and a lost answer that landed is not sent again", async () => {
    const { api, flow, line } = await setup();
    api.save.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValue(
      detail({ version: "v5", settings: held(6), files: [{ name: "theme.json", size: 23 }] }),
    );
    flow.edit("theme.json", radius(6));
    await pause();
    expect(api.save).toHaveBeenCalledExactlyOnceWith("t", "theme.json", "v1", radius(6));
    expect(line()).toEqual({ name: "saved" });
  });

  it("are saved over what someone else wrote, and theirs are shown when not changed", async () => {
    const { api, flow, view, line } = await setup();
    api.save.mockResolvedValueOnce(failed("theme_changed"));
    flow.edit("theme.css", "mine");
    await pause();
    expect(line()).toEqual({ name: "conflict" });
    api.read.mockResolvedValue(detail({ version: "v7", settings: held(9) }));
    await flow.saveMine();
    expect(view.setText).toHaveBeenCalledWith("theme.json", radius(9));
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v7", "mine");
  });

  it("are left out of the files that can be added", async () => {
    const { flow } = await setup();
    const { result } = await flow.addFiles([new File(["{}"], "theme.json")]);
    expect(result!.failed).toEqual([{ name: "theme.json", reason: "code_file" }]);
  });
});

describe("lost answers", () => {
  async function lost(after: Partial<ThemeDetailResponse>) {
    const context = await setup();
    context.api.save.mockResolvedValueOnce(failed("no_answer"));
    context.api.read.mockResolvedValue(detail(after));
    context.flow.edit("theme.css", "mine");
    await pause();
    return context;
  }

  it("takes the version of a save that landed", async () => {
    const { api, line, flow } = await lost({ version: "v5", theme_css: "mine" });
    expect(api.save).toHaveBeenCalledTimes(1);
    expect(line()).toEqual({ name: "saved" });
    flow.edit("theme.css", "next");
    await pause();
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v5", "next");
  });

  it("sends again a save that did not land", async () => {
    const { api, line } = await lost({});
    expect(api.save).toHaveBeenCalledTimes(2);
    expect(line()).toEqual({ name: "saved" });
  });

  it("does not hide another writer behind a save that landed", async () => {
    const { line } = await lost({ version: "v5", theme_css: "mine", login_html: "theirs" });
    expect(line()).toEqual({ name: "conflict" });
  });

  it("looks again when the second send finds the first one arrived late", async () => {
    const { api, flow, line } = await setup();
    api.save
      .mockResolvedValueOnce(failed("no_answer"))
      .mockResolvedValueOnce(failed("theme_changed"));
    api.read
      .mockResolvedValueOnce(detail())
      .mockResolvedValueOnce(detail({ version: "v5", theme_css: "mine" }));
    flow.edit("theme.css", "mine");
    await pause();
    expect(line()).toEqual({ name: "saved" });
  });

  it("asks before the next save when it could not look", async () => {
    const { api, flow, line } = await setup();
    api.save.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValueOnce(failed("no_answer"));
    flow.edit("theme.css", "mine");
    await pause();
    expect(line()).toEqual({ name: "not_saved", error: "no_answer" });
    api.read.mockResolvedValue(detail({ version: "v5", theme_css: "mine" }));
    flow.edit("theme.css", "css");
    expect(flow.unsaved()).toBe(true);
    await pause();
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v5", "css");
  });

  it.each([
    ["published", "v1", "done"],
    ["draft", "v1", "no_answer"],
    ["changed", "v9", "theme_changed"],
  ] as const)("reads a lost publication as %s at %s", async (state, version, outcome) => {
    const { api, flow } = await setup();
    api.publish.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValue(detail({ state, version }));
    expect(await flow.publish()).toBe(outcome);
    expect(api.publish).toHaveBeenCalledTimes(1);
  });

  it("opens a theme whose creation lost its answer, and does not create it again", async () => {
    const { api, flow } = await setup();
    api.create.mockResolvedValueOnce(failed("no_answer"));
    const themes: ThemeOverviewResponse["themes"] = [
      { theme_id: "u", name: "ridge", state: "draft" },
    ];
    api.list.mockResolvedValue(ok({ themes, default_theme_id: "t", applications: [] }));
    api.read.mockResolvedValue(detail({ theme_id: "u", version: "u1" }));
    expect(await flow.create("  Ridge \n", "n", ["n"])).toBe("done");
    expect(api.create).toHaveBeenCalledTimes(1);
    expect(api.read).toHaveBeenLastCalledWith("u");
  });

  it("does not open a draft that already had the name", async () => {
    const { api, flow } = await setup();
    api.create.mockResolvedValueOnce(failed("no_answer"));
    const themes: ThemeOverviewResponse["themes"] = [
      { theme_id: "u", name: "ridge", state: "draft" },
    ];
    api.list.mockResolvedValue(ok({ themes, default_theme_id: "t", applications: [] }));
    expect(await flow.create("ridge", "n", ["u"])).toBe("no_answer");
    expect(api.read).toHaveBeenCalledTimes(1);
  });

  it("does not take a publication by someone else for its own lost discard", async () => {
    const { api, flow } = await setup();
    api.discard.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValue(detail({ state: "published" }));
    expect(await flow.discard()).toBe("no_answer");
  });
});

describe("saving", () => {
  it("saves once for each pause, each time over the previous answer", async () => {
    const { api, flow, line } = await setup();
    flow.edit("theme.css", "a");
    await vi.advanceTimersByTimeAsync(SAVE_DELAY_MS - 1);
    flow.edit("theme.css", "ab");
    await vi.advanceTimersByTimeAsync(SAVE_DELAY_MS - 1);
    expect(api.save).not.toHaveBeenCalled();
    expect(line()).toEqual({ name: "unsaved" });
    await pause();
    api.save.mockResolvedValueOnce(saved("v3"));
    flow.edit("login.html", "new");
    await pause();
    expect(api.save.mock.calls).toEqual([
      ["t", "theme.css", "v1", "ab"],
      ["t", "login.html", "v2", "new"],
    ]);
    expect(line()).toEqual({ name: "saved" });
    expect(flow.unsaved()).toBe(false);
  });

  it("saves nothing for a text typed and reverted, or stored with CRLF", async () => {
    const { api, flow, view } = await setup(detail({ theme_css: "a\r\nb\rc" }));
    expect(view.setText).toHaveBeenCalledWith("theme.css", "a\nb\nc");
    flow.edit("theme.css", "x");
    flow.edit("theme.css", "a\nb\nc");
    await pause();
    expect(api.save).not.toHaveBeenCalled();
    expect(flow.unsaved()).toBe(false);
  });

  it("keeps one request at a time and does not say saved while one is in flight", async () => {
    const { api, flow, line } = await setup();
    const first = deferred<ApiResult<SavedThemeResponse>>();
    api.save.mockReturnValueOnce(first.promise);
    flow.edit("theme.css", "a");
    await pause();
    flow.edit("theme.css", "css");
    expect(line()).toEqual({ name: "saving" });
    flow.edit("theme.css", "ab");
    await pause();
    expect(api.save).toHaveBeenCalledTimes(1);
    first.resolve(saved("v2"));
    await vi.advanceTimersByTimeAsync(0);
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v2", "ab");
    expect(line()).toEqual({ name: "saved" });
  });

  it("saves a text typed back while the other one was on its way", async () => {
    const { api, flow } = await setup();
    const first = deferred<ApiResult<SavedThemeResponse>>();
    api.save.mockReturnValueOnce(first.promise);
    flow.edit("theme.css", "a");
    await pause();
    flow.edit("theme.css", "css");
    expect(flow.unsaved()).toBe(true);
    flow.hidden();
    first.resolve(saved("v2"));
    await pause();
    expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v2", "css");
    expect(flow.unsaved()).toBe(false);
  });

  it("does not send a file over 1 MB, and still saves the others", async () => {
    const { api, flow, line } = await setup();
    flow.edit("login.html", "é".repeat(MAX_THEME_FILE / 2 + 1));
    flow.edit("theme.css", "a");
    await pause();
    expect(api.save.mock.calls).toEqual([["t", "theme.css", "v1", "a"]]);
    expect(line()).toEqual({ name: "not_saved", error: "file_too_large" });
    expect(flow.unsaved()).toBe(true);
  });

  it.each(["internal", "unavailable", "theme_too_large", "theme_too_many_files"] as const)(
    "keeps the text after %s, without a loop, and retries with the next change",
    async (error) => {
      const { api, flow, line } = await setup();
      api.save.mockResolvedValueOnce(failed(error));
      flow.edit("theme.css", "a");
      await pause();
      await pause();
      expect(api.save).toHaveBeenCalledTimes(1);
      expect(line()).toEqual({ name: "not_saved", error });
      expect(flow.unsaved()).toBe(true);
      flow.edit("theme.css", "ab");
      await pause();
      expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v1", "ab");
      expect(line()).toEqual({ name: "saved" });
    },
  );

  it("ignores typing in a built-in theme", async () => {
    const { api, flow } = await setup(detail({ state: "built_in" }));
    flow.edit("theme.css", "a");
    await pause();
    expect(api.save).not.toHaveBeenCalled();
    expect(flow.unsaved()).toBe(false);
  });
});

describe("renaming", () => {
  const shownName = (view: Awaited<ReturnType<typeof setup>>["view"]) =>
    (view.showTheme.mock.lastCall![0] as { name: string }).name;

  it("shows the name as the server keeps it, and leaves unsaved text alone", async () => {
    const { api, view, themesChanged, flow } = await setup();
    flow.edit("theme.css", "mine");
    expect(await flow.rename("  Test-Other ")).toBe("done");
    expect(api.rename).toHaveBeenCalledWith("t", "  Test-Other ");
    expect(shownName(view)).toBe("test-other");
    expect(themesChanged).toHaveBeenCalled();
    expect(api.save).not.toHaveBeenCalled();
    await pause();
    expect(api.save).toHaveBeenCalledWith("t", "theme.css", "v1", "mine");
  });

  it("does not clear a conflict", async () => {
    const { flow, line } = await conflicted();
    expect(await flow.rename("test-other")).toBe("done");
    expect(line()).toEqual({ name: "conflict" });
  });

  it.each([
    ["test-other", "done"],
    ["test-theme", "no_answer"],
    ["test-third", "no_answer"],
  ] as const)("without an answer, reads %s as %s", async (name, outcome) => {
    const { api, view, flow } = await setup();
    api.rename.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValueOnce(detail({ name, version: "v9", theme_css: "theirs" }));
    expect(await flow.rename("test-other")).toBe(outcome);
    expect(shownName(view)).toBe(name);
    // The newer version of someone else is not adopted.
    flow.edit("theme.css", "mine");
    await pause();
    expect(api.save).toHaveBeenCalledWith("t", "theme.css", "v1", "mine");
  });

  it("returns a refusal", async () => {
    const { api, view, flow } = await setup();
    api.rename.mockResolvedValueOnce(failed("theme_name_taken"));
    expect(await flow.rename("test-other")).toBe("theme_name_taken");
    expect(shownName(view)).toBe("test-theme");
  });

  it("reads the name again before a dialog", async () => {
    const { api, view, flow } = await setup();
    api.read.mockResolvedValueOnce(detail({ name: "test-theirs" }));
    expect(await flow.refreshName()).toBe(true);
    expect(shownName(view)).toBe("test-theirs");
  });
});

describe("deleting a theme", () => {
  it("needs no base, in a conflict too", async () => {
    const { api, view, themesChanged, flow } = await conflicted();
    expect(await flow.destroy()).toBe("done");
    expect(api.destroy).toHaveBeenCalledWith("t");
    expect(view.showTheme).toHaveBeenLastCalledWith();
    expect(themesChanged).toHaveBeenCalled();
    expect(flow.unsaved()).toBe(false);
  });

  it("drops what is typed, after the save in flight", async () => {
    const { api, view, flow } = await setup();
    const answer = deferred<Awaited<ReturnType<ThemesApi["save"]>>>();
    api.save.mockReturnValueOnce(answer.promise);
    flow.edit("theme.css", "mine");
    await pause();
    const deleting = flow.destroy();
    flow.edit("theme.css", "mine, more");
    expect(api.destroy).not.toHaveBeenCalled();
    answer.resolve(saved("v2"));
    expect(await deleting).toBe("done");
    await pause();
    expect(api.save).toHaveBeenCalledTimes(1);
    expect(view.showTheme).toHaveBeenLastCalledWith();
  });

  it.each(["theme_in_use", "unavailable", "no_answer"] as const)(
    "keeps and saves the text, typed while waiting too, after %s",
    async (error) => {
      const { api, themesChanged, flow } = await setup();
      const answer = deferred<Awaited<ReturnType<ThemesApi["destroy"]>>>();
      api.destroy.mockReturnValueOnce(answer.promise);
      flow.edit("theme.css", "mine");
      const deleting = flow.destroy();
      await vi.advanceTimersByTimeAsync(0);
      flow.edit("theme.css", "mine, more");
      answer.resolve(failed(error));
      expect(await deleting).toBe(error);
      expect(themesChanged.mock.calls.length > 0).toBe(error === "theme_in_use");
      await pause();
      expect(api.save).toHaveBeenLastCalledWith("t", "theme.css", "v1", "mine, more");
    },
  );

  it("takes a theme that is gone as done, answered or read", async () => {
    const first = await setup();
    first.api.destroy.mockResolvedValueOnce(failed("not_found"));
    expect(await first.flow.destroy()).toBe("done");

    const second = await setup();
    second.api.destroy.mockResolvedValueOnce(failed("no_answer"));
    second.api.read.mockResolvedValueOnce(failed("not_found"));
    expect(await second.flow.destroy()).toBe("done");
    expect(second.view.showTheme).toHaveBeenLastCalledWith();
  });

  it.each(["destroy", "rename"] as const)(
    "sends %s once, and only after the upload in progress",
    async (action) => {
      const { api, flow } = await setup();
      const answer = deferred<Awaited<ReturnType<ThemesApi["save"]>>>();
      api.save.mockReturnValueOnce(answer.promise);
      const adding = flow.addFiles([file("a.png")]);
      const asked = action === "destroy" ? flow.destroy() : flow.rename("test-other");
      await vi.advanceTimersByTimeAsync(0);
      expect(api[action]).not.toHaveBeenCalled();
      answer.resolve(saved("v2"));
      await adding;
      expect(await asked).toBe("done");
      expect(api[action]).toHaveBeenCalledTimes(1);
    },
  );

  it("does not wait for a save that has no answer", async () => {
    const unconfirmed = async () => {
      const context = await setup();
      context.api.save.mockResolvedValueOnce(failed("no_answer"));
      context.api.read.mockResolvedValueOnce(failed("no_answer"));
      context.flow.edit("theme.css", "mine");
      await pause();
      return context;
    };
    const renaming = await unconfirmed();
    expect(await renaming.flow.rename("test-other")).toBe("done");
    expect(renaming.flow.unsaved()).toBe(true);
    const deleting = await unconfirmed();
    expect(await deleting.flow.destroy()).toBe("done");
    expect(deleting.flow.unsaved()).toBe(false);
  });

  it("never acts on the theme opened after it was asked", async () => {
    const { api, flow } = await setup();
    api.read.mockResolvedValue(detail({ theme_id: "u" }));
    const opening = flow.open("u");
    const deleting = flow.destroy();
    const renaming = flow.rename("test-other");
    await opening;
    expect(await deleting).toBe("ignored");
    expect(await renaming).toBe("ignored");
    expect(api.destroy).not.toHaveBeenCalled();
    expect(api.rename).not.toHaveBeenCalled();
  });
});

const file = (name: string) => new File(["abc"], name);

describe("uploading and removing files", () => {
  it("creates a draft with no theme open, and is unsaved while the files go", async () => {
    const { api, flow, view } = await setup();
    flow.abandon();
    const sending = deferred<ApiResult<SavedThemeResponse>>();
    api.save.mockReturnValueOnce(sending.promise);
    const created = vi.fn();
    const uploading = flow.upload("test-new", [file("a.png")], [], created);
    await vi.advanceTimersByTimeAsync(0);
    expect(api.create).toHaveBeenCalledWith({ name: "test-new" });
    expect(created).toHaveBeenCalledTimes(1);
    expect(flow.unsaved()).toBe(true);
    expect(view.showProgress).toHaveBeenCalledWith({ done: 0, total: 1, adding: false });
    sending.resolve(saved("u2"));
    expect(await uploading).toMatchObject({ outcome: "done", result: { failed: [] } });
    expect(flow.unsaved()).toBe(false);
    // The last call removes the progress line and the warning on leaving.
    expect(view.showProgress.mock.lastCall).toEqual([]);
  });

  it("creates while another theme has unsaved text, which is saved first", async () => {
    const { api, flow } = await setup();
    flow.edit("theme.css", "mine");
    const uploading = flow.upload("test-new", [file("a.png")], [], () => {});
    expect((await uploading).outcome).toBe("done");
    expect(api.save.mock.calls.map(([id, name]) => `${id}/${name}`)).toEqual([
      "t/theme.css",
      "u/a.png",
    ]);
  });

  it("stays in the dialog when the creation is refused", async () => {
    const { api, flow, line } = await setup();
    api.create.mockResolvedValueOnce(failed("theme_name_taken"));
    const created = vi.fn();
    // Saved on the way, and the line of the open theme must not stay at "Saving".
    flow.edit("theme.css", "mine");
    expect(await flow.upload("x", [file("a.png")], [], created)).toEqual({
      outcome: "theme_name_taken",
    });
    expect(created).not.toHaveBeenCalled();
    expect(api.save).toHaveBeenCalledTimes(1);
    expect(line()).toEqual({ name: "saved" });
    expect(flow.unsaved()).toBe(false);
  });

  it("leaves without a warning when the creation finds the session ended", async () => {
    const { api, flow, navigate } = await setup();
    api.create.mockResolvedValueOnce(failed("unauthenticated"));
    navigate.mockImplementation(() => expect(flow.unsaved()).toBe(false));
    await flow.upload("test-new", [file("a.png")], [], () => {});
    expect(navigate).toHaveBeenCalledWith("/");
  });

  it("is no longer unsaved when the session ends mid-upload and the page is left", async () => {
    const { api, flow, navigate } = await setup();
    api.save.mockResolvedValueOnce(failed("unauthenticated"));
    navigate.mockImplementation(() => expect(flow.unsaved()).toBe(false));
    const { result } = await flow.addFiles([file("a.png"), file("b.png")]);
    expect(result!.failed.map((each) => each.reason)).toEqual(["unauthenticated", "not_sent"]);
    expect(navigate).toHaveBeenCalledWith("/");
  });

  it("does not leave before the files have gone", async () => {
    const { api, flow } = await setup();
    const sending = deferred<ApiResult<SavedThemeResponse>>();
    api.save.mockReturnValueOnce(sending.promise);
    void flow.addFiles([file("a.png")]);
    let left = false;
    // What signing out waits for.
    const flushed = flow.flush().then(() => (left = true));
    await vi.advanceTimersByTimeAsync(0);
    expect(left).toBe(false);
    expect(flow.unsaved()).toBe(true);
    sending.resolve(saved("v2"));
    await flushed;
    expect(flow.unsaved()).toBe(false);
  });

  it("adds to the open theme, keeps code files out, and saves on the new version", async () => {
    const { api, flow, view } = await setup();
    const sending = deferred<ApiResult<SavedThemeResponse>>();
    api.save.mockReturnValueOnce(sending.promise);
    const adding = flow.addFiles([file("theme.css"), file("a.png")]);
    await vi.advanceTimersByTimeAsync(0);
    flow.edit("login.html", "typed meanwhile");
    view.setText.mockClear();
    sending.resolve(saved("v5"));
    const { result } = await adding;
    expect(result!.failed).toEqual([{ name: "theme.css", reason: "code_file" }]);
    expect(view.showFiles).toHaveBeenLastCalledWith([{ name: "a.png", size: 3 }]);
    expect(view.setText).not.toHaveBeenCalled();
    await pause();
    expect(api.save).toHaveBeenLastCalledWith("t", "login.html", "v5", "typed meanwhile");
  });

  it("shows a conflict that stopped the files", async () => {
    const { api, flow, line } = await setup();
    api.save.mockResolvedValueOnce(failed("theme_changed"));
    await flow.addFiles([file("a.png")]);
    expect(line()).toEqual({ name: "conflict" });
    expect(await flow.addFiles([file("a.png")])).toEqual({ outcome: "unsaved" });
  });

  const withLogo = detail({ files: [{ name: "a.png", size: 3 }] });

  it("removes a file on the version of the theme", async () => {
    const { api, flow, view } = await setup(withLogo);
    expect(await flow.removeFile("a.png")).toBe("done");
    expect(api.remove).toHaveBeenCalledWith("t", "a.png", "v1");
    expect(view.showFiles).toHaveBeenLastCalledWith([]);
  });

  it.each([
    ["gone", detail({ version: "v2" }), "done"],
    ["untouched", withLogo, "no_answer"],
    ["changed by someone else", detail({ version: "v9", theme_css: "theirs" }), "theme_changed"],
  ] as const)("reads after a removal with no answer: %s", async (_, after, outcome) => {
    const { api, flow } = await setup(withLogo);
    api.remove.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValueOnce(after);
    expect(await flow.removeFile("a.png")).toBe(outcome);
  });

  it("does not adopt a change of files after a save with no answer", async () => {
    const { api, flow, line } = await setup();
    api.save.mockResolvedValueOnce(failed("no_answer"));
    api.read.mockResolvedValueOnce(
      detail({ version: "v3", theme_css: "mine", files: [{ name: "x.png", size: 1 }] }),
    );
    flow.edit("theme.css", "mine");
    await pause();
    expect(line()).toEqual({ name: "conflict" });
  });
});
