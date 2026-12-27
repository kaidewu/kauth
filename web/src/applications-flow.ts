import type { ApplicationsApi } from "./api/applications";
import type { GroupsApi } from "./api/groups";
import type { ApiFailure, ApiResult } from "./types/api";
import type { ApplicationRegistrationResponse, ApplicationResponse } from "./types/application";
import type { GroupResponse } from "./types/group";

export type ApplicationNotice =
  | "checking"
  | "ready"
  | "list_failed"
  | "working"
  | "registered"
  | "application_name_taken"
  | "invalid_request"
  | "unavailable"
  | "outcome_unknown"
  | "groups_failed"
  | "group_allowed"
  | "group_removed"
  | "group_allowed_unread"
  | "group_removed_unread"
  | "not_found"
  | "change_unknown"
  | "signed_out"
  | "edited"
  | "secret_renewed"
  | "secret_unknown"
  | "deleted";

export interface ApplicationState {
  name: ApplicationNotice;
  /** The list on screen may be out of date. */
  stale?: boolean;
}

export interface GroupPanel {
  application: ApplicationResponse;
  allowed: GroupResponse[];
  /** Every group that is not allowed yet. */
  candidates: GroupResponse[];
}

export interface ApplicationsDependencies {
  api: ApplicationsApi;
  groups: Pick<GroupsApi, "list">;
  navigate(path: "/"): void;
  view: {
    /** `announce` moves focus to the message; only for outcomes of a user action. */
    show(state: ApplicationState, announce?: boolean): void;
    showApplications(applications?: ApplicationResponse[]): void;
    /** The only copy of the client secret; `undefined` destroys it. */
    showResult(registration?: ApplicationRegistrationResponse): void;
    /** The shown secret keeps its value. */
    renameResult(name: string): void;
    showGroups(panel?: GroupPanel): void;
    focusGroups(): void;
    resetForm(): void;
  };
}

/** `left`: the caller must stop without touching the page. */
type Drawn = "shown" | "left" | ApiFailure;

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";

const lines = (text: string) =>
  text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);

export function createApplicationsFlow({ api, groups, navigate, view }: ApplicationsDependencies) {
  let busy = false;
  // Answers that arrive after the page was hidden, restored or left are dropped.
  let visit = 0;
  // The application whose allowed groups are on screen.
  let opened: ApplicationResponse | undefined;
  // The client id of the shown secret; the secret itself stays in the view.
  let secretOf: string | undefined;
  // A renewal without answer survives `hidden`: the old secret may be dead.
  let renewing = false;
  // Groups read for a panel that was closed meanwhile are dropped.
  let look = 0;

  function closePanel(): void {
    look += 1;
    opened = undefined;
    view.showGroups();
  }

  function clearResult(): void {
    secretOf = undefined;
    view.showResult();
  }

  function leave(): void {
    visit += 1;
    closePanel();
    clearResult();
    navigate("/");
  }

  function finish(name: ApplicationNotice, stale = false): void {
    busy = false;
    view.show({ name, stale }, true);
  }

  // Never navigates: after a registration, leaving would destroy the shown secret.
  async function drawList(turn: number): Promise<Drawn> {
    const listed = await api.list();
    if (turn !== visit) return "left";
    if (!listed.ok) return listed.error;
    view.showApplications(listed.value.applications);
    return "shown";
  }

  /** A refused panel call. Leaving would destroy a shown secret, so then the page stays. */
  function signedOut(): void {
    if (secretOf === undefined) return leave();
    closePanel();
    finish("signed_out");
  }

  async function drawPanel(application: ApplicationResponse, turn: number): Promise<Drawn> {
    const glance = look;
    const [allowed, all] = await Promise.all([api.groups(application.client_id), groups.list()]);
    if (turn !== visit || glance !== look) return "left";
    if (allowed.ok && all.ok) {
      const ids = new Set(allowed.value.groups.map((group) => group.id));
      const candidates = all.value.groups.filter((group) => !ids.has(group.id));
      opened = application;
      view.showGroups({ application, allowed: allowed.value.groups, candidates });
      return "shown";
    }
    const errors = [allowed, all].flatMap((read) => (read.ok ? [] : [read.error]));
    return (
      errors.find(refused) ?? errors.find((error) => error === "not_found") ?? errors[0]
    );
  }

  /** The application or the group is gone: the panel closes and the list is read again. */
  async function gone(turn: number): Promise<void> {
    closePanel();
    const drawn = await drawList(turn);
    if (drawn === "left") return;
    if (drawn !== "shown" && refused(drawn)) return signedOut();
    finish("not_found", drawn !== "shown");
  }

  /** A change without a known outcome: the commit may have happened. */
  async function unknownChange(turn: number): Promise<void> {
    closePanel();
    const drawn = await drawList(turn);
    if (drawn === "left") return;
    if (drawn !== "shown" && refused(drawn)) return signedOut();
    finish("change_unknown", drawn !== "shown");
  }

  function start(): number | undefined {
    if (busy) return undefined;
    busy = true;
    view.show({ name: "working" });
    return visit;
  }

  async function changeGroup(
    done: "group_allowed" | "group_removed",
    request: (clientId: string) => Promise<ApiResult<undefined>>,
  ): Promise<void> {
    const application = opened;
    if (!application) return;
    const turn = start();
    if (turn === undefined) return;
    const answer = await request(application.client_id);
    if (turn !== visit) return;
    if (!answer.ok) {
      if (refused(answer.error)) return signedOut();
      if (answer.error === "not_found") return gone(turn);
      if (answer.error === "unavailable") return finish("unavailable");
    }
    const drawn = await drawPanel(application, turn);
    if (drawn === "left") return;
    if (drawn !== "shown") {
      if (refused(drawn)) return signedOut();
      if (drawn === "not_found") return gone(turn);
      closePanel();
    }
    if (!answer.ok) return finish("change_unknown", drawn !== "shown");
    finish(drawn === "shown" ? done : `${done}_unread`);
  }

  async function load(): Promise<void> {
    const turn = visit;
    busy = true;
    closePanel();
    clearResult();
    view.showApplications();
    view.show({ name: "checking" });
    const drawn = await drawList(turn);
    if (drawn === "left") return;
    if (drawn !== "shown" && refused(drawn)) return leave();
    busy = false;
    if (drawn !== "shown") return view.show({ name: "list_failed" });
    if (!renewing) return view.show({ name: "ready" });
    renewing = false;
    view.show({ name: "secret_unknown" }, true);
  }

  async function edit(name: string, callbacks: string, signOutAddresses: string): Promise<void> {
    const application = opened;
    if (!application) return;
    const turn = start();
    if (turn === undefined) return;
    const answer = await api.edit(application.client_id, {
      name,
      callbacks: lines(callbacks),
      sign_out_addresses: lines(signOutAddresses),
    });
    if (turn !== visit) return;
    if (!answer.ok) {
      const { error } = answer;
      if (refused(error)) return signedOut();
      if (error === "not_found") return gone(turn);
      if (error === "application_name_taken" || error === "invalid_request") return finish(error);
      // Also `unavailable`.
      return unknownChange(turn);
    }
    if (secretOf === application.client_id) view.renameResult(answer.value.name);
    let drawn = await drawList(turn);
    if (drawn === "shown") drawn = await drawPanel(answer.value, turn);
    if (drawn === "left") return;
    if (drawn !== "shown") closePanel();
    finish("edited", drawn !== "shown");
  }

  async function renewSecret(): Promise<void> {
    const application = opened;
    if (!application) return;
    const turn = start();
    if (turn === undefined) return;
    renewing = true;
    const answer = await api.renewSecret(application.client_id);
    if (turn !== visit) return;
    renewing = false;
    if (answer.ok) {
      secretOf = application.client_id;
      view.showResult(answer.value);
      return finish("secret_renewed");
    }
    if (refused(answer.error)) return signedOut();
    if (answer.error === "not_found") return gone(turn);
    if (secretOf === application.client_id) clearResult();
    finish("secret_unknown");
  }

  async function remove(): Promise<void> {
    const application = opened;
    if (!application) return;
    const turn = start();
    if (turn === undefined) return;
    const answer = await api.remove(application.client_id);
    if (turn !== visit) return;
    // Gone either way, so its secret is dead. Another application's secret stays.
    if (answer.ok || answer.error === "not_found") {
      if (secretOf === application.client_id) clearResult();
    }
    if (!answer.ok) {
      if (refused(answer.error)) return signedOut();
      if (answer.error === "not_found") return gone(turn);
      return unknownChange(turn);
    }
    closePanel();
    const drawn = await drawList(turn);
    if (drawn === "left") return;
    // Never leaves on a failed read: another secret may be on screen.
    finish("deleted", drawn !== "shown");
  }

  return {
    load,
    edit,
    renewSecret,
    remove,
    /** Answers the application only when it was registered. */
    async register(
      name: string,
      callbacks: string,
      signOutAddresses = "",
    ): Promise<ApplicationResponse | undefined> {
      if (busy) return;
      busy = true;
      view.show({ name: "working" });
      const turn = visit;
      const answer = await api.register({
        name,
        callbacks: lines(callbacks),
        sign_out_addresses: lines(signOutAddresses),
      });
      if (turn !== visit) return;
      let notice: ApplicationNotice = "registered";
      if (answer.ok) {
        secretOf = answer.value.application.client_id;
        view.showResult(answer.value);
        view.resetForm();
      } else {
        const { error } = answer;
        if (refused(error)) return void leave();
        if (
          error === "application_name_taken" ||
          error === "invalid_request" ||
          error === "unavailable"
        ) {
          return void finish(error);
        }
        notice = "outcome_unknown";
      }
      const drawn = await drawList(turn);
      if (drawn === "left") return;
      finish(notice, drawn !== "shown");
      return answer.ok ? answer.value.application : undefined;
    },
    /**
     * Opens an application the user did not ask for: no message, no focus, and silent when it
     * fails, so that it can never take a shown secret away.
     */
    async preview(application: ApplicationResponse): Promise<void> {
      if (busy) return;
      closePanel();
      await drawPanel(application, visit);
    },
    async open(application: ApplicationResponse): Promise<void> {
      const turn = start();
      if (turn === undefined) return;
      closePanel();
      const drawn = await drawPanel(application, turn);
      if (drawn === "left") return;
      if (drawn !== "shown") {
        if (refused(drawn)) return signedOut();
        if (drawn === "not_found") return gone(turn);
        return finish("groups_failed");
      }
      busy = false;
      view.show({ name: "ready" });
      view.focusGroups();
    },
    allowGroup: (groupId: string) =>
      changeGroup("group_allowed", (clientId) => api.allowGroup(clientId, groupId)),
    removeGroup: (groupId: string) =>
      changeGroup("group_removed", (clientId) => api.removeGroup(clientId, groupId)),
    hidden(): void {
      visit += 1;
      closePanel();
      clearResult();
    },
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      visit += 1;
      await load();
    },
  };
}
