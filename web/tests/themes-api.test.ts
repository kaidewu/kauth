import { describe, expect, it, vi } from "vitest";
import { createThemesApi, previewPath } from "../src/api/themes";

const empty = () => vi.fn(async () => new Response(null, { status: 204 }));

describe("themes api", () => {
  it("removes a choice with DELETE and no body, never with a null", async () => {
    const fetcher = empty();
    await createThemesApi(fetcher).clear("a/b");
    expect(fetcher).toHaveBeenCalledWith(
      "/api/v1/applications/a%2Fb/theme",
      expect.objectContaining({ method: "DELETE", credentials: "same-origin" }),
    );
    expect(fetcher.mock.calls[0]).not.toHaveProperty("1.body");
  });

  it("sends the theme id to the default and to an application", async () => {
    const fetcher = empty();
    const api = createThemesApi(fetcher);
    await api.assignDefault("g");
    await api.assign("a", "g");
    for (const path of ["/api/v1/default-theme", "/api/v1/applications/a/theme"]) {
      expect(fetcher).toHaveBeenCalledWith(
        path,
        expect.objectContaining({ method: "PUT", body: '{"theme_id":"g"}' }),
      );
    }
  });

  it("sends the code of a file as bytes, an empty one too", async () => {
    const fetcher = vi.fn(async () => Response.json({ version: "w", state: "draft" }));
    await createThemesApi(fetcher).save("t", "scene.js", "v", "");
    expect(fetcher).toHaveBeenCalledWith(
      "/api/v1/themes/t/files/scene.js?base=v",
      expect.objectContaining({
        method: "PUT",
        headers: { "content-type": "application/octet-stream" },
        body: "",
      }),
    );
  });

  it("removes a file with DELETE, and keeps any file name in its own segment", async () => {
    const fetcher = vi.fn(async () => Response.json({ version: "w", state: "draft" }));
    await createThemesApi(fetcher).remove("t", "a b/c.png", "v");
    expect(fetcher).toHaveBeenCalledWith(
      "/api/v1/themes/t/files/a%20b%2Fc.png?base=v",
      expect.objectContaining({ method: "DELETE", credentials: "same-origin" }),
    );
    expect(fetcher.mock.calls[0]).not.toHaveProperty("1.body");
  });

  it("answers the faults that stopped a publication", async () => {
    const faults = [{ file: "theme.css", line: 2, fault: "import", detail: null }];
    const api = createThemesApi(async () =>
      Response.json({ error: "theme_faulty", faults }, { status: 422 }),
    );
    expect(await api.publish("t", "v")).toEqual({ ok: false, error: "theme_faulty", faults });
  });

  it("asks for a preview at one address, drops its body and answers its faults", async () => {
    const cancel = vi.fn();
    const body = new ReadableStream({ cancel });
    const fetcher = vi.fn<typeof fetch>(async () => new Response(body));
    const target = { themeId: "a/b", version: "v" };
    const api = createThemesApi(fetcher);
    expect(await api.preview(target, "denied")).toEqual({ ok: true, value: undefined });
    expect(fetcher.mock.calls[0][0]).toBe(previewPath(target, "denied"));
    expect(previewPath(target, "denied")).toBe("/api/v1/themes/a%2Fb/preview/denied?base=v");
    expect(cancel).toHaveBeenCalled();

    const faults = [{ file: "login.html", line: 1, fault: "mark_missing" }];
    fetcher.mockResolvedValueOnce(
      Response.json({ error: "theme_faulty", faults }, { status: 422 }),
    );
    expect(await api.preview(target, "sign-in")).toEqual({
      ok: false,
      error: "theme_faulty",
      faults,
    });
  });

  it("answers the failure of the server", async () => {
    const api = createThemesApi(async () =>
      Response.json({ error: "not_found" }, { status: 404 }),
    );
    expect(await api.assignDefault("g")).toEqual({ ok: false, error: "not_found" });
  });
});
