import { describe, expect, it, vi } from "vitest";
import {
  accessGraph,
  createAccessReader,
  readDirectory,
  type AccessApis,
  type Directory,
} from "../src/access";
import type { AccountResponse } from "../src/types/account";
import { layOut } from "../src/views/orbit";

const person = (id: string, status: AccountResponse["status"] = "active", admin = false) => ({
  id,
  username: `test-${id}`,
  email: null,
  status,
  is_administrator: admin,
});
const directory: Directory = {
  accounts: [
    person("admin", "active", true),
    person("member"),
    person("new", "pending"),
    person("gone", "disabled"),
  ],
  groups: [
    { id: "readers", name: "readers", members: ["member", "new", "gone"] },
    { id: "empty", name: "empty", members: [] },
  ],
  applications: [
    { id: "wiki", name: "wiki", groups: ["readers", "empty"] },
    { id: "photos", name: "photos", groups: ["empty"] },
    { id: "music", name: "music", groups: [] },
  ],
};
const sentence = (kind: "user" | "group" | "application", id: string) =>
  accessGraph(directory, { kind, id })?.sentence;

describe("access of a record", () => {
  it("lets only active members of an allowed group in, administrators included", () => {
    expect(sentence("user", "member")).toBe("Can enter wiki.");
    expect(sentence("user", "admin")).toBe("Cannot enter any application.");
    expect(sentence("user", "new")).toBe(
      "Cannot enter any application until a passkey is registered.",
    );
    expect(sentence("user", "gone")).toBe("Cannot enter any application while disabled.");
  });

  it("tells what a group opens and who enters an application", () => {
    expect(sentence("group", "readers")).toBe("Its active members can enter wiki.");
    expect(sentence("application", "wiki")).toBe("test-member can enter.");
    expect(sentence("application", "photos")).toBe("Nobody can enter.");
    const closed = { ...directory, applications: [] };
    expect(accessGraph(closed, { kind: "group", id: "readers" })?.sentence).toBe(
      "This group opens no application.",
    );
  });

  it("links only what works", () => {
    const graph = accessGraph(directory, { kind: "group", id: "readers" })!;
    expect(graph.inner.map(({ id, via }) => [id, via.length])).toEqual([
      ["member", 1],
      ["new", 0],
      ["gone", 0],
    ]);
    const own = accessGraph(directory, { kind: "user", id: "member" })!;
    expect(own.outer.map(({ id, via }) => [id, via])).toEqual([
      ["wiki", ["readers"]],
      ["photos", []],
      ["music", []],
    ]);
    expect(accessGraph(directory, { kind: "user", id: "unknown" })).toBeUndefined();
  });

  it("names eight at most", () => {
    const applications = Array.from({ length: 11 }, (_, i) => ({
      id: `a${i}`,
      name: `app-${i}`,
      groups: ["readers"],
    }));
    const graph = accessGraph({ ...directory, applications }, { kind: "user", id: "member" })!;
    expect(graph.sentence).toMatch(/app-7, and 3 more\.$/);
  });
});

describe("drawing", () => {
  it("draws one line for each link and keeps the linked nodes when it is cut", () => {
    const small = layOut(accessGraph(directory, { kind: "user", id: "member" })!);
    expect(small.beams).toHaveLength(2);
    expect(small.partial).toBe(false);

    const applications = Array.from({ length: 20 }, (_, i) => ({
      id: `a${i}`,
      name: `app-${i}`,
      groups: i === 19 ? ["readers"] : [],
    }));
    const large = layOut(
      accessGraph({ ...directory, applications }, { kind: "user", id: "member" })!,
    );
    expect(large.far).toHaveLength(12);
    expect(large.far[0]!.id).toBe("a19");
    expect(large.partial).toBe(true);
  });
});

const ok = <T>(value: T) => ({ ok: true as const, value });
const down = { ok: false as const, error: "unavailable" as const };

function apis(groups = directory.groups): AccessApis {
  return {
    accounts: { list: async () => ok({ accounts: directory.accounts }) },
    groups: {
      list: async () => ok({ groups: groups.map(({ id, name }) => ({ id, name })) }),
      members: async (id) =>
        ok({
          members: directory.accounts.filter((account) =>
            groups.find((group) => group.id === id)!.members.includes(account.id),
          ),
        }),
    },
    applications: {
      list: async () =>
        ok({
          applications: directory.applications.map(({ id, name }) => ({
            client_id: id,
            name,
            callbacks: [],
            sign_out_addresses: [],
          })),
        }),
      groups: async (id) =>
        ok({
          groups: directory.groups.filter((group) =>
            directory.applications.find((each) => each.id === id)!.groups.includes(group.id),
          ),
        }),
    },
  };
}

describe("reading the access", () => {
  it("joins every read", async () => {
    const read = (await readDirectory(apis(), () => true)) as Directory;
    expect(read.groups.map((group) => group.name)).toEqual(["empty", "readers"]);
    expect(read.applications.find(({ id }) => id === "wiki")?.groups).toEqual(["readers", "empty"]);
  });

  it("says nothing about access when any read fails", async () => {
    const broken = apis();
    broken.applications.groups = async (id) => (id === "music" ? down : ok({ groups: [] }));
    const show = vi.fn();
    await createAccessReader(broken, { show })({ kind: "user", id: "member" });
    expect(show).toHaveBeenLastCalledWith({ kind: "user", id: "member" }, "failed");
  });

  it("stops before a flood of reads", async () => {
    const many = Array.from({ length: 80 }, (_, i) => ({ id: `g${i}`, name: `g${i}`, members: [] }));
    const wide = apis(many);
    const members = vi.spyOn(wide.groups, "members");
    expect(await readDirectory(wide, () => true)).toBe("too_many");
    expect(members).not.toHaveBeenCalled();
  });

  it("drops an answer for a record that is no longer shown", async () => {
    const show = vi.fn();
    const reader = createAccessReader(apis(), { show });
    const first = reader({ kind: "user", id: "member" });
    await reader();
    await first;
    expect(show).toHaveBeenLastCalledWith(undefined);
    expect(show).toHaveBeenCalledTimes(2);
  });
});
