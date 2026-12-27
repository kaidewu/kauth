import type { AccountsApi } from "./api/accounts";
import type { GroupsApi } from "./api/groups";
import type { AccountResponse } from "./types/account";
import type { ApiFailure, ApiResult } from "./types/api";
import type { ApplicationResponse } from "./types/application";
import type { GroupResponse } from "./types/group";

export type GroupNotice =
  | "checking"
  | "ready"
  | "list_failed"
  | "working"
  | "created"
  | "group_name_taken"
  | "invalid_request"
  | "members_failed"
  | "member_added"
  | "member_removed"
  | "member_added_unread"
  | "member_removed_unread"
  | "renamed"
  | "deleted"
  | "group_in_use"
  | "not_found"
  | "unavailable"
  | "outcome_unknown";

export interface GroupState {
  name: GroupNotice;
  /** The list on screen may be out of date. */
  stale?: boolean;
}

export interface MemberPanel {
  group: GroupResponse;
  members: AccountResponse[];
  /** Every account that is not a member. */
  candidates: AccountResponse[];
  /** Undefined when they could not be read. */
  applications?: ApplicationResponse[];
}

export interface GroupsDependencies {
  api: GroupsApi;
  accounts: Pick<AccountsApi, "list">;
  navigate(path: "/"): void;
  view: {
    /** `announce` moves focus to the message; only for outcomes of a user action. */
    show(state: GroupState, announce?: boolean): void;
    showGroups(groups?: GroupResponse[]): void;
    showMembers(panel?: MemberPanel): void;
    focusMembers(): void;
    resetForm(): void;
  };
}

/** `left`: the caller must stop without touching the page. */
type Drawn = "shown" | "left" | ApiFailure;

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";

export function createGroupsFlow({ api, accounts, navigate, view }: GroupsDependencies) {
  let busy = false;
  // Answers that arrive after the page was hidden, restored or left are dropped.
  let visit = 0;
  // The group whose members are on screen.
  let opened: GroupResponse | undefined;
  // Members read for a panel that was closed meanwhile are dropped.
  let look = 0;

  function closePanel(): void {
    look += 1;
    opened = undefined;
    view.showMembers();
  }

  function leave(): void {
    visit += 1;
    closePanel();
    navigate("/");
  }

  function finish(name: GroupNotice, stale = false): void {
    busy = false;
    view.show({ name, stale }, true);
  }

  async function drawGroups(turn: number): Promise<Drawn> {
    const listed = await api.list();
    if (turn !== visit) return "left";
    if (listed.ok) {
      view.showGroups(listed.value.groups);
      return "shown";
    }
    if (!refused(listed.error)) return listed.error;
    leave();
    return "left";
  }

  async function drawMembers(group: GroupResponse, turn: number): Promise<Drawn> {
    const glance = look;
    const [members, listed, used] = await Promise.all([
      api.members(group.id),
      accounts.list(),
      api.applications(group.id),
    ]);
    if (turn !== visit || glance !== look) return "left";
    const errors = [members, listed, used].flatMap((read) => (read.ok ? [] : [read.error]));
    if (errors.some(refused)) {
      leave();
      return "left";
    }
    if (errors.includes("not_found")) return "not_found";
    if (!members.ok) return members.error;
    if (!listed.ok) return listed.error;
    const ids = new Set(members.value.members.map((account) => account.id));
    const candidates = listed.value.accounts.filter((account) => !ids.has(account.id));
    opened = group;
    view.showMembers({
      group,
      members: members.value.members,
      candidates,
      applications: used.ok ? used.value.applications : undefined,
    });
    return "shown";
  }

  /** The group or the user is gone: the panel closes and the groups are read again. */
  async function gone(turn: number): Promise<void> {
    closePanel();
    const drawn = await drawGroups(turn);
    if (drawn !== "left") finish("not_found", drawn !== "shown");
  }

  function start(): number | undefined {
    if (busy) return undefined;
    busy = true;
    view.show({ name: "working" });
    return visit;
  }

  async function load(): Promise<void> {
    const turn = visit;
    busy = true;
    closePanel();
    view.showGroups();
    view.show({ name: "checking" });
    const drawn = await drawGroups(turn);
    if (drawn === "left") return;
    busy = false;
    view.show({ name: drawn === "shown" ? "ready" : "list_failed" });
  }

  async function changeMember(
    done: "member_added" | "member_removed",
    request: (groupId: string) => Promise<ApiResult<undefined>>,
  ): Promise<void> {
    const group = opened;
    if (!group) return;
    const turn = start();
    if (turn === undefined) return;
    const answer = await request(group.id);
    if (turn !== visit) return;
    if (!answer.ok) {
      if (refused(answer.error)) return leave();
      if (answer.error === "not_found") return gone(turn);
      if (answer.error === "unavailable") return finish("unavailable");
    }
    const drawn = await drawMembers(group, turn);
    if (drawn === "left") return;
    if (drawn === "not_found") return gone(turn);
    if (drawn !== "shown") closePanel();
    if (!answer.ok) return finish("outcome_unknown", drawn !== "shown");
    finish(drawn === "shown" ? done : `${done}_unread`);
  }

  /** Handles the failures that renaming and deleting share. */
  async function changeFailed(error: ApiFailure, turn: number): Promise<void> {
    if (refused(error)) return leave();
    if (error === "not_found") return gone(turn);
    if (error === "group_name_taken" || error === "invalid_request" || error === "unavailable") {
      return finish(error);
    }
    closePanel();
    const drawn = await drawGroups(turn);
    if (drawn !== "left") finish("outcome_unknown", drawn !== "shown");
  }

  /** An old panel would still offer Delete, so one that cannot be read again closes. */
  async function redraw(
    group: GroupResponse,
    done: "renamed" | "group_in_use",
    turn: number,
  ): Promise<void> {
    const drawn = await drawMembers(group, turn);
    if (drawn === "left") return;
    if (drawn === "not_found") return gone(turn);
    if (drawn !== "shown") closePanel();
    finish(done, drawn !== "shown");
  }

  async function rename(name: string): Promise<void> {
    const group = opened;
    if (!group) return;
    const turn = start();
    if (turn === undefined) return;
    const answer = await api.rename(group.id, { name });
    if (turn !== visit) return;
    if (!answer.ok) return changeFailed(answer.error, turn);
    const listed = await drawGroups(turn);
    if (listed === "left") return;
    if (listed !== "shown") {
      closePanel();
      return finish("renamed", true);
    }
    await redraw(answer.value, "renamed", turn);
  }

  async function remove(): Promise<void> {
    const group = opened;
    if (!group) return;
    const turn = start();
    if (turn === undefined) return;
    const answer = await api.remove(group.id);
    if (turn !== visit) return;
    if (!answer.ok) {
      if (answer.error === "group_in_use") return redraw(group, "group_in_use", turn);
      return changeFailed(answer.error, turn);
    }
    closePanel();
    const drawn = await drawGroups(turn);
    if (drawn !== "left") finish("deleted", drawn !== "shown");
  }

  return {
    load,
    rename,
    remove,
    /** Answers the group only when it was created. */
    async create(name: string): Promise<GroupResponse | undefined> {
      const turn = start();
      if (turn === undefined) return;
      const answer = await api.create({ name });
      if (turn !== visit) return;
      let notice: GroupNotice = "created";
      if (answer.ok) view.resetForm();
      else {
        const { error } = answer;
        if (refused(error)) return void leave();
        if (error === "group_name_taken" || error === "invalid_request" || error === "unavailable") {
          return void finish(error);
        }
        notice = "outcome_unknown";
      }
      const drawn = await drawGroups(turn);
      if (drawn === "left") return;
      finish(notice, drawn !== "shown");
      return answer.ok ? answer.value : undefined;
    },
    /** Opens a group the user did not ask for: no message, no focus, and silent when it fails. */
    async preview(group: GroupResponse): Promise<void> {
      if (busy) return;
      closePanel();
      await drawMembers(group, visit);
    },
    async open(group: GroupResponse): Promise<void> {
      const turn = start();
      if (turn === undefined) return;
      closePanel();
      const drawn = await drawMembers(group, turn);
      if (drawn === "left") return;
      if (drawn === "not_found") return gone(turn);
      if (drawn !== "shown") return finish("members_failed");
      busy = false;
      view.show({ name: "ready" });
      view.focusMembers();
    },
    addMember: (accountId: string) =>
      changeMember("member_added", (groupId) => api.addMember(groupId, accountId)),
    removeMember: (accountId: string) =>
      changeMember("member_removed", (groupId) => api.removeMember(groupId, accountId)),
    hidden(): void {
      visit += 1;
      closePanel();
    },
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      visit += 1;
      await load();
    },
  };
}
