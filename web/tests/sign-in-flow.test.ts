import { describe, expect, it, vi } from "vitest";
import { createSessionApi } from "../src/api/session";
import { createSignInFlow, isSupported, resumeTarget } from "../src/sign-in-flow";

const admin = { username: "test-admin", is_administrator: true };
const member = { username: "test-member", is_administrator: false };
const options = () => Response.json({ options: { publicKey: {} } });
const ok = (body: object) => Response.json(body);
const refused = (status: number, error: string) => Response.json({ error }, { status });
const anonymous = () => refused(401, "unauthenticated");
const ended = () => new Response(null, { status: 204 });

function setup(replies: (Response | Error)[], supported = true, resume?: string) {
  const fetcher = vi.fn<typeof fetch>(async () => {
    const reply = replies.shift() ?? new Error("unexpected request");
    if (reply instanceof Error) throw reply;
    return reply;
  });
  const getCredential = vi.fn(async () => ({ id: "credential" }) as AuthenticationResponseJSON);
  const navigate = vi.fn();
  const view = { show: vi.fn() };
  const flow = createSignInFlow({
    supported,
    api: createSessionApi(fetcher),
    getCredential,
    navigate,
    resume,
    view,
  });
  const submit = () => flow.signIn("test-admin");
  const shown = () => view.show.mock.lastCall?.[0];
  const paths = () => fetcher.mock.calls.map(([path]) => path);
  return { flow, fetcher, getCredential, navigate, view, submit, shown, paths };
}

describe("page load", () => {
  it("does not read the session in an unsupported browser", async () => {
    const page = setup([], false);
    await page.flow.load();
    expect(page.shown()).toEqual({ name: "unsupported" });
    expect(page.fetcher).not.toHaveBeenCalled();
  });

  it.each([
    [anonymous(), { name: "form" }],
    [ok(admin), { name: "signed_in", session: admin }],
    [refused(503, "unavailable"), { name: "unchecked" }],
  ])("shows the state of the session", async (reply, state) => {
    const page = setup([reply]);
    await page.flow.load();
    expect(page.shown()).toEqual(state);
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("reads again only when restored from the back-forward cache", async () => {
    const page = setup([ok(admin), anonymous()]);
    await page.flow.load();
    await page.flow.restored(false);
    expect(page.fetcher).toHaveBeenCalledOnce();
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "form" });
  });
});

describe("sign-in", () => {
  it("sends an administrator to the console once", async () => {
    const page = setup([options(), ok(admin)]);
    await Promise.all([page.submit(), page.submit()]);
    expect(page.fetcher).toHaveBeenCalledTimes(2);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/console");
  });

  it("keeps a non-administrator on the page", async () => {
    const page = setup([options(), ok(member)]);
    await page.submit();
    expect(page.shown()).toEqual({ name: "signed_in", session: member, notice: "completed" });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it.each(["NotAllowedError", "AbortError"])("retries after %s", async (name) => {
    const page = setup([options(), options(), ok(member)]);
    page.getCredential.mockRejectedValueOnce(new DOMException("", name));
    await page.submit();
    expect(page.view.show).toHaveBeenLastCalledWith({ name: "form", notice: "cancelled" }, true);
    expect(page.fetcher).toHaveBeenCalledOnce();
    await page.submit();
    expect(page.shown()).toEqual({ name: "signed_in", session: member, notice: "completed" });
  });

  it.each([
    ["rejected", refused(403, "sign_in_rejected")],
    ["unavailable", refused(503, "unavailable")],
    ["unavailable", new TypeError()],
    ["failed", refused(500, "internal")],
  ])("shows %s when the options request fails", async (notice, reply) => {
    const page = setup([reply]);
    await page.submit();
    expect(page.shown()).toEqual({ name: "form", notice });
    expect(page.getCredential).not.toHaveBeenCalled();
  });

  it.each([
    ["rejected", refused(403, "sign_in_rejected")],
    ["unavailable", refused(503, "unavailable")],
  ])("shows %s when the finish request is refused", async (notice, reply) => {
    const page = setup([options(), reply]);
    await page.submit();
    expect(page.shown()).toEqual({ name: "form", notice });
  });
});

describe("lost answer", () => {
  it.each([
    [anonymous(), { name: "form", notice: "lost_answer" }],
    [ok(member), { name: "signed_in", session: member, notice: "completed" }],
    [new TypeError(), { name: "unchecked" }],
  ])("reads the session and never resends the credential", async (read, state) => {
    const page = setup([options(), new TypeError(), read]);
    await page.submit();
    expect(page.shown()).toEqual(state);
    expect(page.paths()).toEqual([
      "/api/v1/sign-in/options",
      "/api/v1/sign-in/credential",
      "/api/v1/session",
    ]);
  });
});

describe("sign-out", () => {
  it("leaves after 204", async () => {
    const page = setup([ok(member), ended()]);
    await page.flow.load();
    await page.flow.signOut();
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
  });

  it.each([refused(503, "unavailable"), new TypeError(), ok({})])(
    "stays and allows a retry when unconfirmed",
    async (reply) => {
      const page = setup([ok(member), reply, ended()]);
      await page.flow.load();
      await page.flow.signOut();
      expect(page.shown()).toMatchObject({ notice: "sign_out_unconfirmed" });
      expect(page.navigate).not.toHaveBeenCalled();
      await page.flow.signOut();
      expect(page.navigate).toHaveBeenCalledWith("/");
    },
  );
});

describe("resume of an authorization request", () => {
  const resume = "/oidc/authorize?state=test-state";
  const resuming = (replies: (Response | Error)[], supported = true) =>
    setup(replies, supported, resume);

  it.each([
    ["/oidc/authorize", "?state=s", "/oidc/authorize?state=s"],
    ["/", "?state=s", undefined],
    ["/oidc/authorize/", "", undefined],
  ])("targets only the exact path (%s)", (pathname, search, target) => {
    expect(resumeTarget({ pathname, search })).toBe(target);
  });

  it("shows the form without reading the session, also when restored", async () => {
    const page = resuming([]);
    await page.flow.load();
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "form" });
    expect(page.fetcher).not.toHaveBeenCalled();
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("still rejects an unsupported browser", async () => {
    const page = resuming([], false);
    await page.flow.load();
    expect(page.shown()).toEqual({ name: "unsupported" });
  });

  it.each([admin, member])("goes back to the request after sign-in ($username)", async (user) => {
    const page = resuming([options(), ok(user)]);
    await page.submit();
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith(resume);
  });

  it.each([
    [[refused(403, "sign_in_rejected")]],
    [[refused(503, "unavailable")]],
    [[options(), refused(403, "sign_in_rejected")]],
    [[options(), new TypeError(), anonymous()]],
  ])("stays after a failed sign-in", async (replies) => {
    const page = resuming(replies);
    await page.submit();
    expect(page.shown()).toMatchObject({ name: "form" });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("stays after a cancelled prompt", async () => {
    const page = resuming([options()]);
    page.getCredential.mockRejectedValueOnce(new DOMException("", "NotAllowedError"));
    await page.submit();
    expect(page.shown()).toEqual({ name: "form", notice: "cancelled" });
    expect(page.navigate).not.toHaveBeenCalled();
  });
});

describe("browser support", () => {
  const complete = {
    PublicKeyCredential: {
      parseRequestOptionsFromJSON: () => {},
      prototype: { toJSON: () => {} },
    },
    navigator: { credentials: { get: () => {} } },
  };

  it("accepts a browser with the native JSON helpers", () => {
    expect(isSupported(complete)).toBe(true);
  });

  it.each([
    ["PublicKeyCredential", { ...complete, PublicKeyCredential: undefined }],
    ["the parser", { ...complete, PublicKeyCredential: { prototype: { toJSON: 1 } } }],
    ["toJSON", { ...complete, PublicKeyCredential: { parseRequestOptionsFromJSON: () => {} } }],
    ["navigator.credentials.get", { ...complete, navigator: {} }],
  ])("rejects a browser without %s", (_name, scope) => {
    expect(isSupported(scope)).toBe(false);
  });
});
