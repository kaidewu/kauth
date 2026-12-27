import { describe, expect, it, vi } from "vitest";
import { createApplicationsApi } from "../src/api/applications";
import { createGroupsApi } from "../src/api/groups";
import { createApplicationsFlow } from "../src/applications-flow";

const application = {
  client_id: "a1",
  name: "wiki",
  callbacks: ["https://wiki.kauth.test/cb"],
  sign_out_addresses: ["https://wiki.kauth.test"],
};
const registration = { application, client_secret: "invented-secret" };

const list = () => Response.json({ applications: [application] });
const registered = () => Response.json(registration, { status: 201 });
const refused = (status: number, error: string) => () => Response.json({ error }, { status });
const lost = () => {
  throw new TypeError();
};

type Reply = () => Response | Promise<Response>;

function setup(...replies: Reply[]) {
  const requests: string[] = [];
  const bodies: unknown[] = [];
  const fetcher = vi.fn<typeof fetch>(async (url, init) => {
    requests.push(`${init?.method} ${String(url)}`);
    if (init?.body) bodies.push(JSON.parse(String(init.body)));
    const reply = replies.shift();
    if (!reply) throw new Error("unexpected request");
    return reply();
  });
  const navigate = vi.fn();
  const view = {
    show: vi.fn(),
    showApplications: vi.fn(),
    showResult: vi.fn(),
    showGroups: vi.fn(),
    focusGroups: vi.fn(),
    resetForm: vi.fn(),
    renameResult: vi.fn(),
  };
  const flow = createApplicationsFlow({
    api: createApplicationsApi(fetcher),
    groups: createGroupsApi(fetcher),
    navigate,
    view,
  });
  const register = () => flow.register("wiki", "https://wiki.kauth.test/cb");
  const shown = () => view.show.mock.lastCall?.[0];
  const result = () => view.showResult.mock.lastCall?.[0];
  const panel = () => view.showGroups.mock.lastCall?.[0];
  return { flow, register, requests, bodies, replies, navigate, view, shown, result, panel };
}

const GET = "GET /api/v1/applications";
const POST = "POST /api/v1/applications";

describe("applications flow", () => {
  it("shows the list", async () => {
    const page = setup(list);
    await page.flow.load();
    expect(page.view.showApplications).toHaveBeenLastCalledWith([application]);
    expect(page.shown()).toEqual({ name: "ready" });
  });

  it.each([refused(503, "unavailable"), lost])("reports a failed list read", async (reply) => {
    const page = setup(reply);
    await page.flow.load();
    expect(page.shown()).toEqual({ name: "list_failed" });
  });

  it.each([
    refused(401, "unauthenticated"),
    refused(403, "forbidden"),
  ])("leaves when the first read or the registration is refused", async (reply) => {
    for (const act of ["load", "register"] as const) {
      const page = setup(reply);
      await (act === "load" ? page.flow.load() : page.register());
      expect(page.navigate).toHaveBeenCalledWith("/");
      expect(page.requests).toHaveLength(1);
    }
  });

  it("splits, trims and drops empty callback lines", async () => {
    const page = setup(registered, list);
    await page.flow.register("wiki", "  https://a.kauth.test/cb \r\n\n\thttps://b.kauth.test/cb\n");
    expect(page.bodies).toEqual([
      {
        name: "wiki",
        callbacks: ["https://a.kauth.test/cb", "https://b.kauth.test/cb"],
        sign_out_addresses: [],
      },
    ]);
  });

  it("splits the sign-out lines the same way at registration", async () => {
    const page = setup(registered, list);
    await page.flow.register("wiki", "https://a.kauth.test/cb", " https://a.kauth.test \n\n");
    expect(page.bodies).toMatchObject([{ sign_out_addresses: ["https://a.kauth.test"] }]);
  });

  it("shows the secret before the list read answers", async () => {
    let answer: (response: Response) => void = () => {};
    const page = setup(registered, () => new Promise((resolve) => (answer = resolve)));
    const done = page.register();
    await vi.waitFor(() => expect(page.requests).toEqual([POST, GET]));
    expect(page.result()).toEqual(registration);
    expect(page.view.resetForm).toHaveBeenCalledOnce();
    answer(list());
    await done;
    expect(page.shown()).toEqual({ name: "registered", stale: false });
  });

  it.each([
    refused(401, "unauthenticated"),
    refused(403, "forbidden"),
    refused(503, "unavailable"),
    lost,
  ])("keeps the secret and stays when the list read after a registration fails", async (reply) => {
    const page = setup(registered, reply);
    await page.register();
    expect(page.navigate).not.toHaveBeenCalled();
    expect(page.result()).toEqual(registration);
    expect(page.shown()).toEqual({ name: "registered", stale: true });
    expect(page.view.showApplications).not.toHaveBeenCalled();
  });

  it.each([
    [[refused(409, "application_name_taken")], "application_name_taken"],
    [[refused(400, "invalid_request")], "invalid_request"],
    [[refused(503, "unavailable")], "unavailable"],
    [[lost, list], "outcome_unknown"],
    [[refused(500, "internal"), refused(401, "unauthenticated")], "outcome_unknown"],
  ])("keeps an earlier secret and the input: %#", async (replies, name) => {
    const page = setup(registered, list);
    await page.register();
    page.requests.length = 0;
    page.replies.push(...replies);
    await page.register();
    expect(page.requests).toEqual([POST, GET].slice(0, replies.length));
    expect(page.result()).toEqual(registration);
    expect(page.navigate).not.toHaveBeenCalled();
    expect(page.view.resetForm).toHaveBeenCalledOnce();
    expect(page.shown()).toMatchObject({ name });
  });

  it("ignores a second submit while busy", async () => {
    const page = setup(registered, list);
    await Promise.all([page.register(), page.register()]);
    expect(page.requests).toEqual([POST, GET]);
  });

  it("clears the secret when hidden and drops a late answer", async () => {
    const page = setup(registered);
    const done = page.register();
    page.flow.hidden();
    await done;
    expect(page.view.showResult.mock.calls).toEqual([[]]);
    expect(page.requests).toEqual([POST]);
  });

  it("loads again only when restored from the cache", async () => {
    const page = setup(list);
    await page.flow.restored(false);
    expect(page.requests).toEqual([]);
    await page.flow.restored(true);
    expect(page.requests).toEqual([GET]);
    expect(page.shown()).toEqual({ name: "ready" });
  });
});

const [inside, outside] = [
  { id: "g1", name: "editors" },
  { id: "g2", name: "viewers" },
];
const allowed = () => Response.json({ groups: [inside] });
const every = () => Response.json({ groups: [inside, outside] });
const done = () => new Response(null, { status: 204 });
const gone = refused(404, "not_found");
const down = refused(503, "unavailable");

const OPEN = [`GET /api/v1/applications/a1/groups`, "GET /api/v1/groups"];
const PUT = "PUT /api/v1/applications/a1/groups/g2";
const DELETE = "DELETE /api/v1/applications/a1/groups/g1";

/** Opens the panel, optionally after a registration; `replies` answer what comes after. */
async function opened(secret: boolean, ...replies: Reply[]) {
  const page = setup(...(secret ? [registered, list] : []), allowed, every, ...replies);
  if (secret) await page.register();
  await page.flow.open(application);
  page.requests.length = 0;
  return page;
}

describe("allowed groups panel", () => {
  it("offers exactly the groups that are not allowed yet", async () => {
    const page = setup(allowed, every);
    await page.flow.open(application);
    expect(page.requests).toEqual(OPEN);
    expect(page.panel()).toEqual({ application, allowed: [inside], candidates: [outside] });
    expect(page.view.focusGroups).toHaveBeenCalledOnce();
    expect(page.shown()).toEqual({ name: "ready" });
  });

  it.each([
    [down, every],
    [allowed, lost],
  ])("shows no panel when either read fails: %#", async (first, second) => {
    const page = setup(first, second);
    await page.flow.open(application);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "groups_failed", stale: false });
  });

  it.each([
    ["group_allowed", PUT, (page: ReturnType<typeof setup>) => page.flow.allowGroup("g2")],
    ["group_removed", DELETE, (page: ReturnType<typeof setup>) => page.flow.removeGroup("g1")],
  ])("changes and reads the panel again: %s", async (name, request, act) => {
    const page = await opened(false, done, allowed, every);
    await act(page);
    expect(page.requests).toEqual([request, ...OPEN]);
    expect(page.shown()).toEqual({ name, stale: false });
    page.replies.push(done, down, every);
    await act(page);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: `${name}_unread`, stale: false });
  });

  it("does not read again when unavailable", async () => {
    const page = await opened(false, down);
    await page.flow.allowGroup("g2");
    expect(page.requests).toEqual([PUT]);
    expect(page.panel()).toBeDefined();
    expect(page.shown()).toEqual({ name: "unavailable", stale: false });
  });

  it("reads again and never resends after an unknown outcome", async () => {
    const page = await opened(false, lost, allowed, every);
    await page.flow.allowGroup("g2");
    expect(page.requests).toEqual([PUT, ...OPEN]);
    expect(page.shown()).toEqual({ name: "change_unknown", stale: false });
  });

  it("reads the applications again when the application or group is gone", async () => {
    const page = await opened(false, gone, list);
    await page.flow.allowGroup("g2");
    expect(page.requests).toEqual([PUT, GET]);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "not_found", stale: false });
  });

  it("reads the applications again when a panel read finds nothing", async () => {
    const opening = setup(gone, every, list);
    await opening.flow.open(application);
    expect(opening.requests).toEqual([...OPEN, GET]);
    expect(opening.shown()).toEqual({ name: "not_found", stale: false });

    const changing = await opened(false, done, gone, every, list);
    await changing.flow.allowGroup("g2");
    expect(changing.requests).toEqual([PUT, ...OPEN, GET]);
    expect(changing.panel()).toBeUndefined();
    expect(changing.shown()).toEqual({ name: "not_found", stale: false });
  });

  const out = refused(401, "unauthenticated");
  const forbidden = refused(403, "forbidden");
  const refusals: [string, Reply[]][] = [
    ["the change", [out]],
    ["the change, forbidden", [forbidden]],
    ["the first panel read", [done, out, every]],
    ["the second panel read", [done, allowed, forbidden]],
    ["the read after an unknown outcome", [lost, out, every]],
    ["the list read after not_found", [gone, forbidden]],
  ];

  it.each(refusals)("leaves on a refusal of %s", async (_name, replies) => {
    const page = await opened(false, ...replies);
    await page.flow.allowGroup("g2");
    expect(page.navigate).toHaveBeenCalledWith("/");
    expect(page.panel()).toBeUndefined();
  });

  it.each(refusals)("keeps the secret and stays on a refusal of %s", async (_name, replies) => {
    const page = await opened(true, ...replies);
    await page.flow.allowGroup("g2");
    expect(page.navigate).not.toHaveBeenCalled();
    expect(page.result()).toEqual(registration);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "signed_out", stale: false });
    page.replies.push(allowed, every);
    await page.flow.open(application);
    expect(page.panel()).toBeDefined();
  });

  it.each([out, forbidden])("handles a refused open with and without a secret", async (reply) => {
    const without = setup(reply, every);
    await without.flow.open(application);
    expect(without.navigate).toHaveBeenCalledWith("/");

    const withSecret = setup(registered, list, allowed, reply);
    await withSecret.register();
    await withSecret.flow.open(application);
    expect(withSecret.navigate).not.toHaveBeenCalled();
    expect(withSecret.result()).toEqual(registration);
    expect(withSecret.shown()).toEqual({ name: "signed_out", stale: false });
  });

  it("never touches the result when opening or changing", async () => {
    const page = await opened(true, done, allowed, every);
    const calls = page.view.showResult.mock.calls.length;
    await page.flow.allowGroup("g2");
    expect(page.view.showResult.mock.calls).toHaveLength(calls);
    expect(page.requests).toEqual([PUT, ...OPEN]);
  });

  it("closes the panel when hidden and drops a late answer", async () => {
    const page = await opened(false, done);
    const change = page.flow.allowGroup("g2");
    page.flow.hidden();
    await change;
    expect(page.requests).toEqual([PUT]);
    expect(page.panel()).toBeUndefined();
  });

  it.each([out, forbidden, lost])("never leaves or speaks from a failed preview", async (reply) => {
    const page = setup(registered, list, reply, every);
    expect(await page.register()).toEqual(application);
    const said = page.view.show.mock.calls.length;
    await page.flow.preview(application);
    expect(page.navigate).not.toHaveBeenCalled();
    expect(page.result()).toEqual(registration);
    expect(page.view.show).toHaveBeenCalledTimes(said);
    expect(page.panel()).toBeUndefined();
  });

  it("previews without taking the focus", async () => {
    const page = setup(allowed, every);
    await page.flow.preview(application);
    expect(page.panel()).toMatchObject({ application });
    expect(page.view.focusGroups).not.toHaveBeenCalled();
  });
});

const EDIT = "PUT /api/v1/applications/a1";
const RENEW = "POST /api/v1/applications/a1/secret";
// The answer differs from what was typed, as a normalized name does.
const saved = { ...application, name: "handbook" };
const edited = () => Response.json(saved);
const renewal = { application, client_secret: "invented-new-secret" };
const renewed = () => Response.json(renewal);
const other = {
  client_id: "b2",
  name: "docs",
  callbacks: ["https://docs.kauth.test/cb"],
  sign_out_addresses: [],
};
const out = refused(401, "unauthenticated");
const forbidden = refused(403, "forbidden");
const broken = refused(500, "internal");
const save = (page: ReturnType<typeof setup>) =>
  page.flow.edit("Handbook", " https://wiki.kauth.test/cb \n\n", " https://wiki.kauth.test\n");

/** A secret of `a1` is shown and the panel of another application is open. */
async function onAnother(...replies: Reply[]) {
  const page = setup(registered, list, allowed, every, ...replies);
  await page.register();
  await page.flow.open(other);
  page.requests.length = 0;
  return page;
}

describe("edit", () => {
  it("sends the form with its addresses, and draws the answer", async () => {
    const page = await opened(true, edited, list, allowed, every);
    page.bodies.length = 0;
    await save(page);
    expect(page.requests).toEqual([EDIT, GET, ...OPEN]);
    expect(page.bodies).toEqual([
      {
        name: "Handbook",
        callbacks: ["https://wiki.kauth.test/cb"],
        sign_out_addresses: ["https://wiki.kauth.test"],
      },
    ]);
    expect(page.view.renameResult).toHaveBeenCalledExactlyOnceWith("handbook");
    expect(page.panel()).toMatchObject({ application: saved });
    expect(page.result()).toEqual(registration);
    expect(page.shown()).toEqual({ name: "edited", stale: false });
  });

  it("leaves the name of another application's secret alone", async () => {
    const page = await onAnother(edited, list, allowed, every);
    await save(page);
    expect(page.view.renameResult).not.toHaveBeenCalled();
  });

  it.each([
    [[down]],
    [[out]],
    [[list, gone, every]],
    [[list, down, every]],
    [[list, out, every]],
  ])("closes the panel and keeps the secret when a read after saving fails: %#", async (reads) => {
    const page = await opened(true, edited, ...reads);
    await save(page);
    expect(page.panel()).toBeUndefined();
    expect(page.result()).toEqual(registration);
    expect(page.navigate).not.toHaveBeenCalled();
    expect(page.shown()).toEqual({ name: "edited", stale: true });
  });

  it.each([
    [409, "application_name_taken"],
    [400, "invalid_request"],
  ])("keeps the panel and reads nothing on %i", async (status, error) => {
    const page = await opened(false, refused(status, error));
    await save(page);
    expect(page.requests).toEqual([EDIT]);
    expect(page.panel()).toBeDefined();
    expect(page.shown()).toEqual({ name: error, stale: false });
  });

  it.each([down, broken, lost])("reads the list again when the outcome is unknown: %#", async (reply) => {
    const page = await opened(true, reply, list);
    await save(page);
    expect(page.requests).toEqual([EDIT, GET]);
    expect(page.panel()).toBeUndefined();
    expect(page.result()).toEqual(registration);
    expect(page.shown()).toEqual({ name: "change_unknown", stale: false });
  });

  it("reads the list again when the application is gone", async () => {
    const page = await opened(false, gone, list);
    await save(page);
    expect(page.requests).toEqual([EDIT, GET]);
    expect(page.shown()).toEqual({ name: "not_found", stale: false });
  });

  it.each([
    [[out]],
    [[forbidden]],
    [[down, out]],
  ])("is signed out, keeping a shown secret: %#", async (replies) => {
    const without = await opened(false, ...replies);
    await save(without);
    expect(without.navigate).toHaveBeenCalledWith("/");
    const withSecret = await opened(true, ...replies);
    await save(withSecret);
    expect(withSecret.navigate).not.toHaveBeenCalled();
    expect(withSecret.result()).toEqual(registration);
    expect(withSecret.shown()).toEqual({ name: "signed_out", stale: false });
  });

  it("sends one request for a double submit", async () => {
    const page = await opened(false, edited, list, allowed, every);
    await Promise.all([save(page), save(page)]);
    expect(page.requests).toEqual([EDIT, GET, ...OPEN]);
  });
});

describe("secret renewal", () => {
  it("shows the new secret, reads nothing and keeps the panel", async () => {
    const page = await opened(false, renewed);
    await page.flow.renewSecret();
    expect(page.requests).toEqual([RENEW]);
    expect(page.result()).toEqual(renewal);
    expect(page.panel()).toBeDefined();
    expect(page.shown()).toEqual({ name: "secret_renewed", stale: false });
    // The renewed secret now counts as shown: a refusal must not destroy it.
    page.replies.push(out);
    await page.flow.renewSecret();
    expect(page.navigate).not.toHaveBeenCalled();
    expect(page.shown()).toEqual({ name: "signed_out", stale: false });
  });

  it.each([down, broken, lost])("cannot tell whether the old secret works: %#", async (reply) => {
    const page = await opened(true, reply);
    await page.flow.renewSecret();
    expect(page.requests).toEqual([RENEW]);
    expect(page.panel()).toBeDefined();
    expect(page.result()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "secret_unknown", stale: false });
  });

  it.each([down, lost])("keeps the secret of another application: %#", async (reply) => {
    const page = await onAnother(reply);
    await page.flow.renewSecret();
    expect(page.result()).toEqual(registration);
    expect(page.shown()).toEqual({ name: "secret_unknown", stale: false });
  });

  it.each([
    [[down, list]],
    [[gone, list]],
    [[out]],
    [[forbidden]],
  ])("an edit of another application never removes a secret: %#", async (replies) => {
    const page = await onAnother(...replies);
    await save(page);
    expect(page.result()).toEqual(registration);
  });

  it.each([
    [[gone, list], "not_found"],
    [[out], "signed_out"],
    [[forbidden], "signed_out"],
  ])("handles a refused renewal as any change: %#", async (replies, name) => {
    const page = await opened(true, ...replies);
    await page.flow.renewSecret();
    expect(page.result()).toEqual(registration);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name, stale: false });
  });

  it("sends one request for a double submit", async () => {
    const page = await opened(false, renewed);
    await Promise.all([page.flow.renewSecret(), page.flow.renewSecret()]);
    expect(page.requests).toEqual([RENEW]);
  });

  it("says after a restore that a hidden renewal has no answer", async () => {
    const page = await opened(false, renewed);
    const renewing = page.flow.renewSecret();
    page.flow.hidden();
    await renewing;
    expect(page.view.showResult).not.toHaveBeenCalledWith(renewal);
    page.replies.push(down);
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "list_failed" });
    page.replies.push(list);
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "secret_unknown" });
    page.replies.push(list);
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "ready" });
  });

  it("says nothing after a restore when the renewal was answered", async () => {
    const page = await opened(false, renewed, list);
    await page.flow.renewSecret();
    page.flow.hidden();
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "ready" });
  });
});

describe("delete", () => {
  const REMOVE = "DELETE /api/v1/applications/a1";

  it.each([
    [done, "deleted"],
    [gone, "not_found"],
  ])("closes the panel, drops the own secret and reads the list: %#", async (reply, name) => {
    const page = await opened(true, reply, list);
    await page.flow.remove();
    expect(page.requests).toEqual([REMOVE, GET]);
    expect(page.panel()).toBeUndefined();
    expect(page.result()).toBeUndefined();
    expect(page.shown()).toEqual({ name, stale: false });
  });

  it.each([done, gone])("keeps the secret of another application: %#", async (reply) => {
    const page = await onAnother(reply, list);
    await page.flow.remove();
    expect(page.requests).toEqual(["DELETE /api/v1/applications/b2", GET]);
    expect(page.result()).toEqual(registration);
  });

  it.each([out, forbidden, down, lost])(
    "stays, stale, when the list read after deleting fails: %#",
    async (reply) => {
      const page = await opened(false, done, reply);
      await page.flow.remove();
      expect(page.navigate).not.toHaveBeenCalled();
      expect(page.shown()).toEqual({ name: "deleted", stale: true });
    },
  );

  it.each([out, forbidden])("is signed out, keeping a shown secret: %#", async (reply) => {
    const without = await opened(false, reply);
    await without.flow.remove();
    expect(without.navigate).toHaveBeenCalledWith("/");
    const withSecret = await opened(true, reply);
    await withSecret.flow.remove();
    expect(withSecret.navigate).not.toHaveBeenCalled();
    expect(withSecret.result()).toEqual(registration);
    expect(withSecret.shown()).toEqual({ name: "signed_out", stale: false });
  });

  it.each([down, broken, lost])(
    "reads the list again and keeps the secret when the outcome is unknown: %#",
    async (reply) => {
      const page = await opened(true, reply, list);
      await page.flow.remove();
      expect(page.requests).toEqual([REMOVE, GET]);
      expect(page.panel()).toBeUndefined();
      expect(page.result()).toEqual(registration);
      expect(page.shown()).toEqual({ name: "change_unknown", stale: false });
    },
  );

  it("sends one request for a double submit, and none without a panel", async () => {
    const page = await opened(false, done, list);
    await Promise.all([page.flow.remove(), page.flow.remove()]);
    await page.flow.remove();
    expect(page.requests).toEqual([REMOVE, GET]);
  });
});
