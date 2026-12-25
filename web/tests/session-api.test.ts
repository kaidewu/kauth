import { describe, expect, it, vi } from "vitest";
import { createSessionApi } from "../src/api/session";

const session = { username: "test-admin", is_administrator: true };
const credential = {} as AuthenticationResponseJSON;

function apiReturning(response: Response) {
  const fetcher = vi.fn<typeof fetch>().mockResolvedValue(response);
  return { fetcher, api: createSessionApi(fetcher) };
}

describe("session api", () => {
  it.each([
    ["begin", "POST", "/api/v1/sign-in/options", { username: "test-admin" }],
    ["finish", "POST", "/api/v1/sign-in/credential", { credential }],
    ["read", "GET", "/api/v1/session", undefined],
    ["end", "DELETE", "/api/v1/session", undefined],
  ] as const)("%s sends cookies in the default mode", async (name, method, path, body) => {
    const { fetcher, api } = apiReturning(new Response(null, { status: 204 }));
    await api[name](body as never);

    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(path);
    expect(init).toMatchObject({ method, credentials: "same-origin", cache: "no-store" });
    expect(init).not.toHaveProperty("mode");
    expect(init?.body).toBe(body && JSON.stringify(body));
    expect(init?.headers).toEqual(body && { "content-type": "application/json" });
  });

  it("returns the session", async () => {
    const { api } = apiReturning(Response.json(session));
    expect(await api.read()).toEqual({ ok: true, value: session });
  });

  it("accepts only 204 as a sign-out", async () => {
    const done = apiReturning(new Response(null, { status: 204 }));
    expect(await done.api.end()).toEqual({ ok: true, value: undefined });
    const other = apiReturning(Response.json({}));
    expect(await other.api.end()).toEqual({ ok: false, error: "no_answer" });
  });

  it.each([
    [401, "unauthenticated"],
    [403, "sign_in_rejected"],
    [403, "forbidden"],
    [503, "unavailable"],
  ])("maps %i %s", async (status, error) => {
    const { api } = apiReturning(Response.json({ error }, { status }));
    expect(await api.read()).toEqual({ ok: false, error });
  });
});
