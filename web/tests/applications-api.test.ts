import { describe, expect, it, vi } from "vitest";
import { createApplicationsApi, type ApplicationsApi } from "../src/api/applications";

const root = "/api/v1/applications";
const body = {
  name: "wiki",
  callbacks: ["https://wiki.kauth.test/cb"],
  sign_out_addresses: [],
};

function apiReturning(response: Response) {
  const fetcher = vi.fn<typeof fetch>().mockResolvedValue(response);
  return { fetcher, api: createApplicationsApi(fetcher) };
}

type Case = [string, (api: ApplicationsApi) => Promise<unknown>, string, string, number, unknown];

const groups = `${root}/a%2F1/groups`;
const cases: Case[] = [
  ["list", (api) => api.list(), "GET", root, 200, undefined],
  ["register", (api) => api.register(body), "POST", root, 201, body],
  ["edit", (api) => api.edit("a/1", body), "PUT", `${root}/a%2F1`, 200, body],
  [
    "renewSecret",
    (api) => api.renewSecret("a/1"),
    "POST",
    `${root}/a%2F1/secret`,
    200,
    undefined,
  ],
  ["remove", (api) => api.remove("a/1"), "DELETE", `${root}/a%2F1`, 204, undefined],
  ["groups", (api) => api.groups("a/1"), "GET", groups, 200, undefined],
  ["allowGroup", (api) => api.allowGroup("a/1", "g/1"), "PUT", `${groups}/g%2F1`, 204, undefined],
  [
    "removeGroup",
    (api) => api.removeGroup("a/1", "g/1"),
    "DELETE",
    `${groups}/g%2F1`,
    204,
    undefined,
  ],
];

describe("applications api", () => {
  it.each(cases)("%s", async (_name, call, method, path, status, sent) => {
    const reply = status === 204 ? new Response(null, { status }) : Response.json({}, { status });
    const { fetcher, api } = apiReturning(reply);
    expect(await call(api)).toMatchObject({ ok: true });

    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(path);
    expect(init).toMatchObject({ method, credentials: "same-origin", cache: "no-store" });
    expect(init?.body).toBe(sent && JSON.stringify(sent));
  });

  it("maps a taken name", async () => {
    const reply = Response.json({ error: "application_name_taken" }, { status: 409 });
    const { api } = apiReturning(reply);
    expect(await api.register(body)).toEqual({ ok: false, error: "application_name_taken" });
  });
});
