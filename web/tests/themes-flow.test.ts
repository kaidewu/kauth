import { describe, expect, it, vi } from "vitest";
import type { ThemesApi } from "../src/api/themes";
import { createThemesFlow } from "../src/themes-flow";
import type { ApiFailure, ApiResult } from "../src/types/api";
import type { ThemeOverviewResponse } from "../src/types/theme";

const overview: ThemeOverviewResponse = {
  themes: [{ theme_id: "n", name: "nostromo", state: "built_in" }],
  default_theme_id: "n",
  applications: [],
};
const read: ApiResult<ThemeOverviewResponse> = { ok: true, value: overview };
const done: ApiResult<undefined> = { ok: true, value: undefined };
const failed = (error: ApiFailure) => ({ ok: false as const, error });

function setup(answers: Partial<Record<keyof ThemesApi, unknown>> = {}) {
  const api = {
    list: vi.fn(async () => answers.list ?? read),
    assignDefault: vi.fn(async () => answers.assignDefault ?? done),
    assign: vi.fn(async () => answers.assign ?? done),
    clear: vi.fn(async () => answers.clear ?? done),
  };
  const view = { show: vi.fn(), showOverview: vi.fn() };
  const navigate = vi.fn();
  const editor = { unsaved: false };
  const flow = createThemesFlow({
    api: api as unknown as ThemesApi,
    view,
    navigate,
    unsaved: () => editor.unsaved,
  });
  return { api, view, navigate, flow, editor };
}

describe("themes flow", () => {
  it("reads the list, or says that it could not", async () => {
    const ready = setup();
    await ready.flow.load();
    expect(ready.view.showOverview).toHaveBeenLastCalledWith(overview);
    expect(ready.view.show).toHaveBeenLastCalledWith({ name: "ready" });
    const down = setup({ list: failed("unavailable") });
    await down.flow.load();
    expect(down.view.show).toHaveBeenLastCalledWith({ name: "list_failed" });
  });

  it("sends each choice to its operation and reads the list again", async () => {
    const { api, view, flow } = setup();
    await flow.save({ clientId: null, themeId: "g" });
    await flow.save({ clientId: "a", themeId: "g" });
    await flow.save({ clientId: "a", themeId: null });
    expect(api.assignDefault).toHaveBeenCalledWith("g");
    expect(api.assign).toHaveBeenCalledWith("a", "g");
    expect(api.clear).toHaveBeenCalledWith("a");
    expect(api.list).toHaveBeenCalledTimes(3);
    expect(view.show).toHaveBeenLastCalledWith({ name: "saved", stale: false }, true);
  });

  it("sends one change at a time", async () => {
    const { api, flow } = setup();
    await Promise.all([
      flow.save({ clientId: "a", themeId: "g" }),
      flow.save({ clientId: "b", themeId: "g" }),
    ]);
    expect(api.assign).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["not_found", "not_found"],
    ["no_answer", "change_unknown"],
    ["internal", "change_unknown"],
  ] as const)("reads the list again after %s", async (error, name) => {
    const { api, view, flow } = setup({ assign: failed(error) });
    await flow.save({ clientId: "a", themeId: "g" });
    expect(api.list).toHaveBeenCalledTimes(1);
    expect(view.show).toHaveBeenLastCalledWith({ name, stale: false }, true);
  });

  it("keeps the choices when the service is unavailable", async () => {
    const { api, view, flow } = setup({ assign: failed("unavailable") });
    await flow.save({ clientId: "a", themeId: "g" });
    expect(api.list).not.toHaveBeenCalled();
    expect(view.show).toHaveBeenLastCalledWith({ name: "unavailable" }, true);
  });

  it("marks the choices as old when the list cannot be read after a change", async () => {
    const { view, flow } = setup({ list: failed("no_answer") });
    await flow.save({ clientId: "a", themeId: "g" });
    expect(view.show).toHaveBeenLastCalledWith({ name: "saved", stale: true }, true);
  });

  it.each(["unauthenticated", "forbidden"] as const)("leaves on %s", async (error) => {
    for (const answers of [{ list: failed(error) }, { assign: failed(error) }]) {
      const { view, navigate, flow } = setup(answers);
      await (answers.list ? flow.load() : flow.save({ clientId: "a", themeId: "g" }));
      expect(navigate).toHaveBeenCalledWith("/");
      expect(view.showOverview).toHaveBeenLastCalledWith();
    }
  });

  it("drops an answer that arrives after the page was hidden", async () => {
    const { view, flow } = setup();
    const loading = flow.load();
    flow.hidden();
    await loading;
    expect(view.showOverview).not.toHaveBeenCalledWith(overview);
  });

  it("refreshes the list without dropping the page or touching the message", async () => {
    const { view, flow } = setup();
    await flow.refresh();
    expect(view.showOverview.mock.calls).toEqual([[overview]]);
    expect(view.show).not.toHaveBeenCalled();
  });

  it("leaves a refused refresh to the editor", async () => {
    const { view, navigate, flow } = setup({ list: failed("unauthenticated") });
    await flow.refresh();
    expect(navigate).not.toHaveBeenCalled();
    expect(view.showOverview).not.toHaveBeenCalled();
  });

  it("draws only the newest of two lists", async () => {
    const { api, view, flow } = setup();
    let answer: (value: typeof read) => void = () => {};
    api.list.mockImplementationOnce(() => new Promise((resolve) => (answer = resolve)));
    const older = flow.refresh();
    await flow.refresh();
    answer({ ok: true, value: { ...overview, themes: [] } });
    await older;
    expect(view.showOverview.mock.calls).toEqual([[overview]]);
  });

  it("keeps the page while the editor has unsaved text", async () => {
    const { view, navigate, flow, editor } = setup({ assign: failed("unauthenticated") });
    editor.unsaved = true;
    await flow.save({ clientId: "a", themeId: "g" });
    flow.hidden();
    expect(navigate).not.toHaveBeenCalled();
    expect(view.showOverview).not.toHaveBeenCalled();
    expect(view.show).toHaveBeenLastCalledWith({ name: "session_ended_unknown" });
    await flow.restored(true);
    expect(view.showOverview).not.toHaveBeenCalledWith();
    expect(view.show).toHaveBeenLastCalledWith({ name: "ready" });
  });
});
