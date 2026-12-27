import { describe, expect, it, vi } from "vitest";
import { createAccountsApi } from "../src/api/accounts";
import { createSessionApi } from "../src/api/session";
import { createConsoleFlow } from "../src/console-flow";
import { CONSOLE_MESSAGES } from "../src/views/console";
import { canRevoke } from "../src/views/sessions";
import type { AccountResponse } from "../src/types/account";

const member: AccountResponse = {
  id: "00000000-0000-0000-0000-000000000002",
  username: "test-member",
  email: null,
  status: "active",
  is_administrator: false,
};
const session = {
  id: "00000000-0000-0000-0000-00000000000a",
  client: "Firefox on Linux",
  signed_in_at: "2030-01-02T03:04:05.000000Z",
  last_used_at: "2030-01-02T03:04:05.000000Z",
  current: false,
};

const admin = () => Response.json({ username: "test-admin", is_administrator: true });
const refused = (status: number, error: string) => Response.json({ error }, { status });
const anonymous = () => refused(401, "unauthenticated");
const forbidden = () => refused(403, "forbidden");
const gone = () => refused(404, "not_found");
const down = () => refused(503, "unavailable");
const broken = () => refused(500, "internal");
const lost = () => new TypeError();
const revoked = () => new Response(null, { status: 204 });
const sessions = () => Response.json({ sessions: [session] });
const listed = () => Response.json({ accounts: [member] });

function setup(...replies: (Response | Error)[]) {
  const fetcher = vi.fn<typeof fetch>(async () => {
    const reply = replies.shift() ?? new Error("unexpected request");
    if (reply instanceof Error) throw reply;
    return reply;
  });
  const navigate = vi.fn();
  const view = {
    show: vi.fn(),
    showIdentity: vi.fn(),
    showAccounts: vi.fn(),
    showCode: vi.fn(),
    resetForm: vi.fn(),
    closeDialogs: vi.fn(),
    openEmail: vi.fn(),
    showEmailMessage: vi.fn(),
    emailOpen: vi.fn(() => true),
    openReactivation: vi.fn(),
    showReactivation: vi.fn(),
    showSessions: vi.fn(),
    focusRecord: vi.fn(),
  };
  const flow = createConsoleFlow({
    api: createSessionApi(fetcher),
    accounts: createAccountsApi(fetcher),
    navigate,
    view,
  });
  const requests = () =>
    fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);
  const panel = () => view.showSessions.mock.lastCall?.[0];
  return { flow, fetcher, navigate, view, requests, panel, replies };
}

type Page = ReturnType<typeof setup>;

async function opened(...replies: (Response | Error)[]) {
  const page = setup(sessions(), ...replies);
  await page.flow.openSessions(member);
  page.fetcher.mockClear();
  for (const mock of Object.values(page.view)) mock.mockClear();
  return page;
}

function hideAt(page: Page, request: number) {
  const answer = page.fetcher.getMockImplementation()!;
  page.fetcher.mockImplementation((...args) => {
    if (page.fetcher.mock.calls.length === request) page.flow.hidden();
    return answer(...args);
  });
}

const PATH = `/api/v1/accounts/${member.id}/sessions`;
const READ = `GET ${PATH}`;
const REVOKE = `DELETE ${PATH}/${session.id}`;
const LIST = "GET /api/v1/accounts";
const SESSION = "GET /api/v1/session";

const expectNotice = (page: Page, name: string) =>
  expect(page.view.show).toHaveBeenLastCalledWith({ name }, true);

describe("opening sessions", () => {
  it("reads, shows the panel, then focuses its heading", async () => {
    const page = setup(sessions());
    await page.flow.openSessions(member);
    expect(page.requests()).toEqual([READ]);
    expect(page.panel()).toEqual({ account: member, sessions: [session] });
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "ready" });
    expect(page.view.focusRecord.mock.invocationCallOrder[0]).toBeGreaterThan(
      page.view.show.mock.invocationCallOrder[1],
    );
    expect(page.view.showCode).not.toHaveBeenCalled();
    expect(CONSOLE_MESSAGES.ready).toBe("");
  });

  it("empties the panel before reading another account", async () => {
    const page = await opened(down());
    await page.flow.openSessions({ ...member, id: "other" });
    expect(page.view.showSessions).toHaveBeenCalledExactlyOnceWith();
    expect(page.view.showSessions.mock.invocationCallOrder[0]).toBeLessThan(
      page.fetcher.mock.invocationCallOrder[0],
    );
    expectNotice(page, "unavailable");
    await page.flow.revoke(session.id);
    expect(page.fetcher).toHaveBeenCalledOnce();
  });

  it.each([broken(), lost()])("reports a failed read", async (reply) => {
    const page = setup(reply);
    await page.flow.openSessions(member);
    expect(page.panel()).toBeUndefined();
    expectNotice(page, "sessions_failed");
  });

  it("closes the panel and reads the accounts when the account is gone", async () => {
    const page = setup(gone(), listed());
    await page.flow.openSessions(member);
    expect(page.requests()).toEqual([READ, LIST]);
    expect(page.panel()).toBeUndefined();
    expect(page.view.showAccounts).toHaveBeenCalledOnce();
    expectNotice(page, "not_found");
  });

  it.each([
    [[anonymous()]],
    [[forbidden()]],
    [[gone(), anonymous()]],
  ])("leaves when refused (%#)", async (replies) => {
    const page = setup(...replies);
    await page.flow.openSessions(member);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  // A rename with an unreadable session leaves the own name unknown.
  const unsure = async (...replies: (Response | Error)[]) => {
    const page = setup(Response.json(member), down(), gone(), ...replies);
    await page.flow.rename(member.id, "test-renamed");
    page.fetcher.mockClear();
    return page;
  };

  it("reads the own name before the accounts when it is unsure", async () => {
    const page = await unsure(admin(), listed());
    await page.flow.openSessions(member);
    expect(page.requests()).toEqual([READ, SESSION, LIST]);
    expect(page.view.showAccounts).toHaveBeenCalledExactlyOnceWith([member], "test-admin");
  });

  it("draws no accounts while the own name stays unknown", async () => {
    const page = await unsure(down());
    await page.flow.openSessions(member);
    expect(page.requests()).toEqual([READ, SESSION]);
    expect(page.view.showAccounts).not.toHaveBeenCalled();
    expectNotice(page, "not_found");
  });

  it.each([
    [anonymous()],
    [Response.json({ username: "test-admin", is_administrator: false })],
  ])("leaves when the own session no longer allows it (%#)", async (reply) => {
    const page = await unsure(reply);
    await page.flow.openSessions(member);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
    expect(page.view.showAccounts).not.toHaveBeenCalled();
  });

  it.each([1, 2, 3])("drops late answers when hidden during request %i", async (request) => {
    const page = await unsure(admin(), listed());
    hideAt(page, request);
    await page.flow.openSessions(member);
    expect(page.fetcher).toHaveBeenCalledTimes(request);
    expect(page.view.showAccounts).not.toHaveBeenCalled();
    expect(page.view.focusRecord).not.toHaveBeenCalled();
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "working" });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("shows nothing when hidden during the read", async () => {
    const page = setup(sessions());
    hideAt(page, 1);
    await page.flow.openSessions(member);
    expect(page.view.showSessions.mock.calls.every(([shown]) => shown === undefined)).toBe(true);
  });
});

describe("revoking a session", () => {
  it("reads the sessions again and focuses the status", async () => {
    const page = await opened(revoked(), sessions());
    await page.flow.revoke(session.id);
    expect(page.requests()).toEqual([REVOKE, READ]);
    expect(page.view.focusRecord).not.toHaveBeenCalled();
    expect(page.view.showCode).not.toHaveBeenCalled();
    expectNotice(page, "session_revoked");
  });

  it.each([
    [gone(), "session_not_active"],
    [lost(), "outcome_unknown"],
    [broken(), "outcome_unknown"],
  ])("reads again and never resends (%#)", async (reply, name) => {
    const page = await opened(reply, sessions());
    await page.flow.revoke(session.id);
    expect(page.requests()).toEqual([REVOKE, READ]);
    expectNotice(page, name);
  });

  it("does not read again when unavailable", async () => {
    const page = await opened(down());
    await page.flow.revoke(session.id);
    expect(page.requests()).toEqual([REVOKE]);
    expectNotice(page, "unavailable");
  });

  it.each([
    [[revoked(), down()], "session_revoked_stale"],
    [[gone(), down()], "session_not_active"],
    [[lost(), lost()], "outcome_unknown"],
    [[revoked(), gone(), listed()], "not_found"],
  ])("keeps the outcome when the next read fails (%#)", async (replies, name) => {
    const page = await opened(...replies);
    await page.flow.revoke(session.id);
    expect(page.fetcher).toHaveBeenCalledTimes(replies.length);
    expectNotice(page, name);
  });

  it.each([
    [[anonymous()]],
    [[forbidden()]],
    [[revoked(), anonymous()]],
  ])("leaves when refused (%#)", async (replies) => {
    const page = await opened(...replies);
    await page.flow.revoke(session.id);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it.each([1, 2])("drops late answers when hidden during request %i", async (request) => {
    const page = await opened(revoked(), sessions());
    hideAt(page, request);
    await page.flow.revoke(session.id);
    expect(page.fetcher).toHaveBeenCalledTimes(request);
    expect(page.view.showSessions.mock.calls.every(([shown]) => shown === undefined)).toBe(true);
    expect(page.view.show).toHaveBeenCalledExactlyOnceWith({ name: "working" });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("sends one revocation at a time and keeps the panel open meanwhile", async () => {
    const page = await opened(revoked(), sessions());
    const first = page.flow.revoke(session.id);
    await page.flow.revoke(session.id);
    page.flow.closeSessions();
    expect(page.view.showSessions).not.toHaveBeenCalled();
    await first;
    expect(page.requests()).toEqual([REVOKE, READ]);
  });
});

describe("closing the panel", () => {
  it.each([
    ["close", (page: Page) => page.flow.closeSessions()],
    ["create", (page: Page) => page.flow.create("test-member")],
    ["new code", (page: Page) => page.flow.reissue(member.id)],
    ["rename", (page: Page) => page.flow.rename(member.id, "test-renamed")],
    ["disable", (page: Page) => page.flow.disable(member.id)],
    ["reactivate", (page: Page) => page.flow.reactivate(member.id)],
    ["recover", (page: Page) => page.flow.recover(member.id)],
    ["load", (page: Page) => page.flow.load()],
    ["pagehide", (page: Page) => page.flow.hidden()],
    ["restore", (page: Page) => page.flow.restored(true)],
  ])("empties it on %s and revokes nothing afterwards", async (_, run) => {
    const page = await opened(down(), down());
    await run(page);
    expect(page.view.showSessions).toHaveBeenCalledWith();
    const sent = page.fetcher.mock.calls.length;
    await page.flow.revoke(session.id);
    expect(page.fetcher).toHaveBeenCalledTimes(sent);
  });
});

describe("filling in the sessions after an action", () => {
  it("shows them without a message or focus and lets them be revoked", async () => {
    const page = setup(sessions(), revoked(), sessions());
    await page.flow.previewSessions(member);
    expect(page.panel()).toEqual({ account: member, sessions: [session] });
    expect(page.view.show).not.toHaveBeenCalled();
    expect(page.view.focusRecord).not.toHaveBeenCalled();
    await page.flow.revoke(session.id);
    expectNotice(page, "session_revoked");
  });

  it.each([anonymous(), forbidden(), gone(), down(), lost()])(
    "stays silent and on the page when the read fails (%#)",
    async (reply) => {
      const page = setup(reply);
      await page.flow.previewSessions(member);
      expect(page.navigate).not.toHaveBeenCalled();
      expect(page.view.show).not.toHaveBeenCalled();
      expect(page.panel()).toBeUndefined();
    },
  );

  it("drops the answer once another action starts", async () => {
    const page = setup(sessions(), down());
    const preview = page.flow.previewSessions(member);
    await page.flow.rename(member.id, "test-renamed");
    await preview;
    expect(page.panel()).toBeUndefined();
  });
});

describe("session rows", () => {
  it("offers no revocation for the current browser", () => {
    expect(canRevoke(session)).toBe(true);
    expect(canRevoke({ ...session, current: true })).toBe(false);
  });
});
