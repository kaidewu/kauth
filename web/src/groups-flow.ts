import type { AccountsApi } from "./api/accounts";
import type { GroupsApi } from "./api/groups";
import type { AccountResponse } from "./types/account";
import type { ApiFailure, ApiResult } from "./types/api";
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
    const [members, listed] = await Promise.all([api.members(group.id), accounts.list()]);
    if (turn !== visit || glance !== look) return "left";
    if (members.ok && listed.ok) {
      const ids = new Set(members.value.members.map((account) => account.id));
      const candidates = listed.value.accounts.filter((account) => !ids.has(account.id));
      opened = group;
      view.showMembers({ group, members: members.value.members, candidates });
      return "shown";
    }
    const errors = [members, listed].flatMap((read) => (read.ok ? [] : [read.error]));
    if (errors.some(refused)) {
      leave();
      return "left";
    }
    return errors.find((error) => error === "not_found") ?? errors[0];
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

  return {
    load,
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
