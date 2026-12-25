import type { AuditApi } from "./api/audit";
import type { ApiFailure } from "./types/api";
import type { AuditEventResponse, AuditOperation } from "./types/audit";

export type AuditNotice =
  | "loading"
  | "ready"
  | "empty"
  | "list_failed"
  | "loading_older"
  | "older_added"
  | "older_failed";

export interface AuditState {
  name: AuditNotice;
  /** How many events "older_added" brought. */
  added?: number;
}

export interface AuditDependencies {
  api: AuditApi;
  navigate(path: "/"): void;
  view: {
    show(state: AuditState): void;
    /** Replaces the list. */
    showEvents(events: AuditEventResponse[]): void;
    addEvents(events: AuditEventResponse[]): void;
    showOlder(more: boolean): void;
  };
}

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";

export function createAuditFlow({ api, navigate, view }: AuditDependencies) {
  // Answers that arrive after a new filter, or after the page was hidden, are dropped.
  let visit = 0;
  let operation: AuditOperation | undefined;
  let cursor: number | null = null;
  let busy = false;

  function clear(): void {
    visit += 1;
    cursor = null;
    busy = false;
    view.showEvents([]);
    view.showOlder(false);
  }

  function leave(): void {
    clear();
    navigate("/");
  }

  async function load(): Promise<void> {
    clear();
    const turn = visit;
    busy = true;
    view.show({ name: "loading" });
    const answer = await api.list({ operation });
    if (turn !== visit) return;
    busy = false;
    if (!answer.ok) {
      if (refused(answer.error)) return leave();
      return view.show({ name: "list_failed" });
    }
    const { events, next_before } = answer.value;
    cursor = next_before;
    view.showEvents(events);
    view.show({ name: events.length === 0 ? "empty" : "ready" });
    view.showOlder(cursor !== null);
  }

  return {
    load,
    async filter(chosen?: AuditOperation): Promise<void> {
      operation = chosen;
      await load();
    },
    async older(): Promise<void> {
      if (busy || cursor === null) return;
      busy = true;
      const turn = visit;
      view.show({ name: "loading_older" });
      const answer = await api.list({ before: cursor, operation });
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
    hidden: clear,
    async restored(persisted: boolean): Promise<void> {
      if (persisted) await load();
    },
  };
}
