import type { AccountsApi } from "./api/accounts";
import type { ApplicationsApi } from "./api/applications";
import type { AuditApi } from "./api/audit";
import type { GroupsApi } from "./api/groups";
import type { AccountResponse } from "./types/account";
import type { ApiFailure } from "./types/api";
import type { ApplicationResponse } from "./types/application";
import type { AuditEventResponse, AuditOperation, AuditSubject } from "./types/audit";
import type { GroupResponse } from "./types/group";

export type AuditNotice =
  | "loading"
  | "ready"
  | "empty"
  | "no_match"
  | "list_failed"
  | "loading_older"
  | "older_added"
  | "older_failed";

export interface AuditState {
  name: AuditNotice;
  /** How many events "older_added" brought. */
  added?: number;
}

/** What the subject filter offers. A list that is `undefined` could not be read. */
export interface SubjectLists {
  people?: AccountResponse[];
  groups?: GroupResponse[];
  applications?: ApplicationResponse[];
}

export interface AuditFilters {
  operation?: AuditOperation;
  subject?: AuditSubject;
}

export interface AuditDependencies {
  api: AuditApi;
  accounts: Pick<AccountsApi, "list">;
  groups: Pick<GroupsApi, "list">;
  applications: Pick<ApplicationsApi, "list">;
  navigate(path: "/"): void;
  view: {
    show(state: AuditState): void;
    /** Replaces the list. */
    showEvents(events: AuditEventResponse[]): void;
    addEvents(events: AuditEventResponse[]): void;
    showOlder(more: boolean): void;
    /** With no argument, empties the subject filter. */
    showSubjects(lists?: SubjectLists): void;
  };
}

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";

export function createAuditFlow(dependencies: AuditDependencies) {
  const { api, accounts, groups, applications, navigate, view } = dependencies;
  // Answers that arrive after a new filter, or after the page was hidden, are dropped.
  let visit = 0;
  // The lists have their own count: a new filter does not drop them.
  let listing = 0;
  let filters: AuditFilters = {};
  let cursor: number | null = null;
  let busy = false;

  function clear(): void {
    visit += 1;
    cursor = null;
    busy = false;
    view.showEvents([]);
    view.showOlder(false);
  }

  /** Drops every pending answer and every name on the page. */
  function forget(): void {
    clear();
    listing += 1;
    filters = { operation: filters.operation };
    view.showSubjects();
  }

  function leave(): void {
    forget();
    navigate("/");
  }

  async function load(): Promise<void> {
    clear();
    const turn = visit;
    busy = true;
    view.show({ name: "loading" });
    const answer = await api.list({ ...filters });
    if (turn !== visit) return;
    busy = false;
    if (!answer.ok) {
      if (refused(answer.error)) return leave();
      return view.show({ name: "list_failed" });
    }
    const { events, next_before } = answer.value;
    cursor = next_before;
    view.showEvents(events);
    const filtered = filters.operation !== undefined || filters.subject !== undefined;
    view.show({ name: events.length > 0 ? "ready" : filtered ? "no_match" : "empty" });
    view.showOlder(cursor !== null);
  }

  async function loadSubjects(): Promise<void> {
    listing += 1;
    const turn = listing;
    const [people, grouped, registered] = await Promise.all([
      accounts.list(),
      groups.list(),
      applications.list(),
    ]);
    if (turn !== listing) return;
    if ([people, grouped, registered].some((answer) => !answer.ok && refused(answer.error))) {
      return leave();
    }
    view.showSubjects({
      people: people.ok ? people.value.accounts : undefined,
      groups: grouped.ok ? grouped.value.groups : undefined,
      applications: registered.ok ? registered.value.applications : undefined,
    });
  }

  return {
    load,
    loadSubjects,
    async filter(chosen: AuditFilters): Promise<void> {
      filters = chosen;
      await load();
    },
    async older(): Promise<void> {
      if (busy || cursor === null) return;
      busy = true;
      const turn = visit;
      view.show({ name: "loading_older" });
      const answer = await api.list({ before: cursor, ...filters });
      if (turn !== visit) return;
      busy = false;
      if (!answer.ok) {
        if (refused(answer.error)) return leave();
        return view.show({ name: "older_failed" });
      }
      const { events, next_before } = answer.value;
      cursor = next_before;
      view.addEvents(events);
      view.show({ name: "older_added", added: events.length });
      view.showOlder(cursor !== null);
    },
    hidden: forget,
    async restored(persisted: boolean): Promise<void> {
      if (persisted) await Promise.all([load(), loadSubjects()]);
    },
  };
}
