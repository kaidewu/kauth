import { describe, expect, it, vi } from "vitest";
import { createAuditApi } from "../src/api/audit";
import { createAuditFlow } from "../src/audit-flow";

const event = (id: number) => ({ id });
const page = (ids: number[], next: number | null) => () =>
  Response.json({ events: ids.map(event), next_before: next });
const refused = (status: number, error: string) => () => Response.json({ error }, { status });
const down = refused(503, "unavailable");

type Reply = () => Response | Promise<Response>;

function setup(...replies: Reply[]) {
  const requests: string[] = [];
  const fetcher = vi.fn<typeof fetch>(async (url) => {
    requests.push(String(url));
    const reply = replies.shift();
    if (!reply) throw new Error("unexpected request");
    return reply();
  });
  const navigate = vi.fn();
  const view = {
    show: vi.fn(),
    showEvents: vi.fn(),
    addEvents: vi.fn(),
    showOlder: vi.fn(),
  };
  const flow = createAuditFlow({ api: createAuditApi(fetcher), navigate, view });
  const shown = () => view.show.mock.lastCall?.[0];
  const listed = () => view.showEvents.mock.lastCall?.[0];
  const more = () => view.showOlder.mock.lastCall?.[0];
  return { flow, requests, navigate, view, shown, listed, more };
}

/** A reply that waits until it is released. */
function held(reply: Reply) {
  let release = () => {};
  const gate = new Promise<void>((resolve) => (release = resolve));
  return { reply: () => gate.then(reply), release: () => release() };
}

describe("audit flow", () => {
  it("reads the first page and appends older ones until the last", async () => {
    const audit = setup(page([3, 2], 2), page([1], null));
    await audit.flow.load();
    expect(audit.listed()).toEqual([event(3), event(2)]);
    expect(audit.shown()).toEqual({ name: "ready" });
    expect(audit.more()).toBe(true);

    await audit.flow.older();
    expect(audit.requests[1]).toBe("/api/v1/audit-events?before=2");
    expect(audit.view.addEvents).toHaveBeenCalledWith([event(1)]);
    expect(audit.shown()).toEqual({ name: "older_added", added: 1 });
    expect(audit.more()).toBe(false);

    await audit.flow.older();
    expect(audit.requests).toHaveLength(2);
  });

  it("filters, keeps the filter for older pages and says when nothing matches", async () => {
    const audit = setup(page([9], 9), page([], null), page([], null));
    await audit.flow.filter("sign_in");
    await audit.flow.older();
    await audit.flow.filter(undefined);
    expect(audit.requests).toEqual([
      "/api/v1/audit-events?operation=sign_in",
      "/api/v1/audit-events?before=9&operation=sign_in",
      "/api/v1/audit-events",
    ]);
    expect(audit.shown()).toEqual({ name: "empty" });
    expect(audit.listed()).toEqual([]);
  });

  it("reports a failed first page", async () => {
    const audit = setup(down);
    await audit.flow.load();
    expect(audit.shown()).toEqual({ name: "list_failed" });
    expect(audit.more()).toBe(false);
  });

  it("keeps the list and the cursor when an older page fails", async () => {
    const audit = setup(page([5], 5), down, page([4], null));
    await audit.flow.load();
    const replaced = audit.view.showEvents.mock.calls.length;
    await audit.flow.older();
    expect(audit.shown()).toEqual({ name: "older_failed" });
    expect(audit.view.showEvents).toHaveBeenCalledTimes(replaced);
    expect(audit.more()).toBe(true);
    await audit.flow.older();
    expect(audit.requests[2]).toBe("/api/v1/audit-events?before=5");
  });

  it.each([
    ["unauthenticated", 401],
    ["forbidden", 403],
  ])("clears the list and leaves on %s", async (error, status) => {
    const audit = setup(page([5], 5), refused(status, error));
    await audit.flow.load();
    await audit.flow.older();
    expect(audit.navigate).toHaveBeenCalledWith("/");
    expect(audit.listed()).toEqual([]);
  });

  it("leaves when the first page is refused", async () => {
    const audit = setup(refused(403, "forbidden"));
    await audit.flow.load();
    expect(audit.navigate).toHaveBeenCalledWith("/");
  });

  it("drops an older page that answers after a new filter", async () => {
    const late = held(page([4], 4));
    const audit = setup(page([5], 5), late.reply, page([2], 2), page([1], null));
    await audit.flow.load();
    const older = audit.flow.older();
    await audit.flow.filter("sign_in");
    late.release();
    await older;
    expect(audit.view.addEvents).not.toHaveBeenCalled();
    expect(audit.listed()).toEqual([event(2)]);
    await audit.flow.older();
    expect(audit.requests[3]).toBe("/api/v1/audit-events?before=2&operation=sign_in");
  });

  it("sends one older request at a time", async () => {
    const slow = held(page([4], 4));
    const audit = setup(page([5], 5), slow.reply);
    await audit.flow.load();
    const first = audit.flow.older();
    await audit.flow.older();
    slow.release();
    await first;
    expect(audit.requests).toHaveLength(2);
  });

  it("clears on pagehide, drops the late answer and reads again when restored", async () => {
    const late = held(page([5], null));
    const audit = setup(late.reply, page([6], null));
    const pending = audit.flow.filter("sign_in");
    audit.flow.hidden();
    late.release();
    await pending;
    expect(audit.listed()).toEqual([]);

    await audit.flow.restored(false);
    expect(audit.requests).toHaveLength(1);
    await audit.flow.restored(true);
    expect(audit.requests[1]).toBe("/api/v1/audit-events?operation=sign_in");
    expect(audit.listed()).toEqual([event(6)]);
  });
});
