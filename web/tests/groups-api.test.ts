import { describe, expect, it, vi } from "vitest";
import { createGroupsApi, type GroupsApi } from "../src/api/groups";

const root = "/api/v1/groups";

function apiReturning(response: Response) {
  const fetcher = vi.fn<typeof fetch>().mockResolvedValue(response);
  return { fetcher, api: createGroupsApi(fetcher) };
}

type Case = [string, (api: GroupsApi) => Promise<unknown>, string, string, number, unknown];

const cases: Case[] = [
  ["list", (api) => api.list(), "GET", root, 200, undefined],
  ["create", (api) => api.create({ name: "team" }), "POST", root, 201, { name: "team" }],
  ["members", (api) => api.members("a/b"), "GET", `${root}/a%2Fb/members`, 200, undefined],
  [
    "addMember",
    (api) => api.addMember("a/b", "c/d"),
    "PUT",
    `${root}/a%2Fb/members/c%2Fd`,
    204,
    undefined,
  ],
  [
    "removeMember",
    (api) => api.removeMember("a/b", "c/d"),
    "DELETE",
    `${root}/a%2Fb/members/c%2Fd`,
    204,
    undefined,
  ],
  ["rename", (api) => api.rename("a/b", { name: "team" }), "PATCH", `${root}/a%2Fb`, 200, {
    name: "team",
  }],
  ["remove", (api) => api.remove("a/b"), "DELETE", `${root}/a%2Fb`, 204, undefined],
  [
    "applications",
    (api) => api.applications("a/b"),
    "GET",
    `${root}/a%2Fb/applications`,
    200,
    undefined,
  ],
];

describe("groups api", () => {
  it.each(cases)("%s", async (_name, call, method, path, status, sent) => {
    const reply = status === 204 ? new Response(null, { status }) : Response.json({}, { status });
    const { fetcher, api } = apiReturning(reply);
    expect(await call(api)).toMatchObject({ ok: true });

    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(path);
    expect(init).toMatchObject({ method, credentials: "same-origin", cache: "no-store" });
    expect(init?.body).toBe(sent && JSON.stringify(sent));
  });

  it("maps a group in use", async () => {
    const reply = Response.json({ error: "group_in_use" }, { status: 409 });
    const { api } = apiReturning(reply);
    expect(await api.remove("g1")).toEqual({ ok: false, error: "group_in_use" });
  });

  it("maps a taken name", async () => {
    const reply = Response.json({ error: "group_name_taken" }, { status: 409 });
    const { api } = apiReturning(reply);
    expect(await api.create({ name: "team" })).toEqual({ ok: false, error: "group_name_taken" });
  });
});
