import { describe, expect, it, vi } from "vitest";
import { createAccountsApi } from "../src/api/accounts";
import { createApplicationsApi } from "../src/api/applications";
import { createAuditApi } from "../src/api/audit";
import { createGroupsApi } from "../src/api/groups";
import { createAuditFlow } from "../src/audit-flow";
import type { AuditSubject } from "../src/types/audit";

const event = (id: number) => ({ id });
const page = (ids: number[], next: number | null) => () =>
  Response.json({ events: ids.map(event), next_before: next });
const refused = (status: number, error: string) => () => Response.json({ error }, { status });
const down = refused(503, "unavailable");

type Reply = () => Response | Promise<Response>;

const PATHS = {
  people: "/api/v1/accounts",
  groups: "/api/v1/groups",
  applications: "/api/v1/applications",
} as const;
type Kind = keyof typeof PATHS;

const listed_ = {
  people: () => Response.json({ accounts: [{ id: "u1" }] }),
  groups: () => Response.json({ groups: [{ id: "g1" }] }),
  applications: () => Response.json({ applications: [{ client_id: "a1" }] }),
};
const ALL = { people: [{ id: "u1" }], groups: [{ id: "g1" }], applications: [{ client_id: "a1" }] };

function setup(...replies: Reply[]) {
  /** Only the event requests; the lists are answered by path. */
  const requests: string[] = [];
  const lists: Record<Kind, Reply> = { ...listed_ };
  const listRequests: string[] = [];
  const fetcher = vi.fn<typeof fetch>(async (url) => {
    const path = String(url);
    const kind = (Object.keys(PATHS) as Kind[]).find((key) => PATHS[key] === path);
    if (kind) {
      listRequests.push(path);
      return lists[kind]();
    }
    requests.push(path);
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
    showSubjects: vi.fn(),
  };
  const flow = createAuditFlow({
    api: createAuditApi(fetcher),
    accounts: createAccountsApi(fetcher),
    groups: createGroupsApi(fetcher),
    applications: createApplicationsApi(fetcher),
    navigate,
    view,
  });
  const shown = () => view.show.mock.lastCall?.[0];
  const listed = () => view.showEvents.mock.lastCall?.[0];
  const more = () => view.showOlder.mock.lastCall?.[0];
  const subjects = () => view.showSubjects.mock.lastCall?.[0];
  return { flow, requests, lists, listRequests, navigate, view, shown, listed, more, subjects };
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
    await audit.flow.filter({ operation: "sign_in" });
    await audit.flow.older();
    await audit.flow.filter({});
    expect(audit.requests).toEqual([
      "/api/v1/audit-events?operation=sign_in",
      "/api/v1/audit-events?before=9&operation=sign_in",
      "/api/v1/audit-events",
    ]);
    expect(audit.shown()).toEqual({ name: "empty" });
    expect(audit.listed()).toEqual([]);
  });

  it.each([
    ["account", "account_id"],
    ["group", "group_id"],
    ["application", "application_id"],
  ] as const)("asks for one %s, also in older pages", async (kind, parameter) => {
    const audit = setup(page([9], 9), page([], null), page([], null));
    const subject: AuditSubject = { kind, id: "x1" };
    await audit.flow.filter({ subject });
    await audit.flow.older();
    await audit.flow.filter({ subject, operation: "sign_in" });
    expect(audit.requests).toEqual([
      `/api/v1/audit-events?${parameter}=x1`,
      `/api/v1/audit-events?before=9&${parameter}=x1`,
      `/api/v1/audit-events?operation=sign_in&${parameter}=x1`,
    ]);
    expect(audit.shown()).toEqual({ name: "no_match" });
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
    await audit.flow.filter({ operation: "sign_in" });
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

  it("clears on pagehide, forgets the subject and reads both again when restored", async () => {
    const late = held(page([5], null));
    const audit = setup(late.reply, page([6], null));
    const pending = audit.flow.filter({
      operation: "sign_in",
      subject: { kind: "group", id: "g1" },
    });
    audit.flow.hidden();
    late.release();
    await pending;
    expect(audit.listed()).toEqual([]);
    expect(audit.view.showSubjects.mock.lastCall).toEqual([]);

    await audit.flow.restored(false);
    expect(audit.requests).toHaveLength(1);
    expect(audit.listRequests).toEqual([]);
    await audit.flow.restored(true);
    expect(audit.requests[1]).toBe("/api/v1/audit-events?operation=sign_in");
    expect(audit.listed()).toEqual([event(6)]);
    expect(audit.subjects()).toEqual(ALL);
  });

  it.each(["load", "restored"] as const)("shows the events while a list is slow (%s)", async (way) => {
    const audit = setup(page([5], null));
    const slow = held(listed_.groups);
    audit.lists.groups = slow.reply;
    const pending =
      way === "load"
        ? Promise.all([audit.flow.load(), audit.flow.loadSubjects()])
        : audit.flow.restored(true);
    await vi.waitFor(() => expect(audit.listed()).toEqual([event(5)]));
    expect(audit.view.showSubjects).not.toHaveBeenCalled();
    slow.release();
    await pending;
    expect(audit.subjects()).toEqual(ALL);
  });

  it.each([
    [["groups"]],
    [["people", "applications"]],
    [["people", "groups", "applications"]],
  ] as Kind[][][])("offers what it could read when %j fail", async (failed) => {
    const audit = setup(page([5], null));
    for (const kind of failed) audit.lists[kind] = down;
    await Promise.all([audit.flow.load(), audit.flow.loadSubjects()]);
    for (const kind of Object.keys(PATHS) as Kind[]) {
      expect(audit.subjects()[kind]).toEqual(failed.includes(kind) ? undefined : ALL[kind]);
    }
    expect(audit.shown()).toEqual({ name: "ready" });
    expect(audit.listed()).toEqual([event(5)]);
    expect(audit.navigate).not.toHaveBeenCalled();
  });

  it.each([401, 403])("leaves when a list is refused with %i", async (status) => {
    const audit = setup();
    audit.lists.applications = refused(status, status === 401 ? "unauthenticated" : "forbidden");
    await audit.flow.loadSubjects();
    expect(audit.navigate).toHaveBeenCalledExactlyOnceWith("/");
    expect(audit.view.showSubjects.mock.lastCall).toEqual([]);
  });

  it("keeps lists that arrive after a new filter and drops them after pagehide", async () => {
    const audit = setup(page([], null));
    const slow = held(listed_.people);
    audit.lists.people = slow.reply;
    const first = audit.flow.loadSubjects();
    await audit.flow.filter({ operation: "sign_in" });
    slow.release();
    await first;
    expect(audit.subjects()).toEqual(ALL);

    const late = held(listed_.people);
    audit.lists.people = late.reply;
    const second = audit.flow.loadSubjects();
    audit.flow.hidden();
    late.release();
    await second;
    expect(audit.view.showSubjects.mock.lastCall).toEqual([]);
  });
});
