import { describe, expect, it, vi } from "vitest";
import { createSignOutApi } from "../src/api/sign-out";
import { createSignOutFlow, takeRequest } from "../src/sign-out-flow";

const answer = (body: object) => () => Response.json(body);
const confirm = answer({ outcome: "confirm", username: "ada" });
const signedOut = answer({ outcome: "signed_out", return_to: null });
const returning = answer({ outcome: "signed_out", return_to: "https://wiki.kauth.test?state=s1" });
const unavailable = () => Response.json({ error: "unavailable" }, { status: 503 });
const lost = () => {
  throw new TypeError();
};

type Reply = () => Response | Promise<Response>;

function setup(...replies: Reply[]) {
  const sent: unknown[] = [];
  const fetcher = vi.fn<typeof fetch>(async (url, init) => {
    expect([init?.method, url, init?.credentials]).toEqual([
      "POST",
      "/api/v1/sign-out",
      "same-origin",
    ]);
    sent.push(JSON.parse(String(init?.body)));
    const reply = replies.shift();
    if (!reply) throw new Error("unexpected request");
    return reply();
  });
  const navigate = vi.fn();
  const view = { show: vi.fn() };
  const flow = createSignOutFlow({
    request: "cmVxdWVzdA",
    api: createSignOutApi(fetcher),
    navigate,
    view,
  });
  const shown = () => view.show.mock.lastCall?.[0];
  const names = () => view.show.mock.calls.map(([state]) => state.name);
  const confirmed = () => sent.map((body) => (body as { confirmed: boolean }).confirmed);
  return { flow, sent, navigate, view, shown, names, confirmed };
}

describe("sign-out flow", () => {
  it("asks without a confirmation, and confirms only on demand", async () => {
    const page = setup(confirm, signedOut);
    await page.flow.load();
    expect(page.sent).toEqual([{ request: "cmVxdWVzdA", confirmed: false }]);
    expect(page.shown()).toEqual({ name: "confirm", username: "ada" });
    await page.flow.confirm();
    expect(page.confirmed()).toEqual([false, true]);
    expect(page.names()).toEqual(["working", "confirm", "working", "signed_out"]);
  });

  it("keeps the session without a call when declined", async () => {
    const page = setup(confirm);
    await page.flow.load();
    page.flow.stay();
    expect(page.shown()).toEqual({ name: "kept" });
    expect(page.sent).toHaveLength(1);
  });

  it("leaves for the return address, and stays working until it does", async () => {
    const page = setup(returning);
    await page.flow.load();
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("https://wiki.kauth.test?state=s1");
    expect(page.names()).toEqual(["working"]);
    await page.flow.confirm();
    expect(page.sent).toHaveLength(1);
  });

  it.each([unavailable, lost])("never says signed out after a failure", async (failure) => {
    const page = setup(confirm, failure, signedOut);
    await page.flow.load();
    await page.flow.confirm();
    expect(page.shown()).toEqual({ name: "sign_out_unconfirmed" });
    expect(page.names()).not.toContain("signed_out");
    expect(page.navigate).not.toHaveBeenCalled();
    await page.flow.retry();
    expect(page.confirmed()).toEqual([false, true, true]);
    expect(page.shown()).toEqual({ name: "signed_out" });
  });

  it("makes one call at a time", async () => {
    let release: (response: Response) => void = () => {};
    const page = setup(() => new Promise((resolve) => (release = resolve)));
    const first = page.flow.load();
    await page.flow.confirm();
    await page.flow.retry();
    page.flow.stay();
    expect(page.sent).toHaveLength(1);
    expect(page.shown()).toEqual({ name: "working" });
    release(confirm());
    await first;
  });

  it("asks again without a confirmation when restored from the back/forward cache", async () => {
    const page = setup(confirm, signedOut, confirm);
    await page.flow.load();
    await page.flow.confirm();
    await page.flow.restored(false);
    expect(page.sent).toHaveLength(2);
    await page.flow.restored(true);
    expect(page.confirmed()).toEqual([false, true, false]);
    expect(page.shown()).toEqual({ name: "confirm", username: "ada" });
  });

  it("is not stuck after a restore during a call, and drops the old answer", async () => {
    let release: (response: Response) => void = () => {};
    const page = setup(confirm, () => new Promise((resolve) => (release = resolve)), confirm);
    await page.flow.load();
    const old = page.flow.confirm();
    await page.flow.restored(true);
    release(returning());
    await old;
    expect(page.shown()).toEqual({ name: "confirm", username: "ada" });
    expect(page.navigate).not.toHaveBeenCalled();
  });

  it("is not stuck after a restore of a page that left for its return address", async () => {
    const page = setup(returning, confirm);
    await page.flow.load();
    await page.flow.restored(true);
    expect(page.shown()).toEqual({ name: "confirm", username: "ada" });
  });
});

describe("taking the request", () => {
  it("removes the query from the address and the request from the document", () => {
    const meta = { content: "cmVxdWVzdA", remove: vi.fn() };
    const history = { replaceState: vi.fn() };
    expect(takeRequest(meta, { pathname: "/oidc/logout" }, history)).toBe("cmVxdWVzdA");
    expect(history.replaceState).toHaveBeenCalledExactlyOnceWith(null, "", "/oidc/logout");
    expect(meta.remove).toHaveBeenCalledOnce();
  });

  it("asks with an empty request when the page has none", () => {
    const history = { replaceState: vi.fn() };
    expect(takeRequest(null, { pathname: "/oidc/logout" }, history)).toBe("");
  });
});
