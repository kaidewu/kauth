import { describe, expect, it, vi } from "vitest";
import { createAccountsApi } from "../src/api/accounts";
import { createGroupsApi } from "../src/api/groups";
import { createGroupsFlow } from "../src/groups-flow";

const group = { id: "g1", name: "team" };
const account = (id: string) => ({
  id,
  username: `user-${id}`,
  email: null,
  status: "active",
  is_administrator: false,
});
const [inside, outside] = [account("in"), account("out")];

const groups = () => Response.json({ groups: [group] });
const members = () => Response.json({ members: [inside] });
const accounts = () => Response.json({ accounts: [inside, outside] });
const application = { client_id: "c1", name: "grafana", callbacks: [], sign_out_addresses: [] };
const used = () => Response.json({ applications: [application] });
const created = () => Response.json(group, { status: 201 });
const done = () => new Response(null, { status: 204 });
const refused = (status: number, error: string) => () => Response.json({ error }, { status });
const lost = () => {
  throw new TypeError();
};

type Reply = () => Response | Promise<Response>;

function setup(replies: Reply[]) {
  const requests: string[] = [];
  const fetcher = vi.fn<typeof fetch>(async (url, init) => {
    requests.push(`${init?.method} ${String(url)}`);
    const reply = replies.shift();
    if (!reply) throw new Error("unexpected request");
    return reply();
  });
  const navigate = vi.fn();
  const view = {
    show: vi.fn(),
    showGroups: vi.fn(),
    showMembers: vi.fn(),
    focusMembers: vi.fn(),
    resetForm: vi.fn(),
  };
  const flow = createGroupsFlow({
    api: createGroupsApi(fetcher),
    accounts: createAccountsApi(fetcher),
    navigate,
    view,
  });
  const shown = () => view.show.mock.lastCall?.[0];
  const panel = () => view.showMembers.mock.lastCall?.[0];
  return { flow, requests, navigate, view, shown, panel };
}

/** Opens the panel; `replies` answer what comes after. */
async function opened(...replies: Reply[]) {
  const page = setup([members, accounts, used, ...replies]);
  await page.flow.open(group);
  page.requests.length = 0;
  return page;
}

const LIST = "GET /api/v1/groups";
const MEMBERS = "GET /api/v1/groups/g1/members";
const ACCOUNTS = "GET /api/v1/accounts";
const APPLICATIONS = "GET /api/v1/groups/g1/applications";
const PANEL = [MEMBERS, ACCOUNTS, APPLICATIONS];

describe("groups flow", () => {
  it("shows the groups", async () => {
    const page = setup([groups]);
    await page.flow.load();
    expect(page.view.showGroups).toHaveBeenLastCalledWith([group]);
    expect(page.shown()).toEqual({ name: "ready" });
  });

  it.each([refused(503, "unavailable"), lost])("reports a failed list read", async (reply) => {
    const page = setup([reply]);
    await page.flow.load();
    expect(page.shown()).toEqual({ name: "list_failed" });
  });

  it("offers exactly the non-members and focuses the panel", async () => {
    const page = await opened();
    expect(page.panel()).toEqual({
      group,
      members: [inside],
      candidates: [outside],
      applications: [application],
    });
    expect(page.view.focusMembers).toHaveBeenCalledOnce();
  });

  it.each([
    [refused(503, "unavailable"), "members_failed"],
    [lost, "members_failed"],
  ])("shows no panel when a read fails", async (reply, name) => {
    const page = setup([members, reply, used]);
    await page.flow.open(group);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toMatchObject({ name });
  });

  it("creates, clears the form and reads the list again", async () => {
    const page = setup([created, groups]);
    await page.flow.create("team");
    expect(page.requests).toEqual(["POST /api/v1/groups", LIST]);
    expect(page.view.resetForm).toHaveBeenCalledOnce();
    expect(page.shown()).toMatchObject({ name: "created", stale: false });
  });

  it.each([
    [409, "group_name_taken"],
    [400, "invalid_request"],
    [503, "unavailable"],
  ])("keeps the input on %i %s", async (status, error) => {
    const page = setup([refused(status, error)]);
    await page.flow.create("team");
    expect(page.requests).toHaveLength(1);
    expect(page.view.resetForm).not.toHaveBeenCalled();
    expect(page.shown()).toMatchObject({ name: error });
  });

  it.each([lost, refused(500, "internal")])("reads again after an unsure create", async (reply) => {
    const page = setup([reply, groups]);
    await page.flow.create("team");
    expect(page.requests).toEqual(["POST /api/v1/groups", LIST]);
    expect(page.view.resetForm).not.toHaveBeenCalled();
    expect(page.shown()).toMatchObject({ name: "outcome_unknown" });
  });

  it("marks the list stale when the read after a create fails", async () => {
    const page = setup([created, lost]);
    await page.flow.create("team");
    expect(page.shown()).toEqual({ name: "created", stale: true });
  });

  it("keeps the open panel when a name is taken", async () => {
    const page = await opened(refused(409, "group_name_taken"));
    await page.flow.create("team");
    expect(page.panel()).toMatchObject({ group });
  });

  it("reads the groups again when the opened group is gone", async () => {
    const page = setup([refused(404, "not_found"), accounts, used, groups]);
    await page.flow.open(group);
    expect(page.requests).toEqual([...PANEL, LIST]);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toMatchObject({ name: "not_found" });
  });

  it.each([
    ["addMember", "PUT", "member_added"],
    ["removeMember", "DELETE", "member_removed"],
  ] as const)("%s reads the panel again", async (action, method, name) => {
    const page = await opened(done, members, accounts, used);
    await page.flow[action]("out");
    expect(page.requests).toEqual([`${method} /api/v1/groups/g1/members/out`, ...PANEL]);
    expect(page.shown()).toMatchObject({ name });
  });

  it("closes the panel when the read after a change fails", async () => {
    const page = await opened(done, lost, accounts, used);
    await page.flow.addMember("out");
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toMatchObject({ name: "member_added_unread" });
  });

  it("reads the groups again and closes the panel on not_found", async () => {
    const page = await opened(refused(404, "not_found"), groups);
    await page.flow.addMember("out");
    expect(page.requests.at(-1)).toBe(LIST);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toMatchObject({ name: "not_found" });
  });

  it("reads nothing again when unavailable", async () => {
    const page = await opened(refused(503, "unavailable"));
    await page.flow.removeMember("in");
    expect(page.requests).toHaveLength(1);
    expect(page.shown()).toMatchObject({ name: "unavailable" });
  });

  it.each([lost, refused(500, "internal")])("reads again, never resends", async (reply) => {
    const page = await opened(reply, members, accounts, used);
    await page.flow.addMember("out");
    expect(page.requests.slice(1)).toEqual(PANEL);
    expect(page.shown()).toMatchObject({ name: "outcome_unknown" });
  });

  it.each([
    [401, "unauthenticated"],
    [403, "forbidden"],
  ])("leaves on %i from any call", async (status, error) => {
    const reply = refused(status, error);
    const loading = setup([reply]);
    await loading.flow.load();
    const creating = setup([reply]);
    await creating.flow.create("team");
    const changing = await opened(reply);
    await changing.flow.addMember("out");
    const reading = setup([members, reply, used]);
    await reading.flow.open(group);
    for (const page of [loading, creating, changing, reading]) {
      expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
      expect(page.panel()).toBeUndefined();
    }
  });

  it("drops late answers once hidden and loads again when restored", async () => {
    let answer: (response: Response) => void = () => {};
    const slow = () => new Promise<Response>((resolve) => (answer = resolve));
    const page = await opened(slow, groups);
    const pending = page.flow.addMember("out");
    page.flow.hidden();
    answer(done());
    await pending;
    expect(page.panel()).toBeUndefined();
    expect(page.requests).toHaveLength(1);
    await page.flow.restored(true);
    expect(page.requests.at(-1)).toBe(LIST);
    expect(page.shown()).toEqual({ name: "ready" });
  });

  it("previews without a message or focus, and in silence when it fails", async () => {
    const page = setup([members, accounts, used, lost, accounts, used]);
    await page.flow.preview(group);
    expect(page.panel()).toMatchObject({ group, members: [inside] });
    await page.flow.preview(group);
    expect(page.panel()).toBeUndefined();
    expect(page.view.show).not.toHaveBeenCalled();
    expect(page.view.focusMembers).not.toHaveBeenCalled();
  });

  it("drops a preview once another group is opened", async () => {
    let answer: (response: Response) => void = () => {};
    const slow = () => new Promise<Response>((resolve) => (answer = resolve));
    const page = setup([slow, accounts, used, members, accounts, used]);
    const preview = page.flow.preview({ id: "g0", name: "first" });
    await page.flow.open(group);
    answer(members());
    await preview;
    expect(page.panel()).toMatchObject({ group });
  });

  it("answers the new group only when it was created", async () => {
    expect(await setup([created, groups]).flow.create("team")).toEqual(group);
    expect(await setup([refused(409, "group_name_taken")]).flow.create("team")).toBeUndefined();
    expect(await setup([lost, groups]).flow.create("team")).toBeUndefined();
  });

  it.each([refused(503, "unavailable"), lost])(
    "shows the panel without the applications when only that read fails",
    async (reply) => {
      const page = setup([members, accounts, reply]);
      await page.flow.open(group);
      expect(page.panel()).toMatchObject({ group, members: [inside] });
      expect(page.panel()?.applications).toBeUndefined();
    },
  );

  it("closes the panel when the applications read finds no group", async () => {
    const page = setup([members, accounts, refused(404, "not_found"), groups]);
    await page.flow.open(group);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toMatchObject({ name: "not_found" });
  });

  it.each([
    [401, "unauthenticated"],
    [403, "forbidden"],
  ])("leaves on %i from the applications read", async (status, error) => {
    const page = setup([members, accounts, refused(status, error)]);
    await page.flow.open(group);
    expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
    expect(page.panel()).toBeUndefined();
  });
});

describe("renaming and deleting a group", () => {
  const response = { id: "g1", name: "test-readers" };
  const answered = () => Response.json(response);
  const RENAME = "PATCH /api/v1/groups/g1";
  const DELETE = "DELETE /api/v1/groups/g1";
  const changes = [
    ["rename", (flow: ReturnType<typeof setup>["flow"]) => flow.rename("Test-Readers")],
    ["remove", (flow: ReturnType<typeof setup>["flow"]) => flow.remove()],
  ] as const;

  it("reads the list and the panel again with the answered name", async () => {
    const page = await opened(answered, groups, members, accounts, used);
    await page.flow.rename("Test-Readers");
    expect(page.requests).toEqual([RENAME, LIST, ...PANEL]);
    expect(page.panel()?.group).toEqual(response);
    expect(page.shown()).toEqual({ name: "renamed", stale: false });
  });

  it("closes the panel and reads the list after a delete", async () => {
    const page = await opened(done, groups);
    await page.flow.remove();
    expect(page.requests).toEqual([DELETE, LIST]);
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "deleted", stale: false });
  });

  it("marks the list stale when the read after a delete fails", async () => {
    const page = await opened(done, lost);
    await page.flow.remove();
    expect(page.shown()).toEqual({ name: "deleted", stale: true });
  });

  it("reads the panel again when the group is in use", async () => {
    const page = await opened(refused(409, "group_in_use"), members, accounts, used);
    await page.flow.remove();
    expect(page.requests).toEqual([DELETE, ...PANEL]);
    expect(page.panel()?.applications).toEqual([application]);
    expect(page.shown()).toEqual({ name: "group_in_use", stale: false });
  });

  it("closes the panel when it cannot be read after group_in_use", async () => {
    const page = await opened(refused(409, "group_in_use"), lost, accounts, used);
    await page.flow.remove();
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "group_in_use", stale: true });
  });

  it.each([
    ["the list", [answered, lost]],
    ["the panel", [answered, groups, lost, accounts, used]],
  ])("closes the panel after a rename when %s cannot be read", async (_, replies) => {
    const page = await opened(...replies);
    await page.flow.rename("test-readers");
    expect(page.panel()).toBeUndefined();
    expect(page.shown()).toEqual({ name: "renamed", stale: true });
  });

  it.each([
    [409, "group_name_taken"],
    [400, "invalid_request"],
  ])("keeps the panel and reads nothing on %i %s", async (status, error) => {
    const page = await opened(refused(status, error));
    await page.flow.rename("other");
    expect(page.requests).toEqual([RENAME]);
    expect(page.panel()).toMatchObject({ group });
    expect(page.shown()).toMatchObject({ name: error });
  });

  describe.each(changes)("%s", (_, change) => {
    it("closes the panel and reads the list when the group is gone", async () => {
      const page = await opened(refused(404, "not_found"), groups);
      await change(page.flow);
      expect(page.requests.slice(1)).toEqual([LIST]);
      expect(page.panel()).toBeUndefined();
      expect(page.shown()).toMatchObject({ name: "not_found" });
    });

    it.each([
      [401, "unauthenticated"],
      [403, "forbidden"],
    ])("leaves on %i with no other read", async (status, error) => {
      const page = await opened(refused(status, error));
      await change(page.flow);
      expect(page.requests).toHaveLength(1);
      expect(page.navigate).toHaveBeenCalledExactlyOnceWith("/");
      expect(page.panel()).toBeUndefined();
    });

    it("reads nothing when unavailable", async () => {
      const page = await opened(refused(503, "unavailable"));
      await change(page.flow);
      expect(page.requests).toHaveLength(1);
      expect(page.shown()).toMatchObject({ name: "unavailable" });
    });

    it.each([lost, refused(500, "internal")])("says the outcome is unknown", async (reply) => {
      const page = await opened(reply, groups);
      await change(page.flow);
      expect(page.requests.slice(1)).toEqual([LIST]);
      expect(page.panel()).toBeUndefined();
      expect(page.shown()).toMatchObject({ name: "outcome_unknown" });
    });

    it("sends one request while another change is running", async () => {
      let answer: (response: Response) => void = () => {};
      const slow = () => new Promise<Response>((resolve) => (answer = resolve));
      const page = await opened(slow);
      const first = page.flow.addMember("out");
      await change(page.flow);
      expect(page.requests).toHaveLength(1);
      page.flow.hidden();
      answer(done());
      await first;
    });
  });
});
