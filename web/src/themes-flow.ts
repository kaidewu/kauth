import type { ThemesApi } from "./api/themes";
import type { ApiFailure, ApiResult } from "./types/api";
import type { ThemeOverviewResponse } from "./types/theme";

export type ThemeNotice =
  | "checking"
  | "ready"
  | "list_failed"
  | "working"
  | "saved"
  | "not_found"
  | "unavailable"
  | "change_unknown"
  | "session_ended_unknown";

export interface ThemeState {
  name: ThemeNotice;
  /** The choices on screen may be out of date. */
  stale?: boolean;
}

/** `clientId` `null` is the default; `themeId` `null` returns an application to it. */
export interface ThemeChoice {
  clientId: string | null;
  themeId: string | null;
}

export interface ThemesDependencies {
  api: ThemesApi;
  navigate(path: "/"): void;
  /** The editor holds text that the server does not have: never drop the page. */
  unsaved(): boolean;
  view: {
    /** `announce` moves focus to the message; only for outcomes of a user action. */
    show(state: ThemeState, announce?: boolean): void;
    /** Unsaved choices survive a redraw; `undefined` drops everything. */
    showOverview(overview?: ThemeOverviewResponse): void;
  };
}

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";

export function createThemesFlow({ api, navigate, unsaved, view }: ThemesDependencies) {
  let busy = false;
  // Answers that arrive after the page was hidden, restored or left are dropped.
  let visit = 0;
  // Only the newest list is drawn: a refresh can overtake the list read after a change.
  let asked = 0;

  async function list() {
    const number = ++asked;
    const listed = await api.list();
    return { listed, latest: number === asked };
  }

  function leave(): void {
    if (unsaved()) {
      busy = false;
      return view.show({ name: "session_ended_unknown" });
    }
    visit += 1;
    view.showOverview();
    navigate("/");
  }

  function request({ clientId, themeId }: ThemeChoice): Promise<ApiResult<undefined>> | undefined {
    if (clientId === null) return themeId === null ? undefined : api.assignDefault(themeId);
    return themeId === null ? api.clear(clientId) : api.assign(clientId, themeId);
  }

  /** The themes changed: the list and the selects follow, the editor is left alone. */
  async function refresh(): Promise<void> {
    const turn = visit;
    const { listed, latest } = await list();
    // A refusal is the editor's to handle: it knows whether there is text to keep.
    if (turn === visit && latest && listed.ok) view.showOverview(listed.value);
  }

  async function load(): Promise<void> {
    const turn = visit;
    busy = true;
    view.showOverview();
    view.show({ name: "checking" });
    const { listed } = await list();
    if (turn !== visit) return;
    if (!listed.ok && refused(listed.error)) return leave();
    busy = false;
    if (!listed.ok) return view.show({ name: "list_failed" });
    view.showOverview(listed.value);
    view.show({ name: "ready" });
  }

  async function save(choice: ThemeChoice): Promise<void> {
    if (busy) return;
    const turn = visit;
    const sent = request(choice);
    if (!sent) return;
    busy = true;
    view.show({ name: "working" });
    const answer = await sent;
    if (turn !== visit) return;
    let notice: ThemeNotice = "saved";
    if (!answer.ok) {
      if (refused(answer.error)) return leave();
      if (answer.error === "unavailable") {
        busy = false;
        return view.show({ name: "unavailable" }, true);
      }
      notice = answer.error === "not_found" ? "not_found" : "change_unknown";
    }
    const { listed, latest } = await list();
    if (turn !== visit) return;
    if (!listed.ok && refused(listed.error)) return leave();
    if (listed.ok && latest) view.showOverview(listed.value);
    busy = false;
    view.show({ name: notice, stale: !listed.ok }, true);
  }

  return {
    load,
    save,
    refresh,
    hidden(): void {
      visit += 1;
      if (!unsaved()) view.showOverview();
    },
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      visit += 1;
      if (!unsaved()) return load();
      // What was in flight is gone, and the page must accept choices again.
      busy = false;
      view.show({ name: "ready" });
      await refresh();
    },
  };
}
