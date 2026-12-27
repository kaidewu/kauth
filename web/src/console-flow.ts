import type { AccountsApi } from "./api/accounts";
import type { SessionApi } from "./api/session";
import type {
  AccountActivationResponse,
  AccountResponse,
  AccountSessionResponse,
} from "./types/account";
import type { ApiFailure, ApiResult } from "./types/api";
import type { GroupResponse } from "./types/group";

const FAILURES = [
  "username_taken",
  "invalid_request",
  "account_not_pending",
  "not_found",
  "unavailable",
  "cannot_disable_self",
  "account_not_recoverable",
  "account_not_active",
  "cannot_remove_own_role",
  "initial_administrator_protected",
] as const;

/** Outcomes after which the list on screen may be wrong. */
const STALE: readonly string[] = [
  "account_not_pending",
  "account_not_recoverable",
  "account_not_active",
  "not_found",
  "no_answer",
  "outcome_unknown",
  "recovery_unknown",
];

/** Actions that show no code. */
const CHANGES = [
  "renamed",
  "disabled",
  "reactivated",
  "role_granted",
  "role_removed",
  "email_set",
  "email_removed",
] as const;

type Change = (typeof CHANGES)[number];

/** Shown next to the email field, inside its dialog. */
export type EmailMessage = "working" | "invalid_request" | "email_taken";

export type ConsoleNotice =
  | (typeof FAILURES)[number]
  | "no_answer"
  | "outcome_unknown"
  | Change
  | `${Change}_stale`
  | "email_taken"
  | "email_invalid"
  | "checking"
  | "unchecked"
  | "list_failed"
  | "working"
  | "created"
  | "reissued"
  | "recovered"
  | "recovery_unknown"
  | "signing_out"
  | "sign_out_unconfirmed"
  | "ready"
  | "sessions_failed"
  | "session_revoked"
  | "session_revoked_stale"
  | "session_not_active";

export type ConsoleState = { name: ConsoleNotice } | { name: "signed_in"; username: string };

/** What the reactivation dialog knows about the account, read when it opens. */
export type Reactivation =
  | { state: "reading" | "unreadable" | "not_disabled" }
  | { state: "ready"; account: AccountResponse; groups: GroupResponse[] };

export type IssuedCode = AccountActivationResponse & { reissued: boolean };

export interface SessionPanel {
  account: AccountResponse;
  sessions: AccountSessionResponse[];
}

export interface ConsoleDependencies {
  api: SessionApi;
  accounts: AccountsApi;
  navigate(path: "/"): void;
  view: {
    show(state: ConsoleState, announce?: boolean): void;
    showIdentity(username: string): void;
    showAccounts(accounts?: AccountResponse[], signedInUsername?: string): void;
    showCode(issued?: IssuedCode): void;
    resetForm(): void;
    closeDialogs(): void;
    showSessions(panel?: SessionPanel): void;
    focusRecord(): void;
    openEmail(account: AccountResponse): void;
    showEmailMessage(message?: EmailMessage): void;
    emailOpen(): boolean;
    openReactivation(account: AccountResponse): void;
    showReactivation(shown: Reactivation): void;
  };
}

const refused = (error: ApiFailure) => error === "unauthenticated" || error === "forbidden";

export function createConsoleFlow({ api, accounts, navigate, view }: ConsoleDependencies) {
  let busy = false;
  // Answers that arrive after the page was hidden or restored are dropped.
  let visit = 0;
  let self = "";
  // Set while `self` may be outdated; the list is not drawn until a session read clears it.
  let selfUnsure = false;
  // The account whose sessions are on screen.
  let opened: AccountResponse | undefined;
  // Sessions read for a panel that was closed meanwhile are dropped.
  let look = 0;
  // Reads for an earlier or closed reactivation dialog are dropped.
  let asking = 0;

  function closeDialogs(): void {
    asking += 1;
    view.closeDialogs();
  }

  function closePanel(): void {
    look += 1;
    opened = undefined;
    view.showSessions();
  }

  // Returns false when the page was hidden or has been left.
  async function redrawAccounts(turn: number): Promise<boolean> {
    if (selfUnsure) {
      const read = await api.read();
      if (turn !== visit) return false;
      if (!read.ok) {
        if (!refused(read.error)) return true;
        navigate("/");
        return false;
      }
      if (!read.value.is_administrator) {
        navigate("/");
        return false;
      }
      self = read.value.username;
      selfUnsure = false;
      view.showIdentity(self);
    }
    const listed = await accounts.list();
    if (turn !== visit) return false;
    if (listed.ok) view.showAccounts(listed.value.accounts, self);
    else if (refused(listed.error)) {
      navigate("/");
      return false;
    }
    return true;
  }

  /** `left`: the caller must stop without touching the page. */
  async function drawSessions(
    account: AccountResponse,
    turn: number,
  ): Promise<"shown" | "left" | ApiFailure> {
    const listed = await accounts.sessions(account.id);
    if (turn !== visit) return "left";
    if (listed.ok) {
      opened = account;
      view.showSessions({ account, sessions: listed.value.sessions });
      return "shown";
    }
    if (refused(listed.error)) {
      navigate("/");
      return "left";
    }
    if (listed.error !== "not_found") return listed.error;
    closePanel();
    return (await redrawAccounts(turn)) ? "not_found" : "left";
  }

  async function openSessions(account: AccountResponse): Promise<void> {
    if (busy) return;
    busy = true;
    const turn = visit;
    closeDialogs();
    closePanel();
    view.show({ name: "working" });
    const outcome = await drawSessions(account, turn);
    if (outcome === "left") return;
    busy = false;
    if (outcome === "shown") {
      view.show({ name: "ready" });
      view.focusRecord();
    } else {
      const known = outcome === "not_found" || outcome === "unavailable";
      view.show({ name: known ? outcome : "sessions_failed" }, true);
    }
  }

  /** Fills in the sessions after another action: no message, no focus, silent when it fails. */
  async function previewSessions(account: AccountResponse): Promise<void> {
    if (busy || opened) return;
    closePanel();
    const [turn, glance] = [visit, look];
    const listed = await accounts.sessions(account.id);
    if (turn !== visit || glance !== look || !listed.ok) return;
    opened = account;
    view.showSessions({ account, sessions: listed.value.sessions });
  }

  async function revoke(sessionId: string): Promise<void> {
    const account = opened;
    if (busy || !account) return;
    busy = true;
    const turn = visit;
    view.show({ name: "working" });
    const answer = await accounts.revokeSession(account.id, sessionId);
    if (turn !== visit) return;

    let notice: ConsoleNotice = "session_revoked";
    if (!answer.ok) {
      if (refused(answer.error)) return navigate("/");
      if (answer.error === "not_found") notice = "session_not_active";
      else notice = answer.error === "unavailable" ? "unavailable" : "outcome_unknown";
    }
    if (notice !== "unavailable") {
      const outcome = await drawSessions(account, turn);
      if (outcome === "left") return;
      if (outcome === "not_found") notice = "not_found";
      else if (outcome !== "shown" && answer.ok) notice = "session_revoked_stale";
    }
    busy = false;
    view.show({ name: notice }, true);
  }

  async function load(): Promise<void> {
    const turn = visit;
    busy = true;
    closeDialogs();
    closePanel();
    view.showCode();
    view.showAccounts();
    view.show({ name: "checking" });
    const read = await api.read();
    if (turn !== visit) return;
    if (!read.ok || !read.value.is_administrator) {
      busy = false;
      if (read.ok || read.error === "unauthenticated") navigate("/");
      else view.show({ name: "unchecked" });
      return;
    }
    const listed = await accounts.list();
    if (turn !== visit) return;
    if (!listed.ok && refused(listed.error)) return navigate("/");
    busy = false;
    self = read.value.username;
    selfUnsure = false;
    view.show({ name: "signed_in", username: self });
    if (listed.ok) view.showAccounts(listed.value.accounts, self);
    else view.show({ name: "list_failed" });
  }

  async function act<T>(
    done: "created" | "reissued" | "recovered" | Change,
    request: () => Promise<ApiResult<T>>,
    succeeded?: (value: T) => void,
  ): Promise<void> {
    if (busy) return;
    busy = true;
    const turn = visit;
    closeDialogs();
    closePanel();
    view.showCode();
    view.show({ name: "working" });
    const answer = await request();
    if (turn !== visit) return;

    // No code is at stake after a change, so its refused reads are not ignored.
    const change = CHANGES.find((name) => name === done);
    let notice: ConsoleNotice = done;
    if (answer.ok) succeeded?.(answer.value);
    else {
      if (refused(answer.error)) return navigate("/");
      const unknown = done === "recovered" ? "recovery_unknown" : "no_answer";
      // A 503 can follow a saved reactivation, so the list is read again.
      const maybeSaved = done === "reactivated" && answer.error === "unavailable";
      notice =
        (maybeSaved ? undefined : FAILURES.find((failure) => failure === answer.error)) ??
        (change ? "outcome_unknown" : unknown);
    }

    // The name at the top may be the one just renamed.
    let name: string | undefined;
    let stale = false;
    const relist = answer.ok || STALE.includes(notice);
    selfUnsure ||= notice === "renamed" || notice === "outcome_unknown";
    if (selfUnsure && relist) {
      const read = await api.read();
      if (turn !== visit) return;
      if (read.ok) {
        if (!read.value.is_administrator) return navigate("/");
        name = read.value.username;
      } else if (refused(read.error)) return navigate("/");
      else stale = true;
    }

    // Without the current name the list could offer Disable on the own row.
    let list: AccountResponse[] | undefined;
    if (!stale && relist) {
      const listed = await accounts.list();
      if (turn !== visit) return;
      if (listed.ok) list = listed.value.accounts;
      // A shown code exists nowhere else, so a failed read never takes it away.
      else if (refused(listed.error) && (change || !answer.ok)) return navigate("/");
      else stale = true;
    }

    busy = false;
    if (name !== undefined) {
      self = name;
      selfUnsure = false;
      view.showIdentity(self);
    }
    if (list) view.showAccounts(list, self);
    if (stale && answer.ok && change) notice = `${change}_stale`;
    view.show({ name: notice }, true);
  }

  /** Sends with the dialog open, so that a refused address is corrected where it was typed. */
  async function setEmail(accountId: string, email: string): Promise<void> {
    if (busy) return;
    busy = true;
    const turn = visit;
    view.show({ name: "working" });
    view.showEmailMessage("working");
    const answer = await accounts.setEmail(accountId, { email });
    if (turn !== visit) return;
    busy = false;
    if (!answer.ok && (answer.error === "invalid_request" || answer.error === "email_taken")) {
      if (view.emailOpen()) {
        view.show({ name: "ready" });
        view.showEmailMessage(answer.error);
      } else {
        const name = answer.error === "email_taken" ? "email_taken" : "email_invalid";
        view.show({ name }, true);
      }
      return;
    }
    await act("email_set", async () => answer);
  }

  /** Reads what the account gets back. Nothing is busy, so that the opener keeps the focus. */
  async function askReactivation(account: AccountResponse): Promise<void> {
    if (busy) return;
    const ask = ++asking;
    view.openReactivation(account);
    const [groups, listed] = await Promise.all([accounts.groups(account.id), accounts.list()]);
    if (ask !== asking) return;
    if ((!groups.ok && refused(groups.error)) || (!listed.ok && refused(listed.error))) {
      return navigate("/");
    }
    const current = listed.ok
      ? listed.value.accounts.find(({ id }) => id === account.id)
      : undefined;
    if (!groups.ok || !current) view.showReactivation({ state: "unreadable" });
    else if (current.status !== "disabled") view.showReactivation({ state: "not_disabled" });
    else {
      view.showReactivation({ state: "ready", account: current, groups: groups.value.groups });
    }
  }

  const issue = (
    done: "created" | "reissued" | "recovered",
    request: () => Promise<ApiResult<AccountActivationResponse>>,
  ) =>
    act(done, request, (value) => {
      view.showCode({ ...value, reissued: done === "reissued" });
      if (done === "created") view.resetForm();
    });

  return {
    load,
    openSessions,
    previewSessions,
    revoke,
    setEmail,
    askReactivation,
    reactivate: (accountId: string) =>
      act("reactivated", () => accounts.reactivate(accountId)),
    removeEmail: (accountId: string) =>
      act("email_removed", () => accounts.removeEmail(accountId)),
    // Not while a request runs: its answer would land on this other opening.
    editEmail(account: AccountResponse): void {
      if (!busy) view.openEmail(account);
    },
    closeSessions(): void {
      if (!busy) closePanel();
    },
    create: (username: string) => issue("created", () => accounts.create({ username })),
    reissue: (accountId: string) => issue("reissued", () => accounts.reissue(accountId)),
    rename: (accountId: string, username: string) =>
      act("renamed", () => accounts.rename(accountId, { username })),
    disable: (accountId: string) => act("disabled", () => accounts.disable(accountId)),
    grantAdministrator: (accountId: string) =>
      act("role_granted", () => accounts.grantAdministrator(accountId)),
    revokeAdministrator: (accountId: string) =>
      act("role_removed", () => accounts.revokeAdministrator(accountId)),
    recover: (accountId: string) => issue("recovered", () => accounts.recover(accountId)),
    hidden(): void {
      visit += 1;
      closeDialogs();
      closePanel();
      view.showCode();
    },
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      visit += 1;
      await load();
    },
    async signOut(): Promise<void> {
      if (busy) return;
      busy = true;
      const turn = visit;
      view.showCode();
      view.show({ name: "signing_out" });
      const ended = await api.end();
      if (turn !== visit) return;
      if (ended.ok) return navigate("/");
      busy = false;
      view.show({ name: "sign_out_unconfirmed" }, true);
    },
  };
}
