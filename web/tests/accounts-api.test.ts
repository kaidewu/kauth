import { describe, expect, it, vi } from "vitest";
import { createAccountsApi } from "../src/api/accounts";

const account = {
  id: "00000000-0000-0000-0000-000000000002",
  username: "test-member",
  email: null,
  status: "pending",
  is_administrator: false,
};
const issued = {
  account,
  activation: { code: "0123-4567-89AB-CDEF", expires_in_seconds: 600 },
};

function apiReturning(response: Response) {
  const fetcher = vi.fn<typeof fetch>().mockResolvedValue(response);
  return { fetcher, api: createAccountsApi(fetcher) };
}

describe("accounts api", () => {
  it.each([
    ["list", undefined, "GET", "/api/v1/accounts", 200, undefined],
    ["create", { username: "test-member" }, "POST", "/api/v1/accounts", 201, { username: "test-member" }],
    ["reissue", account.id, "POST", `/api/v1/accounts/${account.id}/activation-code`, 200, undefined],
    ["disable", account.id, "POST", `/api/v1/accounts/${account.id}/disable`, 200, undefined],
    ["recover", account.id, "POST", `/api/v1/accounts/${account.id}/recover`, 200, undefined],
    ["grantAdministrator", account.id, "PUT", `/api/v1/accounts/${account.id}/administrator`, 200, undefined],
    ["revokeAdministrator", account.id, "DELETE", `/api/v1/accounts/${account.id}/administrator`, 200, undefined],
  ] as const)("%s", async (name, argument, method, path, status, body) => {
    const reply = name === "list" ? { accounts: [account] } : issued;
    const { fetcher, api } = apiReturning(Response.json(reply, { status }));
    expect(await api[name](argument as never)).toEqual({ ok: true, value: reply });

    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(path);
    expect(init).toMatchObject({ method, credentials: "same-origin", cache: "no-store" });
    expect(init?.body).toBe(body && JSON.stringify(body));
  });

  it.each([
    ["reactivate", "POST", "reactivate", account],
    ["groups", "GET", "groups", { groups: [] }],
  ] as const)("calls %s of one account", async (name, method, segment, reply) => {
    const { fetcher, api } = apiReturning(Response.json(reply));
    expect(await api[name]("a/b")).toEqual({ ok: true, value: reply });
    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(`/api/v1/accounts/a%2Fb/${segment}`);
    expect(init).toMatchObject({ method, credentials: "same-origin", cache: "no-store" });
    expect(init?.body).toBeUndefined();
  });

  it("renames with PATCH", async () => {
    const { fetcher, api } = apiReturning(Response.json(account));
    expect(await api.rename(account.id, { username: "test-renamed" })).toEqual({
      ok: true,
      value: account,
    });
    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(`/api/v1/accounts/${account.id}`);
    expect(init).toMatchObject({ method: "PATCH", body: '{"username":"test-renamed"}' });
  });

  it("sets the email with PUT and removes it with DELETE", async () => {
    const path = `/api/v1/accounts/${account.id}/email`;
    const set = apiReturning(Response.json(account));
    await set.api.setEmail(account.id, { email: "test-member@example.test" });
    expect(set.fetcher.mock.calls[0][0]).toBe(path);
    expect(set.fetcher.mock.calls[0][1]).toMatchObject({
      method: "PUT",
      body: '{"email":"test-member@example.test"}',
    });

    const removal = apiReturning(Response.json(account));
    expect(await removal.api.removeEmail(account.id)).toEqual({ ok: true, value: account });
    expect(removal.fetcher.mock.calls[0][0]).toBe(path);
    expect(removal.fetcher.mock.calls[0][1]).toMatchObject({ method: "DELETE" });
    expect(removal.fetcher.mock.calls[0][1]?.body).toBeUndefined();
  });

  it("maps a taken email", async () => {
    const reply = Response.json({ error: "email_taken" }, { status: 409 });
    const { api } = apiReturning(reply);
    const request = { email: "test-member@example.test" };
    expect(await api.setEmail(account.id, request)).toEqual({ ok: false, error: "email_taken" });
  });

  it("maps a refused self-disable", async () => {
    const reply = Response.json({ error: "cannot_disable_self" }, { status: 409 });
    const { api } = apiReturning(reply);
    expect(await api.disable(account.id)).toEqual({ ok: false, error: "cannot_disable_self" });
  });

  it("maps a refused recovery", async () => {
    const reply = Response.json({ error: "account_not_recoverable" }, { status: 409 });
    const { api } = apiReturning(reply);
    expect(await api.recover(account.id)).toEqual({ ok: false, error: "account_not_recoverable" });
  });

  it("does not accept 200 as a create", async () => {
    const { api } = apiReturning(Response.json(issued));
    expect(await api.create({ username: "test-member" })).toEqual({ ok: false, error: "no_answer" });
  });

  it("lists an account's sessions", async () => {
    const { fetcher, api } = apiReturning(Response.json({ sessions: [] }));
    expect(await api.sessions(account.id)).toEqual({ ok: true, value: { sessions: [] } });
    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(`/api/v1/accounts/${account.id}/sessions`);
    expect(init).toMatchObject({ method: "GET", credentials: "same-origin" });
  });

  it("revokes one session on an empty 204", async () => {
    const { fetcher, api } = apiReturning(new Response(null, { status: 204 }));
    expect(await api.revokeSession(account.id, "a/b")).toEqual({ ok: true, value: undefined });
    const [url, init] = fetcher.mock.calls[0];
    expect(url).toBe(`/api/v1/accounts/${account.id}/sessions/a%2Fb`);
    expect(init).toMatchObject({ method: "DELETE", credentials: "same-origin" });
    expect(init?.body).toBeUndefined();
  });

  it.each([
    [404, "not_found"],
    [409, "username_taken"],
    [409, "account_not_pending"],
  ])("maps %i %s", async (status, error) => {
    const { api } = apiReturning(Response.json({ error }, { status }));
    expect(await api.reissue(account.id)).toEqual({ ok: false, error });
  });
});
