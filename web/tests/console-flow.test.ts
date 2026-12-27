import { describe, expect, it, vi } from "vitest";
import { createAccountsApi } from "../src/api/accounts";
import { createSessionApi } from "../src/api/session";
import { createConsoleFlow } from "../src/console-flow";
import { codeNote, CONSOLE_MESSAGES, rowActions } from "../src/views/console";
import type { AccountResponse } from "../src/types/account";

const admin = () => Response.json({ username: "test-admin", is_administrator: true });
const refused = (status: number, error: string) => Response.json({ error }, { status });
const anonymous = () => refused(401, "unauthenticated");
const ended = () => new Response(null, { status: 204 });
const member = {
  id: "00000000-0000-0000-0000-000000000002",
  username: "test-member",
  email: null,
  status: "pending",
  is_administrator: false,
};
const listed = () => Response.json({ accounts: [member] });
const activation = { code: "0123-4567-89AB-CDEF", expires_in_seconds: 300 };
const issued = (status = 201) => Response.json({ account: member, activation }, { status });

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
    showSessions: vi.fn(),
    focusRecord: vi.fn(),
    openEmail: vi.fn(),
    showEmailMessage: vi.fn(),
    emailOpen: vi.fn(() => true),
    openReactivation: vi.fn(),
    showReactivation: vi.fn(),
  };
  const flow = createConsoleFlow({
    api: createSessionApi(fetcher),
    accounts: createAccountsApi(fetcher),
    navigate,
    view,
  });
  const shown = () => view.show.mock.lastCall?.[0];
  return { flow, fetcher, navigate, view, shown };
}

describe("console flow", () => {
  it("shows the administrator", async () => {
    const page = setup(admin(), listed());
    await page.flow.load();
    expect(page.shown()).toEqual({ name: "signed_in", username: "test-admin" });
    expect(page.view.showAccounts).toHaveBeenLastCalledWith([member], "test-admin");
  });

  it.each([anonymous(), Response.json({ username: "test-member", is_administrator: false })])(
    "leaves without an administrator session",
    async (reply) => {
      const page = setup(reply);
      await page.flow.load();
      expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
    },
  );

  it("stays when the session cannot be checked", async () => {
    const page = setup(refused(503, "unavailable"));
    await page.flow.load();
    expect(page.shown()).toEqual({ name: "unchecked" });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("leaves when restored from the back-forward cache without a session", async () => {
    const page = setup(admin(), listed(), anonymous());
    await page.flow.load();
    await page.flow.restored(false);
    expect(page.fetcher).toHaveBeenCalledTimes(2);
    await page.flow.restored(true);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it("signs out once on 204", async () => {
    const page = setup(ended());
    await Promise.all([page.flow.signOut(), page.flow.signOut()]);
    expect(page.fetcher).toHaveBeenCalledOnce();
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it.each([anonymous(), refused(503, "unavailable"), new TypeError()])(
    "reports an unconfirmed sign-out and allows a retry",
    async (reply) => {
      const page = setup(reply, ended());
      await page.flow.signOut();
      expect(page.view.show).toHaveBeenLastCalledWith({ name: "sign_out_unconfirmed" }, true);
      expect(page.navigate).not.toHaveBeenCalled();
      await page.flow.signOut();
      expect(page.navigate).toHaveBeenCalledWith("/");
    },
  );
});

describe("console accounts", () => {
  const last = (page: ReturnType<typeof setup>) => page.view.showCode.mock.lastCall?.[0];
  const requests = (page: ReturnType<typeof setup>) =>
    page.fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);

  it("keeps identity and sign-out when only the list fails", async () => {
    const page = setup(admin(), refused(503, "unavailable"));
    await page.flow.load();
    expect(page.view.show.mock.calls.slice(-2)).toEqual([
      [{ name: "signed_in", username: "test-admin" }],
      [{ name: "list_failed" }],
    ]);
    expect(page.view.showAccounts).toHaveBeenLastCalledWith();
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it.each([anonymous(), refused(403, "forbidden")])("leaves when the list is refused", async (reply) => {
    const page = setup(admin(), reply);
    await page.flow.load();
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it("shows the new code and reads the list again", async () => {
    const page = setup(issued(), listed());
    await page.flow.create("test-member");
    expect(last(page)).toEqual({ account: member, activation, reissued: false });
    expect(page.view.resetForm).toHaveBeenCalledOnce();
    expect(page.view.showAccounts).toHaveBeenLastCalledWith([member], "");
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "created" }, true);
  });

  it("marks a reissued code and keeps the form", async () => {
    const page = setup(issued(200), listed());
    await page.flow.reissue(member.id);
    expect(last(page)).toMatchObject({ reissued: true });
    expect(page.view.resetForm).not.toHaveBeenCalled();
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "reissued" }, true);
  });

  it.each([refused(503, "unavailable"), anonymous(), new TypeError()])(
    "keeps the code when the list cannot be read after it",
    async (reply) => {
      const page = setup(issued(), reply);
      await page.flow.create("test-member");
      expect(last(page)).toMatchObject({ activation });
      expect(page.view.showAccounts).not.toHaveBeenCalled();
      expect(page.navigate).not.toHaveBeenCalled();
      expect(page.view.show).toHaveBeenLastCalledWith({ name: "created" }, true);
    },
  );

  it.each([
    [409, "username_taken", "username_taken", 1],
    [400, "invalid_request", "invalid_request", 1],
    [503, "unavailable", "unavailable", 1],
    [409, "account_not_pending", "account_not_pending", 2],
    [404, "not_found", "not_found", 2],
    [500, "internal", "no_answer", 2],
  ])("reports %i %s and keeps the username", async (status, error, name, count) => {
    const page = setup(refused(status, error), listed());
    await page.flow.create("test-member");
    expect(page.view.show).toHaveBeenLastCalledWith({ name }, true);
    expect(page.fetcher).toHaveBeenCalledTimes(count);
    expect(page.view.resetForm).not.toHaveBeenCalled();
    expect(last(page)).toBeUndefined();
  });

  it("never resends when no answer came back", async () => {
    const page = setup(new TypeError(), listed());
    await page.flow.create("test-member");
    expect(requests(page)).toEqual(["POST /api/v1/accounts", "GET /api/v1/accounts"]);
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "no_answer" }, true);
  });

  it.each([
    [anonymous()],
    [refused(403, "forbidden")],
    [refused(404, "not_found"), anonymous()],
  ])("leaves when an action is refused", async (...replies) => {
    const page = setup(...replies);
    await page.flow.reissue(member.id);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it("runs one action at a time, sign-out included", async () => {
    const page = setup(issued(), listed());
    await Promise.all([
      page.flow.create("test-member"),
      page.flow.create("test-member"),
      page.flow.reissue(member.id),
      page.flow.signOut(),
    ]);
    expect(requests(page)).toEqual(["POST /api/v1/accounts", "GET /api/v1/accounts"]);
  });

  it("blocks create and reissue while signing out", async () => {
    const page = setup(ended());
    await Promise.all([
      page.flow.signOut(),
      page.flow.create("test-member"),
      page.flow.reissue(member.id),
    ]);
    expect(requests(page)).toEqual(["DELETE /api/v1/session"]);
  });

  it("states the lifetime, and after a reissue that the old code is dead", () => {
    const code = { account: { ...member, status: "pending" as const }, activation };
    const created = codeNote({ ...code, reissued: false });
    expect(created).toContain("shown once and expires in 5 minutes");
    expect(created).toContain("/enroll");
    expect(created).not.toContain("previous code");
    expect(codeNote({ ...code, reissued: true })).toContain("previous code no longer works");
  });

  it("removes the old code before sending", async () => {
    const page = setup(refused(503, "unavailable"));
    await page.flow.reissue(member.id);
    expect(page.view.showCode.mock.invocationCallOrder[0]).toBeLessThan(
      page.fetcher.mock.invocationCallOrder[0],
    );
  });

  it.each(["signOut", "hidden", "restored"] as const)("removes the code on %s", async (name) => {
    const after = name === "restored" ? [admin(), listed()] : [ended()];
    const page = setup(issued(), listed(), ...after);
    await page.flow.create("test-member");
    await page.flow[name](true);
    expect(last(page)).toBeUndefined();
  });

  it("drops an answer that arrives after the page was hidden", async () => {
    const page = setup(issued(), admin(), listed());
    const creating = page.flow.create("test-member");
    page.flow.hidden();
    await creating;
    expect(page.view.showCode.mock.calls.every(([code]) => code === undefined)).toBe(true);
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "signed_in", username: "test-admin" });
  });
});

describe("console rename and disable", () => {
  type Page = ReturnType<typeof setup>;
  type Change = "rename" | "disable";
  const PATH = `/api/v1/accounts/${member.id}`;
  const changed = () => Response.json(member);
  const down = () => refused(503, "unavailable");
  const lost = () => new TypeError();
  const act = (page: Page, change: Change) =>
    change === "rename" ? page.flow.rename(member.id, "test-renamed") : page.flow.disable(member.id);
  const requests = (page: Page) =>
    page.fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);
  const sent = { rename: `PATCH ${PATH}`, disable: `POST ${PATH}/disable` };
  const SESSION = "GET /api/v1/session";
  const LIST = "GET /api/v1/accounts";
  const expectNotice = (page: Page, name: string) =>
    expect(page.view.show).toHaveBeenLastCalledWith({ name }, true);

  it("reads the session and then the list after a rename", async () => {
    const page = setup(changed(), admin(), listed());
    await act(page, "rename");
    expect(requests(page)).toEqual([sent.rename, SESSION, LIST]);
    expect(page.view.showIdentity).toHaveBeenCalledExactlyOnceWith("test-admin");
    expect(page.view.showAccounts).toHaveBeenLastCalledWith([member], "test-admin");
    expect(page.view.showIdentity.mock.invocationCallOrder[0]).toBeLessThan(
      page.view.showAccounts.mock.invocationCallOrder[0],
    );
    expectNotice(page, "renamed");
  });

  it("reads only the list after a disable", async () => {
    const page = setup(changed(), listed());
    await act(page, "disable");
    expect(requests(page)).toEqual([sent.disable, LIST]);
    expect(page.view.showAccounts).toHaveBeenCalledOnce();
    expectNotice(page, "disabled");
  });

  it.each(["rename", "disable"] as const)("closes dialogs and code before %s", async (change) => {
    const page = setup(down());
    await act(page, change);
    const [first] = page.fetcher.mock.invocationCallOrder;
    expect(page.view.closeDialogs.mock.invocationCallOrder[0]).toBeLessThan(first);
    expect(page.view.showCode.mock.invocationCallOrder[0]).toBeLessThan(first);
  });

  it.each([
    [409, "username_taken"],
    [400, "invalid_request"],
    [503, "unavailable"],
    [409, "cannot_disable_self"],
  ])("reports %i %s without reading", async (status, error) => {
    for (const change of ["rename", "disable"] as const) {
      const page = setup(refused(status, error));
      await act(page, change);
      expect(requests(page)).toEqual([sent[change]]);
      expectNotice(page, error);
    }
  });

  it.each(["rename", "disable"] as const)("reads the list after %s not_found", async (change) => {
    const page = setup(refused(404, "not_found"), listed());
    await act(page, change);
    expect(requests(page)).toEqual([sent[change], LIST]);
    expectNotice(page, "not_found");
  });

  it.each(["rename", "disable"] as const)("never resends an unanswered %s", async (change) => {
    const page = setup(lost(), admin(), listed());
    await act(page, change);
    expect(requests(page)).toEqual([sent[change], SESSION, LIST]);
    expectNotice(page, "outcome_unknown");
    expect(CONSOLE_MESSAGES.outcome_unknown).toContain("Check the list");
    expect(CONSOLE_MESSAGES.outcome_unknown).not.toContain("New code");
  });

  it.each([
    ["rename", [anonymous()]],
    ["disable", [refused(403, "forbidden")]],
    ["rename", [changed(), anonymous()]],
    ["rename", [changed(), Response.json({ username: "test-admin", is_administrator: false })]],
    ["rename", [changed(), admin(), refused(403, "forbidden")]],
    ["disable", [changed(), anonymous()]],
    ["disable", [refused(404, "not_found"), anonymous()]],
    ["disable", [lost(), anonymous()]],
    ["disable", [lost(), admin(), anonymous()]],
  ] as const)("leaves when %s is refused (%#)", async (change, replies) => {
    const page = setup(...replies);
    await act(page, change);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
    expect(page.fetcher).toHaveBeenCalledTimes(replies.length);
  });

  it.each([
    ["rename", [changed(), down()], "renamed_stale"],
    ["rename", [changed(), admin(), down()], "renamed_stale"],
    ["disable", [changed(), down()], "disabled_stale"],
    ["disable", [lost(), down()], "outcome_unknown"],
    ["disable", [lost(), admin(), down()], "outcome_unknown"],
    ["disable", [refused(404, "not_found"), down()], "not_found"],
  ] as const)("keeps the outcome when a read after %s fails (%#)", async (change, replies, name) => {
    const page = setup(...replies);
    await act(page, change);
    expect(page.fetcher).toHaveBeenCalledTimes(replies.length);
    expect(page.view.showAccounts).not.toHaveBeenCalled();
    expect(page.navigate).not.toHaveBeenCalled();
    expectNotice(page, name);
  });

  it("reads the session again before listing after a failed session read", async () => {
    const renamed = Response.json({ username: "test-renamed", is_administrator: true });
    const page = setup(changed(), down(), issued(), renamed, listed());
    await act(page, "rename");
    await page.flow.create("test-member");
    expect(requests(page).slice(2)).toEqual(["POST /api/v1/accounts", SESSION, LIST]);
    expect(page.view.showAccounts).toHaveBeenCalledExactlyOnceWith([member], "test-renamed");
  });

  it("keeps the code and the old list while the session stays unreadable", async () => {
    const page = setup(changed(), down(), issued(), down());
    await act(page, "rename");
    await page.flow.create("test-member");
    expect(page.fetcher).toHaveBeenCalledTimes(4);
    expect(page.view.showAccounts).not.toHaveBeenCalled();
    expect(page.view.showCode.mock.lastCall?.[0]).toMatchObject({ activation });
  });

  it.each([
    ["rename", 1, [changed(), admin(), listed()]],
    ["rename", 2, [changed(), admin(), listed()]],
    ["rename", 3, [changed(), admin(), listed()]],
    ["disable", 1, [changed(), listed()]],
    ["disable", 2, [changed(), listed()]],
    ["disable", 2, [lost(), admin(), listed()]],
    ["disable", 3, [lost(), admin(), listed()]],
  ] as const)("drops %s when hidden during request %i (%#)", async (change, hideAt, replies) => {
    const page = setup(...replies.map((reply) => (reply instanceof Response ? reply.clone() : reply)));
    const answer = page.fetcher.getMockImplementation()!;
    page.fetcher.mockImplementation((...args) => {
      if (page.fetcher.mock.calls.length === hideAt) page.flow.hidden();
      return answer(...args);
    });
    await act(page, change);
    expect(page.fetcher).toHaveBeenCalledTimes(hideAt);
    expect(page.view.show).toHaveBeenCalledExactlyOnceWith({ name: "working" });
    expect(page.view.showIdentity).not.toHaveBeenCalled();
    expect(page.view.showAccounts).not.toHaveBeenCalled();
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it.each([
    ["load", 1, "checking"],
    ["load", 2, "checking"],
    ["signOut", 1, "signing_out"],
  ] as const)("drops %s when hidden during request %i", async (name, hideAt, last) => {
    const page = setup(...(name === "load" ? [admin(), listed()] : [ended()]));
    const answer = page.fetcher.getMockImplementation()!;
    page.fetcher.mockImplementation((...args) => {
      if (page.fetcher.mock.calls.length === hideAt) page.flow.hidden();
      return answer(...args);
    });
    await page.flow[name]();
    expect(page.fetcher).toHaveBeenCalledTimes(hideAt);
    expect(page.shown()).toEqual({ name: last });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("closes dialogs on pagehide and on restore", async () => {
    const page = setup(admin(), listed());
    page.flow.hidden();
    expect(page.view.closeDialogs).toHaveBeenCalledOnce();
    await page.flow.restored(true);
    expect(page.view.closeDialogs).toHaveBeenCalledTimes(2);
  });

  it.each([
    ["pending", "test-member", false, ["new-code", "rename", "edit-email", "disable"]],
    ["active", "test-member", false, ["rename", "edit-email", "make-admin", "recover", "disable"]],
    ["active", "test-other-admin", true, ["rename", "edit-email", "remove-admin", "recover", "disable"]],
    ["disabled", "test-member", false, ["rename", "edit-email", "reactivate"]],
    ["active", "test-admin", true, ["rename", "edit-email"]],
  ] as const)("offers %s %s its row actions", (status, username, is_administrator, actions) => {
    const account: AccountResponse = { ...member, status, username, is_administrator };
    expect(rowActions(account, "test-admin")).toEqual(actions);
  });
});

describe("console administrator role", () => {
  const PATH = `/api/v1/accounts/${member.id}/administrator`;
  const LIST = "GET /api/v1/accounts";
  const requests = (page: ReturnType<typeof setup>) =>
    page.fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);

  it.each([
    ["grantAdministrator", "PUT", "role_granted"],
    ["revokeAdministrator", "DELETE", "role_removed"],
  ] as const)("%s reports every outcome and never resends", async (change, method, done) => {
    const sent = `${method} ${PATH}`;
    const SESSION = "GET /api/v1/session";
    for (const [replies, notice, expected] of [
      [[Response.json(member), listed()], done, [sent, LIST]],
      [[Response.json(member), refused(503, "unavailable")], `${done}_stale`, [sent, LIST]],
      [[refused(409, "account_not_active"), listed()], "account_not_active", [sent, LIST]],
      [[refused(409, "cannot_remove_own_role")], "cannot_remove_own_role", [sent]],
      [
        [refused(409, "initial_administrator_protected")],
        "initial_administrator_protected",
        [sent],
      ],
      [[new TypeError(), admin(), listed()], "outcome_unknown", [sent, SESSION, LIST]],
    ] as const) {
      const page = setup(...replies);
      await page.flow[change](member.id);
      expect(requests(page)).toEqual(expected);
      expect(page.view.show).toHaveBeenLastCalledWith({ name: notice }, true);
      expect(CONSOLE_MESSAGES[notice]).not.toBe("");
    }
    const page = setup(refused(403, "forbidden"));
    await page.flow[change](member.id);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });
});

describe("console recovery", () => {
  const RECOVER = `POST /api/v1/accounts/${member.id}/recover`;
  const LIST = "GET /api/v1/accounts";
  const requests = (page: ReturnType<typeof setup>) =>
    page.fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);
  const code = (page: ReturnType<typeof setup>) => page.view.showCode.mock.lastCall?.[0];

  it("shows the code and reads the accounts again", async () => {
    const page = setup(issued(200), listed());
    await page.flow.recover(member.id);
    expect(requests(page)).toEqual([RECOVER, LIST]);
    expect(code(page)).toEqual({ account: member, activation, reissued: false });
    expect(codeNote(code(page)!)).not.toContain("previous code");
    expect(page.view.resetForm).not.toHaveBeenCalled();
    expect(page.view.showAccounts).toHaveBeenLastCalledWith([member], "");
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "recovered" }, true);
    const [sent] = page.fetcher.mock.invocationCallOrder;
    expect(page.view.closeDialogs.mock.invocationCallOrder[0]).toBeLessThan(sent);
    expect(page.view.showCode.mock.invocationCallOrder[0]).toBeLessThan(sent);
  });

  it.each([anonymous(), refused(503, "unavailable"), new TypeError()])(
    "keeps the code when the list cannot be read after it (%#)",
    async (reply) => {
      const page = setup(issued(200), reply);
      await page.flow.recover(member.id);
      expect(code(page)).toMatchObject({ activation });
      expect(page.navigate).not.toHaveBeenCalled();
      expect(page.view.show).toHaveBeenLastCalledWith({ name: "recovered" }, true);
    },
  );

  it.each([
    [refused(409, "account_not_recoverable"), "account_not_recoverable", [RECOVER, LIST]],
    [refused(404, "not_found"), "not_found", [RECOVER, LIST]],
    [refused(503, "unavailable"), "unavailable", [RECOVER]],
    [refused(500, "internal"), "recovery_unknown", [RECOVER, LIST]],
    [new TypeError(), "recovery_unknown", [RECOVER, LIST]],
  ])("reports a failure and never resends (%#)", async (reply, name, sent) => {
    const page = setup(reply, listed());
    await page.flow.recover(member.id);
    expect(requests(page)).toEqual(sent);
    expect(code(page)).toBeUndefined();
    expect(page.view.show).toHaveBeenLastCalledWith({ name }, true);
  });

  it.each([anonymous(), refused(403, "forbidden")])("leaves when refused (%#)", async (reply) => {
    const page = setup(reply);
    await page.flow.recover(member.id);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it.each([1, 2])("drops late answers when hidden during request %i", async (hideAt) => {
    const page = setup(issued(200), listed());
    const answer = page.fetcher.getMockImplementation()!;
    page.fetcher.mockImplementation((...args) => {
      if (page.fetcher.mock.calls.length === hideAt) page.flow.hidden();
      return answer(...args);
    });
    await page.flow.recover(member.id);
    expect(code(page)).toBeUndefined();
    expect(page.view.showAccounts).not.toHaveBeenCalled();
    expect(page.navigate).not.toHaveBeenCalled();
  });
});

describe("console email", () => {
  const PATH = `/api/v1/accounts/${member.id}/email`;
  const LIST = "GET /api/v1/accounts";
  const SESSION = "GET /api/v1/session";
  const address = "test-member@example.test";
  const account: AccountResponse = { ...member, status: "active", email: null };
  const saved = () => Response.json({ ...account, email: address });
  const requests = (page: ReturnType<typeof setup>) =>
    page.fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);

  it.each([
    [400, "invalid_request"],
    [409, "email_taken"],
  ] as const)("keeps the dialog and the sessions on %i %s", async (status, error) => {
    const page = setup(refused(status, error), saved(), listed());
    await page.flow.setEmail(member.id, address);
    expect(requests(page)).toEqual([`PUT ${PATH}`]);
    expect(page.view.show.mock.calls).toEqual([[{ name: "working" }], [{ name: "ready" }]]);
    expect(page.view.showEmailMessage.mock.calls).toEqual([["working"], [error]]);
    expect(page.view.closeDialogs).not.toHaveBeenCalled();
    expect(page.view.showSessions).not.toHaveBeenCalled();
    expect(page.view.showCode).not.toHaveBeenCalled();
    // The page is free again: the corrected address goes out.
    await page.flow.setEmail(member.id, address);
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "email_set" }, true);
  });

  it.each([
    [400, "invalid_request", "email_invalid"],
    [409, "email_taken", "email_taken"],
  ] as const)("reports %i %s on the page when its dialog is closed", async (status, error, name) => {
    const page = setup(refused(status, error));
    page.view.emailOpen.mockReturnValue(false);
    await page.flow.setEmail(member.id, address);
    expect(page.view.show).toHaveBeenLastCalledWith({ name }, true);
    expect(page.view.showEmailMessage.mock.calls).toEqual([["working"]]);
    expect(CONSOLE_MESSAGES[name]).toMatch(/^Email not saved\./);
  });

  it.each([
    [[saved(), listed()], "email_set", [`PUT ${PATH}`, LIST]],
    [[saved(), refused(503, "unavailable")], "email_set_stale", [`PUT ${PATH}`, LIST]],
    [[refused(404, "not_found"), listed()], "not_found", [`PUT ${PATH}`, LIST]],
    [[refused(503, "unavailable")], "unavailable", [`PUT ${PATH}`]],
    [[new TypeError(), admin(), listed()], "outcome_unknown", [`PUT ${PATH}`, SESSION, LIST]],
  ] as const)("closes the dialog and reports %#", async (replies, notice, sent) => {
    const page = setup(...replies);
    await page.flow.setEmail(member.id, address);
    expect(requests(page)).toEqual(sent);
    expect(page.fetcher.mock.calls[0][1]?.body).toBe(JSON.stringify({ email: address }));
    expect(page.view.closeDialogs).toHaveBeenCalled();
    expect(page.view.show).toHaveBeenLastCalledWith({ name: notice }, true);
    expect(CONSOLE_MESSAGES[notice]).not.toBe("");
  });

  it.each([anonymous(), refused(403, "forbidden")])("leaves when refused (%#)", async (reply) => {
    const page = setup(reply);
    await page.flow.setEmail(member.id, address);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it("removes the address", async () => {
    const page = setup(Response.json(account), listed());
    await page.flow.removeEmail(member.id);
    expect(requests(page)).toEqual([`DELETE ${PATH}`, LIST]);
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "email_removed" }, true);
  });

  it.each([saved(), refused(409, "email_taken"), anonymous()])(
    "drops the answer of a page that was hidden (%#)",
    async (reply) => {
      const page = setup(reply);
      const answer = page.fetcher.getMockImplementation()!;
      page.fetcher.mockImplementation((...args) => {
        page.flow.hidden();
        return answer(...args);
      });
      await page.flow.setEmail(member.id, address);
      expect(page.view.show.mock.calls).toEqual([[{ name: "working" }]]);
      expect(page.view.showEmailMessage.mock.calls).toEqual([["working"]]);
      expect(page.navigate).not.toHaveBeenCalled();
    },
  );

  it.each([refused(409, "email_taken"), saved()])(
    "opens no other email dialog and sends nothing else while waiting (%#)",
    async (reply) => {
      const page = setup(reply, listed());
      const first = page.flow.setEmail(member.id, address);
      // The first dialog was cancelled, and another account is picked.
      page.flow.editEmail({ ...account, id: "other" });
      const second = page.flow.setEmail("other", address);
      const removal = page.flow.removeEmail("other");
      expect(page.view.openEmail).not.toHaveBeenCalled();
      await Promise.all([first, second, removal]);
      expect(requests(page).filter((sent) => !sent.startsWith("GET"))).toEqual([`PUT ${PATH}`]);
      page.flow.editEmail(account);
      expect(page.view.openEmail).toHaveBeenCalledExactlyOnceWith(account);
    },
  );
});

describe("console reactivation", () => {
  const account: AccountResponse = { ...member, status: "disabled" };
  const other: AccountResponse = { ...account, id: "00000000-0000-0000-0000-000000000003" };
  const BASE = `/api/v1/accounts/${account.id}`;
  const LIST = "GET /api/v1/accounts";
  const SESSION = "GET /api/v1/session";
  const readers = { id: "test-group", name: "test-readers" };
  const groups = () => Response.json({ groups: [readers] });
  const accountsWith = (...accounts: AccountResponse[]) => Response.json({ accounts });
  const requests = (page: ReturnType<typeof setup>) =>
    page.fetcher.mock.calls.map(([url, init]) => `${init?.method} ${String(url)}`);
  const lastShown = (page: ReturnType<typeof setup>) => page.view.showReactivation.mock.lastCall?.[0];
  const down = () => refused(503, "unavailable");

  it("opens at once, then shows the account and groups as read now", async () => {
    const current = { ...account, is_administrator: true };
    const page = setup(groups(), accountsWith(current));
    const asked = page.flow.askReactivation(account);
    expect(page.view.openReactivation).toHaveBeenCalledExactlyOnceWith(account);
    await asked;
    expect(requests(page)).toEqual([`GET ${BASE}/groups`, LIST]);
    expect(lastShown(page)).toEqual({ state: "ready", account: current, groups: [readers] });
    // No busy state and no status: the opener keeps the focus.
    expect(page.view.show).not.toHaveBeenCalled();
  });

  it.each([
    [[down(), accountsWith(account)], "unreadable"],
    [[refused(404, "not_found"), accountsWith(account)], "unreadable"],
    [[new TypeError(), accountsWith(account)], "unreadable"],
    [[groups(), down()], "unreadable"],
    [[groups(), accountsWith(other)], "unreadable"],
    [[groups(), accountsWith({ ...account, status: "active" })], "not_disabled"],
    [[groups(), accountsWith({ ...account, status: "pending" })], "not_disabled"],
  ] as const)("offers nothing after %#", async (replies, state) => {
    const page = setup(...replies);
    await page.flow.askReactivation(account);
    expect(page.view.showReactivation.mock.calls).toEqual([[{ state }]]);
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it.each([
    [anonymous(), accountsWith(account)],
    [refused(403, "forbidden"), accountsWith(account)],
    [groups(), anonymous()],
    [down(), refused(403, "forbidden")],
  ])("leaves when a read is refused (%#)", async (...replies) => {
    const page = setup(...replies);
    await page.flow.askReactivation(account);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
    expect(page.view.showReactivation).not.toHaveBeenCalled();
  });

  /** Requests wait until the test answers them. */
  function held() {
    const page = setup();
    const waiting: ((reply: Response) => void)[] = [];
    page.fetcher.mockImplementation(() => new Promise((resolve) => waiting.push(resolve)));
    return { page, waiting };
  }

  it("never fills the dialog of one account with the reads of another", async () => {
    const { page, waiting } = held();
    const first = page.flow.askReactivation(account);
    const second = page.flow.askReactivation(other);
    waiting[2]!(groups());
    waiting[3]!(accountsWith(account, other));
    await second;
    waiting[0]!(groups());
    waiting[1]!(accountsWith(account, other));
    await first;
    expect(page.view.showReactivation.mock.calls).toEqual([
      [{ state: "ready", account: other, groups: [readers] }],
    ]);
  });

  it.each([
    ["an action", (page: ReturnType<typeof setup>) => void page.flow.disable(other.id)],
    ["pagehide", (page: ReturnType<typeof setup>) => page.flow.hidden()],
  ])("drops the reads after %s", async (_, run) => {
    for (const reply of [groups, anonymous]) {
      const { page, waiting } = held();
      const asked = page.flow.askReactivation(account);
      run(page);
      waiting[0]!(reply());
      waiting[1]!(accountsWith(account));
      await asked;
      expect(page.view.showReactivation).not.toHaveBeenCalled();
      expect(page.navigate).not.toHaveBeenCalled();
    }
  });

  it("opens nothing while another request runs", async () => {
    const { page } = held();
    void page.flow.disable(other.id);
    await page.flow.askReactivation(account);
    expect(page.view.openReactivation).not.toHaveBeenCalled();
  });

  const POST = `POST ${BASE}/reactivate`;
  const done = () => Response.json({ ...account, status: "active" });

  it.each([
    [[done(), accountsWith(account)], "reactivated", [POST, LIST]],
    [[done(), down()], "reactivated_stale", [POST, LIST]],
    [[refused(404, "not_found"), accountsWith()], "not_found", [POST, LIST]],
    [[refused(400, "invalid_request")], "invalid_request", [POST]],
    [[down(), admin(), accountsWith(account)], "outcome_unknown", [POST, SESSION, LIST]],
    [[refused(500, "internal"), admin(), accountsWith(account)], "outcome_unknown", [POST, SESSION, LIST]],
    [[new TypeError(), admin(), accountsWith(account)], "outcome_unknown", [POST, SESSION, LIST]],
  ] as const)("reports the outcome of a reactivation (%#)", async (replies, notice, sent) => {
    const page = setup(...replies);
    await page.flow.reactivate(account.id);
    expect(requests(page)).toEqual(sent);
    expect(page.view.closeDialogs).toHaveBeenCalledOnce();
    expect(page.view.show).toHaveBeenLastCalledWith({ name: notice }, true);
    expect(CONSOLE_MESSAGES[notice]).not.toBe("");
  });

  it.each([anonymous(), refused(403, "forbidden")])("leaves when refused (%#)", async (reply) => {
    const page = setup(reply);
    await page.flow.reactivate(account.id);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });
});
