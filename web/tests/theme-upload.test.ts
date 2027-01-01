import { describe, expect, it, vi } from "vitest";
import type { ThemesApi } from "../src/api/themes";
import { readSettings, settingsText, uploadFiles, type UploadTarget } from "../src/theme-upload";
import type { ApiFailure, ApiResult } from "../src/types/api";
import type { SavedThemeResponse, ThemeDetailResponse } from "../src/types/theme";

const failed = (error: ApiFailure) => ({ ok: false as const, error });
const saved = (version: string) => ({
  ok: true as const,
  value: { version, state: "draft" } as SavedThemeResponse,
});
const file = (name: string, content = "abc") => new File([content], name);
const target = (): UploadTarget => ({
  themeId: "t",
  version: "v1",
  files: [],
  texts: {
    "login.html": "",
    "theme.css": "",
    "scene.js": "",
    "theme.json": settingsText(readSettings("{}")),
  },
});
const detail = (change: Partial<ThemeDetailResponse>) => ({
  ok: true as const,
  value: {
    theme_id: "t",
    name: "test-theme",
    state: "draft",
    version: "v1",
    files: [],
    login_html: "",
    theme_css: "",
    scene_js: "",
    settings: {
      name: null,
      bg: { light: null, dark: null },
      ink: { light: null, dark: null },
      accent: { light: null, dark: null },
      accent_ink: { light: null, dark: null },
      field: { light: null, dark: null },
      radius: null,
    },
    ...change,
  } as ThemeDetailResponse,
});

function setup(...answers: ApiResult<SavedThemeResponse>[]) {
  let count = 1;
  const api = {
    save: vi.fn<ThemesApi["save"]>(async () => answers.shift() ?? saved(`v${++count}`)),
    read: vi.fn<ThemesApi["read"]>(async () => detail({})),
  };
  const progress = vi.fn();
  const run = (...files: File[]) =>
    uploadFiles(api as unknown as ThemesApi, target(), files, progress);
  const sent = () => api.save.mock.calls.map(([, name, base]) => `${name}@${base}`);
  return { api, progress, run, sent };
}

describe("uploading files", () => {
  it("sends one at a time, each on the version of the last answer", async () => {
    const { run, sent, progress } = setup();
    const result = await run(file("a.png"), file("b.woff2"), file("login.html"));
    expect(sent()).toEqual(["a.png@v1", "b.woff2@v2", "login.html@v3"]);
    expect(progress.mock.calls).toEqual([[0], [1], [2]]);
    expect(result).toMatchObject({ version: "v4", state: "draft", failed: [] });
    expect(result.saved).toEqual([
      { name: "a.png", size: 3 },
      { name: "b.woff2", size: 3 },
      { name: "login.html", size: 3 },
    ]);
  });

  it("goes on with the same version after a refusal, and never sends more than 1 MB", async () => {
    const { run, sent } = setup(saved("v2"), failed("file_type_refused"));
    const big = file("big.png", "x".repeat(1024 * 1024 + 1));
    const result = await run(file("a.png"), file("x.gif"), big, file("c.png"));
    expect(sent()).toEqual(["a.png@v1", "x.gif@v2", "c.png@v2"]);
    expect(result.failed).toEqual([
      { name: "x.gif", reason: "file_type_refused" },
      { name: "big.png", reason: "file_too_large" },
    ]);
    expect(result.stopped).toBeUndefined();
  });

  it.each(["theme_changed", "unauthenticated", "not_found", "unavailable", "internal"] as const)(
    "stops on %s and lists what was not sent",
    async (error) => {
      const { run, sent } = setup(saved("v2"), failed(error));
      const result = await run(file("a.png"), file("b.png"), file("c.png"));
      expect(sent()).toHaveLength(2);
      expect(result.stopped).toBe(error);
      expect(result.failed).toEqual([
        { name: "b.png", reason: error },
        { name: "c.png", reason: "not_sent" },
      ]);
      expect(result.version).toBe("v2");
    },
  );

  it("takes a lost answer as arrived when only this file differs", async () => {
    const { api, run, sent } = setup(saved("v2"), failed("no_answer"));
    api.read.mockResolvedValue(
      detail({
        version: "v3",
        files: [
          { name: "login.html", size: 3 },
          { name: "a.png", size: 3 },
        ],
        login_html: "abc",
      }),
    );
    const result = await run(file("a.png"), file("login.html"), file("c.png"));
    expect(sent()).toEqual(["a.png@v1", "login.html@v2", "c.png@v3"]);
    expect(result.failed).toEqual([]);
  });

  it("sends again once when nothing was written", async () => {
    const { run, sent } = setup(failed("no_answer"));
    expect((await run(file("a.png"))).failed).toEqual([]);
    expect(sent()).toEqual(["a.png@v1", "a.png@v1"]);
    const twice = setup(failed("no_answer"), failed("no_answer"));
    expect((await twice.run(file("a.png"))).stopped).toBe("no_answer");
    expect(twice.sent()).toHaveLength(2);
  });

  it.each([
    ["another file", { files: [{ name: "other.png", size: 9 }] }],
    ["a text", { files: [{ name: "a.png", size: 3 }], theme_css: "theirs" }],
  ])("does not adopt a change of someone else in %s", async (_, change) => {
    const { api, run } = setup(failed("no_answer"));
    api.read.mockResolvedValue(detail({ version: "v9", ...change }));
    const result = await run(file("a.png"), file("b.png"));
    expect(result.stopped).toBe("theme_changed");
    expect(result.saved).toEqual([]);
  });

  it("finds a first send that arrived only after the second", async () => {
    const { api, run } = setup(failed("no_answer"), failed("theme_changed"));
    api.read
      .mockResolvedValueOnce(detail({}))
      .mockResolvedValueOnce(detail({ version: "v2", files: [{ name: "a.png", size: 3 }] }));
    expect(await run(file("a.png"))).toMatchObject({ version: "v2", failed: [] });
  });

  it("counts an empty scene as no file", async () => {
    const { api, run } = setup(failed("no_answer"));
    api.read.mockResolvedValue(detail({ version: "v2" }));
    expect((await run(file("scene.js", ""))).failed).toEqual([]);
  });
});
