import { describe, expect, it, vi } from "vitest";
import { createPasskeysApi } from "../src/api/passkeys";
import { createSessionApi } from "../src/api/session";
import { createPasskeysFlow } from "../src/passkeys-flow";

const passkey = { id: "test-id", created_at: "2030-01-02T03:04:05.000000Z", last_used_at: null };
const refused = (status: number, error: string) => () => Response.json({ error }, { status });
const listed = () => Response.json({ passkeys: [passkey] });
const verification = () => Response.json({ ceremony_id: "verify", options: { publicKey: {} } });
const registration = () => Response.json({ ceremony_id: "register", options: { publicKey: {} } });
const created = () => Response.json(passkey, { status: 201 });
const noContent = () => new Response(null, { status: 204 });
const lost = () => {
  throw new TypeError();
};
const named = (name: string) => () => {
  throw new DOMException("synthetic", name);
};

type Reply = () => Response | Promise<Response>;

function setup(replies: Reply[], supported = true) {
  const requests: string[] = [];
  const fetcher = vi.fn<typeof fetch>(async (url, init) => {
    requests.push(`${init?.method} ${String(url)}`);
    const reply = replies.shift();
    if (!reply) throw new Error("unexpected request");
    return reply();
  });
  const navigate = vi.fn();
  const view = { show: vi.fn(), showList: vi.fn(), showCreate: vi.fn(), closeDialogs: vi.fn() };
  const getCredential = vi.fn(async () => ({}) as AuthenticationResponseJSON);
  const createCredential = vi.fn(async () => ({}) as RegistrationResponseJSON);
  const flow = createPasskeysFlow({
    supported,
    api: createPasskeysApi(fetcher),
    session: createSessionApi(fetcher),
    getCredential,
    createCredential,
    navigate,
    view,
  });
  const shown = () => view.show.mock.lastCall?.[0];
  const panel = () => view.showCreate.mock.lastCall?.[0];
  return { flow, requests, navigate, view, getCredential, createCredential, shown, panel };
}

const LIST = "GET /api/v1/passkeys";
const ADD = "POST /api/v1/passkeys";
const REMOVE = "POST /api/v1/passkeys/test-id/removal";

/** Runs the first click; `replies` answer what comes after the panel opens. */
async function opened(...replies: Reply[]) {
  const page = setup([verification, registration, ...replies]);
  await page.flow.add();
  return page;
}

describe("passkeys flow", () => {
  it("shows the list", async () => {
    const page = setup([listed]);
    await page.flow.load();
    expect(page.view.showList).toHaveBeenLastCalledWith([passkey]);
    expect(page.shown()).toEqual({ name: "ready" });
  });

  it("does nothing when unsupported", async () => {
    const page = setup([], false);
    await page.flow.load();
    expect(page.requests).toEqual([]);
    expect(page.shown()).toEqual({ name: "unsupported" });
  });

  it.each([
    [refused(503, "unavailable"), "list_failed"],
    [lost, "list_failed"],
  ])("reports a failed list read", async (reply, name) => {
    const page = setup([reply]);
    await page.flow.load();
    expect(page.shown()).toEqual({ name });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("leaves when the first read has no session", async () => {
    const page = setup([refused(401, "unauthenticated")]);
    await page.flow.load();
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it("reports InvalidStateError from a confirmation as a failure", async () => {
    const page = setup([verification]);
    page.getCredential.mockImplementationOnce(named("InvalidStateError"));
    await page.flow.add();
    expect(page.shown()).toEqual({ name: "failed", stale: false });
  });

  it("adds in two clicks", async () => {
    const page = await opened(created, listed);
    expect(page.panel()).toBe(true);
    expect(page.createCredential).not.toHaveBeenCalled();
    expect(page.shown()).toEqual({ name: "confirmed", stale: false });
    await page.flow.create();
    expect(page.panel()).toBe(false);
    expect(page.requests).toEqual([`${ADD}/verification`, `${ADD}/options`, ADD, LIST]);
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "added", stale: false }, true);
  });

  it("removes and reads the list again", async () => {
    const page = setup([verification, noContent, listed]);
    await page.flow.remove("test-id");
    expect(page.requests).toEqual([`${ADD}/test-id/verification`, REMOVE, LIST]);
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "removed", stale: false }, true);
  });

  it.each([
    ["NotAllowedError", "cancelled"],
    ["AbortError", "cancelled"],
    ["InvalidStateError", "duplicate"],
    ["UnknownError", "failed"],
  ])("keeps the panel and its ceremony after %s on create", async (error, name) => {
    const page = await opened(created, listed);
    page.createCredential.mockImplementationOnce(named(error));
    await page.flow.create();
    expect(page.shown()).toEqual({ name, stale: false });
    expect(page.panel()).toBe(true);
    await page.flow.create();
    expect(page.requests).toEqual([`${ADD}/verification`, `${ADD}/options`, ADD, LIST]);
  });

  it.each(["add", "remove"] as const)("changes nothing when %s is cancelled", async (action) => {
    const page = setup([verification]);
    page.getCredential.mockImplementationOnce(named("NotAllowedError"));
    await page.flow[action]("test-id");
    expect(page.requests).toHaveLength(1);
    expect(page.shown()).toEqual({ name: "cancelled", stale: false });
  });

  it("forgets the ceremony on Cancel", async () => {
    const page = await opened();
    page.flow.cancelCreate();
    await page.flow.create();
    expect(page.panel()).toBe(false);
    expect(page.createCredential).not.toHaveBeenCalled();
  });

  it.each([
    [refused(403, "passkey_rejected"), "rejected"],
    [refused(503, "unavailable"), "unavailable"],
    [refused(403, "forbidden"), "failed"],
    [refused(500, "internal"), "failed"],
    [lost, "unavailable"],
  ])("reports a refused verification as %#", async (reply, name) => {
    const page = setup([reply]);
    await page.flow.add();
    expect(page.shown()).toEqual({ name, stale: false });
    expect(page.getCredential).not.toHaveBeenCalled();
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it.each([
    [refused(403, "passkey_rejected"), "rejected"],
    [refused(503, "unavailable"), "unavailable"],
  ])("spends the ceremony on a refused finish: %#", async (reply, name) => {
    const page = await opened(reply);
    await page.flow.create();
    await page.flow.create();
    expect(page.shown()).toEqual({ name, stale: false });
    expect(page.panel()).toBe(false);
    expect(page.createCredential).toHaveBeenCalledOnce();
  });

  it.each([lost, refused(500, "internal")])("never resends an add: %#", async (reply) => {
    const page = await opened(reply, listed);
    await page.flow.create();
    expect(page.requests.slice(2)).toEqual([ADD, LIST]);
    expect(page.shown()).toEqual({ name: "outcome_unknown", stale: false });
  });

  it("never resends a removal", async () => {
    const page = setup([verification, lost, listed]);
    await page.flow.remove("test-id");
    expect(page.requests.slice(1)).toEqual([REMOVE, LIST]);
    expect(page.shown()).toEqual({ name: "outcome_unknown", stale: false });
  });

  it.each([
    [409, "last_passkey"],
    [404, "not_found"],
  ])("reads the list after %i %s", async (status, error) => {
    for (const replies of [
      [refused(status, error), listed],
      [verification, refused(status, error), listed],
    ]) {
      const page = setup(replies);
      await page.flow.remove("test-id");
      expect(page.view.showList).toHaveBeenLastCalledWith([passkey]);
      expect(page.shown()).toEqual({ name: error, stale: false });
    }
  });

  it("says the list may be out of date after a success", async () => {
    const page = setup([verification, noContent, refused(503, "unavailable")]);
    await page.flow.remove("test-id");
    expect(page.shown()).toEqual({ name: "removed", stale: true });
  });

  it.each([
    [refused(401, "unauthenticated")],
    [verification, refused(401, "unauthenticated")],
    [verification, noContent, refused(401, "unauthenticated")],
  ])("leaves without a session: %#", async (...replies) => {
    const page = setup(replies);
    await page.flow.remove("test-id");
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it("runs one action at a time", async () => {
    const page = setup([verification, registration]);
    await Promise.all([
      page.flow.add(),
      page.flow.add(),
      page.flow.remove("test-id"),
      page.flow.signOut(),
    ]);
    expect(page.requests).toHaveLength(2);
  });

  it.each([
    [noContent, 1],
    [refused(503, "unavailable"), 0],
  ])("signs out: %#", async (reply, left) => {
    const page = setup([reply]);
    await page.flow.signOut();
    expect(page.navigate).toHaveBeenCalledTimes(left);
    if (!left) expect(page.shown()).toEqual({ name: "sign_out_unconfirmed", stale: false });
  });

  it("closes everything and reloads when restored from the back-forward cache", async () => {
    const page = await opened(listed);
    page.flow.hidden();
    expect(page.panel()).toBe(false);
    expect(page.view.closeDialogs).toHaveBeenCalled();
    await page.flow.restored(false);
    expect(page.requests).toHaveLength(2);
    await page.flow.restored(true);
    expect(page.requests.at(-1)).toBe(LIST);
    await page.flow.create();
    expect(page.createCredential).not.toHaveBeenCalled();
  });
});

type Page = ReturnType<typeof setup>;

/** A step that resolves only when released, after the page was hidden. */
function held<T>(value: () => T) {
  let release = () => {};
  let reached = () => {};
  const waiting = new Promise<void>((resolve) => (reached = resolve));
  const step = () => {
    reached();
    return new Promise<T>((resolve) => (release = () => resolve(Promise.resolve().then(value))));
  };
  return { step, waiting, release: () => release() };
}

async function lateAnswer(page: Page, run: () => Promise<unknown>, gate: ReturnType<typeof held>) {
  const running = run();
  await gate.waiting;
  page.flow.hidden();
  const seen = () =>
    [
      page.requests,
      page.getCredential.mock.calls,
      page.createCredential.mock.calls,
      page.navigate.mock.calls,
      page.view.show.mock.calls,
      page.view.showList.mock.calls,
      page.view.showCreate.mock.calls,
    ].map((list) => list.length);
  const before = seen();
  gate.release();
  await running;
  expect(seen()).toEqual(before);
}

describe("passkeys flow after pagehide", () => {
  const assertion = () => ({}) as AuthenticationResponseJSON;

  it("drops a late list", async () => {
    const gate = held(listed);
    const page = setup([gate.step]);
    await lateAnswer(page, () => page.flow.load(), gate);
  });

  it.each([
    ["verification", (step: Reply) => [step]],
    ["options", (step: Reply) => [verification, step]],
  ])("drops a late %s answer", async (name, replies) => {
    const gate = held(name === "options" ? registration : verification);
    const page = setup(replies(gate.step));
    await lateAnswer(page, () => page.flow.add(), gate);
  });

  it.each([
    ["verification", (step: Reply) => [step]],
    ["finish", (step: Reply) => [verification, step]],
    ["list", (step: Reply) => [verification, noContent, step]],
  ])("drops a late removal %s", async (name, replies) => {
    const gate = held(
      name === "verification" ? verification : name === "finish" ? noContent : listed,
    );
    const page = setup(replies(gate.step));
    await lateAnswer(page, () => page.flow.remove("test-id"), gate);
  });

  it.each(["add", "remove"] as const)("posts nothing for a late %s prompt", async (action) => {
    const gate = held(assertion);
    const page = setup([verification]);
    page.getCredential.mockImplementationOnce(gate.step);
    await lateAnswer(page, () => page.flow[action]("test-id"), gate);
  });

  it("posts nothing for a late created credential", async () => {
    const gate = held(() => ({}) as RegistrationResponseJSON);
    const page = await opened();
    page.createCredential.mockImplementationOnce(gate.step);
    await lateAnswer(page, () => page.flow.create(), gate);
  });

  it("stays quiet when a late prompt fails", async () => {
    const gate = held<AuthenticationResponseJSON>(named("NotAllowedError"));
    const page = setup([verification]);
    page.getCredential.mockImplementationOnce(gate.step);
    await lateAnswer(page, () => page.flow.add(), gate);
  });

  it.each([
    ["finish", (step: Reply) => [step]],
    ["list", (step: Reply) => [created, step]],
  ])("drops a late add %s", async (name, replies) => {
    const gate = held(name === "finish" ? created : listed);
    const page = await opened(...replies(gate.step));
    await lateAnswer(page, () => page.flow.create(), gate);
  });

  it("drops a late sign-out", async () => {
    const gate = held(noContent);
    const page = setup([gate.step]);
    await lateAnswer(page, () => page.flow.signOut(), gate);
  });
});
