import type { AccountsApi } from "./api/accounts";
import type { ApplicationsApi } from "./api/applications";
import type { GroupsApi } from "./api/groups";
import type { AccountResponse } from "./types/account";

export type SubjectKind = "user" | "group" | "application";

export interface Subject {
  kind: SubjectKind;
  id: string;
}

export interface Directory {
  accounts: AccountResponse[];
  /** `members` are account ids. */
  groups: { id: string; name: string; members: string[] }[];
  /** `groups` are the ids of the allowed groups. */
  applications: { id: string; name: string; groups: string[] }[];
}

export interface AccessNode extends Subject {
  name: string;
  /** The nodes that lead here from the centre; none when it is out of reach. */
  via: string[];
}

export interface AccessGraph {
  hub: Subject & { name: string };
  inner: AccessNode[];
  outer: AccessNode[];
  sentence: string;
}

export interface AccessApis {
  accounts: Pick<AccountsApi, "list">;
  groups: Pick<GroupsApi, "list" | "members">;
  applications: Pick<ApplicationsApi, "list" | "groups">;
}

// ponytail: one request for each group and application; past this, the server should answer
// the whole access of a record in one read.
const MOST_READS = 60;
const AT_ONCE = 6;
const NAMED = 8;

/** Everything or nothing: a sentence about access is never built from part of the data. */
export async function readDirectory(
  { accounts, groups, applications }: AccessApis,
  wanted: () => boolean,
): Promise<Directory | "too_many" | undefined> {
  const [people, teams, apps] = await Promise.all([
    accounts.list(),
    groups.list(),
    applications.list(),
  ]);
  if (!people.ok || !teams.ok || !apps.ok) return undefined;
  const directory: Directory = { accounts: people.value.accounts, groups: [], applications: [] };
  const reads = [
    ...teams.value.groups.map(({ id, name }) => async () => {
      const answer = await groups.members(id);
      if (!answer.ok) return false;
      const members = answer.value.members.map((account) => account.id);
      return directory.groups.push({ id, name, members }) > 0;
    }),
    ...apps.value.applications.map(({ client_id: id, name }) => async () => {
      const answer = await applications.groups(id);
      if (!answer.ok) return false;
      const allowed = answer.value.groups.map((group) => group.id);
      return directory.applications.push({ id, name, groups: allowed }) > 0;
    }),
  ];
  if (reads.length > MOST_READS) return "too_many";
  for (let from = 0; from < reads.length; from += AT_ONCE) {
    if (!wanted()) return undefined;
    const read = await Promise.all(reads.slice(from, from + AT_ONCE).map((next) => next()));
    if (read.includes(false)) return undefined;
  }
  const byName = (a: { name: string }, b: { name: string }) => 
    a.name.localeCompare(b.name, "en", { numeric: true });
  directory.groups.sort(byName);
  directory.applications.sort(byName);
  return directory;
}

function names(nodes: AccessNode[]): string {
  const shown = nodes.slice(0, NAMED).map((node) => node.name);
  if (nodes.length > NAMED) shown.push(`${nodes.length - NAMED} more`);
  return new Intl.ListFormat("en").format(shown);
}

const reached = (nodes: AccessNode[]) => nodes.filter((node) => node.via.length > 0);

/** The same rule as the server: active, and in a group the application allows. */
export function accessGraph(directory: Directory, { kind, id }: Subject): AccessGraph | undefined {
  const { accounts, groups, applications } = directory;

  if (kind === "user") {
    const user = accounts.find((account) => account.id === id);
    if (!user) return undefined;
    const active = user.status === "active";
    const inner = groups
      .filter((group) => group.members.includes(id))
      .map(({ id: group, name }): AccessNode => ({
        kind: "group",
        id: group,
        name,
        via: active ? [id] : [],
      }));
    const live = reached(inner).map((group) => group.id);
    const outer = applications.map((application): AccessNode => ({
      kind: "application",
      id: application.id,
      name: application.name,
      via: application.groups.filter((group) => live.includes(group)),
    }));
    const open = reached(outer);
    const closed = {
      active: "Cannot enter any application.",
      pending: "Cannot enter any application until a passkey is registered.",
      disabled: "Cannot enter any application while disabled.",
    };
    const sentence = open.length ? `Can enter ${names(open)}.` : closed[user.status];
    return { hub: { kind, id, name: user.username }, inner, outer, sentence };
  }

  if (kind === "group") {
    const group = groups.find((each) => each.id === id);
    if (!group) return undefined;
    const inner = accounts
      .filter((account) => group.members.includes(account.id))
      .map(({ id: member, username, status }): AccessNode => ({
        kind: "user",
        id: member,
        name: username,
        via: status === "active" ? [id] : [],
      }));
    const outer = applications.map((application): AccessNode => ({
      kind: "application",
      id: application.id,
      name: application.name,
      via: application.groups.includes(id) ? [id] : [],
    }));
    const open = reached(outer);
    const sentence = open.length
      ? `Its active members can enter ${names(open)}.`
      : "This group opens no application.";
    return { hub: { kind, id, name: group.name }, inner, outer, sentence };
  }

  const application = applications.find((each) => each.id === id);
  if (!application) return undefined;
  const allowed = groups.filter((group) => application.groups.includes(group.id));
  const inner = allowed.map((group): AccessNode => ({
    kind: "group",
    id: group.id,
    name: group.name,
    via: [id],
  }));
  const outer = accounts
    .filter((account) => account.status === "active")
    .map((account): AccessNode => ({
      kind: "user",
      id: account.id,
      name: account.username,
      via: allowed.filter((group) => group.members.includes(account.id)).map((group) => group.id),
    }));
  const inside = reached(outer);
  const sentence = inside.length ? `${names(inside)} can enter.` : "Nobody can enter.";
  return { hub: { kind, id, name: application.name }, inner, outer, sentence };
}

export interface AccessView {
  /** `subject` alone means that its access is being read. */
  show(subject?: Subject, answer?: AccessGraph | "too_many" | "failed"): void;
}

/** Reads again for every record shown, so the drawing always follows the last change. */
export function createAccessReader(apis: AccessApis, view: AccessView) {
  let turn = 0;
  return async function show(subject?: Subject): Promise<void> {
    const mine = ++turn;
    view.show(subject);
    if (!subject) return;
    const directory = await readDirectory(apis, () => mine === turn);
    if (mine !== turn) return;
    if (directory === "too_many") return view.show(subject, directory);
    view.show(subject, (directory && accessGraph(directory, subject)) ?? "failed");
  };
}
