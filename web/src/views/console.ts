import type { ConsoleState, IssuedCode } from "../console-flow";
import type { AccountResponse } from "../types/account";
import { markCurrent } from "./list";

export const CONSOLE_MESSAGES = {
  checking: "Checking your session.",
  unchecked: "Your session could not be checked. Reload the page to try again.",
  list_failed: "The account list could not be read. Reload the page to try again.",
  working: "Working.",
  created: "User created. The one-time code is below.",
  reissued: "New code issued. The one-time code is below.",
  username_taken: "That username is already taken.",
  invalid_request: "That request was not accepted. Check the username rules.",
  account_not_pending: "That account is not pending, so no code was issued.",
  not_found: "That account was not found.",
  unavailable: "The service is unavailable. Try again in a moment.",
  no_answer:
    "The outcome is unknown. If the account is in the list, use New code. Reload the page if the list looks out of date.",
  outcome_unknown:
    "The outcome is unknown. Check the list before trying again. Reload the page if the list looks out of date.",
  renamed: "Account renamed.",
  renamed_stale: "Account renamed. The list may be out of date. Reload the page.",
  disabled: "Account disabled and its sessions ended.",
  disabled_stale:
    "Account disabled and its sessions ended. The list may be out of date. Reload the page.",
  cannot_disable_self: "You cannot disable your own account.",
  recovered: "Account recovered. The one-time code is below.",
  account_not_recoverable:
    "That account cannot be recovered here. It must be active and not your own.",
  recovery_unknown: "The outcome is unknown. If the account is now pending, use New code.",
  signing_out: "Signing out.",
  sign_out_unconfirmed:
    "Sign-out is not confirmed. Your session may still be active. Try again.",
  ready: "",
  sessions_failed: "The session list could not be read. Try again.",
  session_revoked: "Session revoked. That browser must sign in again.",
  session_revoked_stale:
    "Session revoked. That browser must sign in again. The list may be out of date. Reload the page.",
  session_not_active: "That session is no longer active.",
};

export function codeNote({ activation, reissued }: IssuedCode): string {
  const minutes = Math.floor(activation.expires_in_seconds / 60);
  const note = `It is shown once and expires in ${minutes} minutes. The user enters it at /enroll.`;
  return reissued ? `${note} The previous code no longer works.` : note;
}

const ROW_ACTIONS = {
  "new-code": "New code",
  rename: "Rename",
  recover: "Recover",
  disable: "Disable",
};

export type RowAction = keyof typeof ROW_ACTIONS;

export function rowActions(account: AccountResponse, signedInUsername: string): RowAction[] {
  const actions: RowAction[] = account.status === "pending" ? ["new-code", "rename"] : ["rename"];
  if (account.username !== signedInUsername) {
    if (account.status === "active") actions.push("recover");
    if (account.status !== "disabled") actions.push("disable");
  }
  return actions;
}

export function createConsoleView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const identity = element("identity");
  const signedInUser = element("signed-in-user");
  const signOut = element<HTMLButtonElement>("sign-out");
  const status = element<HTMLParagraphElement>("status");
  const activation = element("activation");
  const activationUser = element("activation-user");
  const activationCode = element("activation-code");
  const activationNote = element("activation-note");
  const management = element("management");
  const actions = element<HTMLFieldSetElement>("actions");
  const list = element<HTMLUListElement>("accounts");
  const form = element<HTMLFormElement>("create-account");
  const username = element<HTMLInputElement>("new-username");
  const renameDialog = element<HTMLDialogElement>("rename-dialog");
  const renameForm = element<HTMLFormElement>("rename-account");
  const renameUser = element("rename-user");
  const newName = element<HTMLInputElement>("new-name");
  const disableDialog = element<HTMLDialogElement>("disable-dialog");
  const disableForm = element<HTMLFormElement>("disable-account");
  const disableUser = element("disable-user");
  const recoverDialog = element<HTMLDialogElement>("recover-dialog");
  const recoverForm = element<HTMLFormElement>("recover-account");
  const recoverUser = element("recover-user");
  const createDialog = element<HTMLDialogElement>("create-dialog");
  const record = element("record");
  const recordName = element("record-name");
  const recordStatus = element("record-status");
  const recordRole = element("record-role");
  const recordActions = element("record-actions");
  let reissue: (accountId: string) => void = () => {};
  let targetId = "";
  let select: (account: AccountResponse) => void = () => {};
  let recorded: (account?: AccountResponse) => void = () => {};
  let self = "";
  let selected: AccountResponse | undefined;

  element("add").addEventListener("click", () => createDialog.showModal());
  element("create-cancel").addEventListener("click", () => createDialog.close());
  element("rename-cancel").addEventListener("click", () => renameDialog.close());
  element("disable-cancel").addEventListener("click", () => disableDialog.close());
  element("recover-cancel").addEventListener("click", () => recoverDialog.close());

  const open: Record<RowAction, (account: AccountResponse) => void> = {
    "new-code": (account) => reissue(account.id),
    rename: (account) => {
      targetId = account.id;
      renameUser.textContent = account.username;
      newName.value = account.username;
      renameDialog.showModal();
    },
    recover: (account) => {
      targetId = account.id;
      recoverUser.textContent = account.username;
      recoverDialog.showModal();
    },
    disable: (account) => {
      targetId = account.id;
      disableUser.textContent = account.username;
      disableDialog.showModal();
    },
  };

  function item(account: AccountResponse) {
    const row = root.createElement("li");
    const button = root.createElement("button");
    button.type = "button";
    button.id = `open-account-${account.id}`;
    const name = root.createElement("strong");
    name.id = `account-${account.id}`;
    name.textContent = account.username;
    const state = root.createElement("span");
    state.className = "state";
    state.dataset.state = account.status;
    state.textContent = account.status;
    button.append(name, " ", state);
    button.addEventListener("click", () => {
      drawRecord(account);
      select(account);
    });
    row.append(button);
    return row;
  }

  function action(kind: RowAction, account: AccountResponse) {
    const button = root.createElement("button");
    button.type = "button";
    button.id = `${kind}-${account.id}`;
    button.className = kind === "disable" ? "danger" : "";
    button.textContent = ROW_ACTIONS[kind];
    button.setAttribute("aria-labelledby", `${button.id} ${recordName.id}`);
    button.addEventListener("click", () => open[kind](account));
    return button;
  }

  function drawRecord(account?: AccountResponse) {
    selected = account;
    record.hidden = account === undefined;
    recordName.textContent = account?.username ?? "";
    recordStatus.textContent = account?.status ?? "";
    recordStatus.dataset.state = account?.status;
    recordRole.hidden = !account?.is_administrator;
    recordActions.replaceChildren(
      ...(account ? rowActions(account, self).map((kind) => action(kind, account)) : []),
    );
    markCurrent(list, account && `open-account-${account.id}`);
    recorded(account);
  }

  function showIdentity(username: string) {
    signedInUser.textContent = username;
    identity.hidden = false;
  }

  return {
    showIdentity,
    closeDialogs() {
      createDialog.close();
      renameDialog.close();
      disableDialog.close();
      recoverDialog.close();
    },
    onRecover(handler: (accountId: string) => void) {
      recoverForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId);
      });
    },
    onRename(handler: (accountId: string, username: string) => void) {
      renameForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId, newName.value);
      });
    },
    onDisable(handler: (accountId: string) => void) {
      disableForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId);
      });
    },
    onSignOut(handler: () => void) {
      signOut.addEventListener("click", handler);
    },
    onCreate(handler: (username: string) => void) {
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(username.value);
      });
    },
    onReissue(handler: (accountId: string) => void) {
      reissue = handler;
    },
    onSelect(handler: (account: AccountResponse) => void) {
      select = handler;
    },
    /** Called whenever a record is drawn, or with nothing when it is taken away. */
    onRecord(handler: (account?: AccountResponse) => void) {
      recorded = handler;
    },
    selected: () => selected,
    focusRecord() {
      recordName.focus();
    },
    show(state: ConsoleState, announce = false) {
      if (state.name === "signed_in") {
        showIdentity(state.username);
      } else if (state.name === "checking") {
        identity.hidden = true;
      }
      const busy = ["checking", "working", "signing_out"].includes(state.name);
      signOut.disabled = busy;
      actions.disabled = busy;
      status.textContent = state.name === "signed_in" ? "" : CONSOLE_MESSAGES[state.name];
      status.dataset.state = state.name;
      if (announce) status.focus();
    },
    showAccounts(accounts?: AccountResponse[], signedInUsername = "") {
      management.hidden = accounts === undefined;
      self = signedInUsername;
      list.replaceChildren(...(accounts ?? []).map(item));
      drawRecord(accounts?.find(({ id }) => id === selected?.id) ?? accounts?.[0]);
    },
    showCode(issued?: IssuedCode) {
      activation.hidden = issued === undefined;
      activationUser.textContent = issued?.account.username ?? "";
      activationCode.textContent = issued?.activation.code ?? "";
      activationNote.textContent = issued ? codeNote(issued) : "";
      if (issued) drawRecord(issued.account);
    },
    resetForm() {
      form.reset();
    },
  };
}
