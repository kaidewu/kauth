import { describe, expect, it, vi } from "vitest";
import { createPasskeysApi, type PasskeysApi } from "../src/api/passkeys";

const credential = {} as AuthenticationResponseJSON & RegistrationResponseJSON;
const body = { ceremony_id: "test-ceremony", credential };
const root = "/api/v1/passkeys";

function apiReturning(response: Response) {
  const fetcher = vi.fn<typeof fetch>().mockResolvedValue(response);
  return { fetcher, api: createPasskeysApi(fetcher) };
}

type Case = [
  string,
  (api: PasskeysApi) => Promise<unknown>,
  string,
  string,
  number,
  unknown,
];

const cases: Case[] = [
  ["list", (api) => api.list(), "GET", root, 200, undefined],
  ["verifyForAdd", (api) => api.verifyForAdd(), "POST", `${root}/verification`, 200, undefined],
  ["options", (api) => api.options(body), "POST", `${root}/options`, 200, body],
  ["add", (api) => api.add(body), "POST", root, 201, body],
  [
    "verifyForRemoval",
    (api) => api.verifyForRemoval("a/b"),
    "POST",
    `${root}/a%2Fb/verification`,
    200,
    undefined,
  ],
  ["remove", (api) => api.remove("a/b", body), "POST", `${root}/a%2Fb/removal`, 204, body],
];

describe("passkeys api", () => {
  it.each(cases)("%s", async (_name, call, method, path, status, sent) => {
    const reply = status === 204 ? new Response(null, { status }) : Response.json({}, { status });
    const { fetcher, api } = apiReturning(reply);
    expect(await call(api)).toMatchObject({ ok: true });

    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(path);
    expect(init).toMatchObject({ method, credentials: "same-origin", cache: "no-store" });
    expect(init?.body).toBe(sent && JSON.stringify(sent));
  });

  it.each([
    [403, "passkey_rejected"],
    [409, "last_passkey"],
    [404, "not_found"],
  ])("maps %i %s", async (status, error) => {
    const { api } = apiReturning(Response.json({ error }, { status }));
    expect(await api.list()).toEqual({ ok: false, error });
  });
});
