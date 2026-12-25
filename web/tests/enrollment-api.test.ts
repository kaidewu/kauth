import { describe, expect, it, vi } from "vitest";
import { createEnrollmentApi } from "../src/api/enrollment";

const begin = { username: "test-admin", code: "0000-0000-0000-0000" };
const finish = { ceremony_id: "ceremony", credential: {} as RegistrationResponseJSON };

function apiReturning(response: Response) {
  const fetcher = vi.fn<typeof fetch>().mockResolvedValue(response);
  return { fetcher, api: createEnrollmentApi(fetcher) };
}

describe("enrollment api", () => {
  it("posts JSON without credentials and returns the options", async () => {
    const value = { ceremony_id: "ceremony", options: { publicKey: {} } };
    const { fetcher, api } = apiReturning(Response.json(value));

    expect(await api.begin(begin)).toEqual({ ok: true, value });
    const [path, init] = fetcher.mock.calls[0];
    expect(path).toBe("/api/v1/enrollment/options");
    expect(init).toMatchObject({
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(begin),
      credentials: "omit",
    });
  });

  it("accepts only 204 as a finished enrollment", async () => {
    const done = apiReturning(new Response(null, { status: 204 }));
    expect(await done.api.finish(finish)).toEqual({ ok: true, value: undefined });
    expect(done.fetcher.mock.calls[0][0]).toBe("/api/v1/enrollment/credential");

    const other = apiReturning(Response.json({}));
    expect(await other.api.finish(finish)).toEqual({ ok: false, error: "no_answer" });
  });

  it.each([
    [400, "invalid_request"],
    [403, "enrollment_rejected"],
    [503, "unavailable"],
    [500, "internal"],
  ])("maps %i %s", async (status, error) => {
    const { api } = apiReturning(Response.json({ error }, { status }));
    expect(await api.finish(finish)).toEqual({ ok: false, error });
  });

  it.each([
    ["a proxy error page", new Response("<html>", { status: 502 })],
    ["an unknown code", Response.json({ error: "other" }, { status: 500 })],
    ["a null body", Response.json(null, { status: 500 })],
    ["an unreadable success", new Response("<html>", { status: 200 })],
  ])("treats %s as no answer", async (_name, response) => {
    const { api } = apiReturning(response);
    expect(await api.begin(begin)).toEqual({ ok: false, error: "no_answer" });
  });

  it("treats a network failure as no answer", async () => {
    const api = createEnrollmentApi(vi.fn<typeof fetch>().mockRejectedValue(new TypeError()));
    expect(await api.finish(finish)).toEqual({ ok: false, error: "no_answer" });
  });
});
