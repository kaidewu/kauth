import type { ConsoleState, EmailMessage, IssuedCode, Reactivation } from "../console-flow";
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
  reactivated: "Account reactivated. If it is now pending, use New code.",
  reactivated_stale:
    "Account reactivated. If it is now pending, use New code. The list may be out of date. Reload the page.",
  cannot_disable_self: "You cannot disable your own account.",
  role_granted: "Administrator role given.",
  role_granted_stale:
    "Administrator role given. The list may be out of date. Reload the page.",
  role_removed: "Administrator role removed.",
  role_removed_stale:
    "Administrator role removed. The list may be out of date. Reload the page.",
  account_not_active: "That account is not active, so its role did not change.",
  cannot_remove_own_role: "You cannot remove your own administrator role.",
  initial_administrator_protected:
    "The first administrator keeps the role and cannot be disabled. Recovery from the command line needs that account.",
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
  email_set: "Email saved.",
  email_set_stale: "Email saved. The list may be out of date. Reload the page.",
  email_taken: "Email not saved. Another account already has this email.",
  email_invalid: "Email not saved. Enter an address like name@example.com.",
  email_removed: "Email removed.",
  email_removed_stale: "Email removed. The list may be out of date. Reload the page.",
};

export const EMAIL_MESSAGES: Record<EmailMessage, string> = {
  working: "Working.",
  invalid_request: "Enter an address like name@example.com.",
  email_taken: "Another account already has this email.",
};

const NO_EMAIL = "No email";

export function codeNote({ activation, reissued }: IssuedCode): string {
  const minutes = Math.floor(activation.expires_in_seconds / 60);
  const note = `It is shown once and expires in ${minutes} minutes. The user enters it at /enroll.`;
  return reissued ? `${note} The previous code no longer works.` : note;
}

const ROW_ACTIONS = {
  "new-code": "New code",
  rename: "Rename",
  "edit-email": "Edit email",
  reactivate: "Reactivate",
  "make-admin": "Make administrator",
  "remove-admin": "Remove administrator",
  recover: "Recover",
  disable: "Disable",
};

export type RowAction = keyof typeof ROW_ACTIONS;

export function rowActions(account: AccountResponse, signedInUsername: string): RowAction[] {
  const actions: RowAction[] = account.status === "pending" ? ["new-code"] : [];
  actions.push("rename", "edit-email");
  if (account.username !== signedInUsername) {
    if (account.status === "active") {
      actions.push(account.is_administrator ? "remove-admin" : "make-admin", "recover");
    }
    actions.push(account.status === "disabled" ? "reactivate" : "disable");
  }
  return actions;
}

export function reactivationText(shown: Reactivation): string {
  switch (shown.state) {
    case "reading":
      return "Reading its groups.";
    case "unreadable":
      return "Its groups could not be read, so it cannot be reactivated now. Close this and try again.";
    case "not_disabled":
      return "This account is no longer disabled. Reload the page.";
    case "ready": {
      const role = shown.account.is_administrator ? "an" : "not an";
      const names = new Intl.ListFormat("en").format(shown.groups.map(({ name }) => name));
      const groups = names ? `Groups: ${names}.` : "It is in no groups.";
      return `It is ${role} administrator. ${groups}`;
    }
  }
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
  const reactivateDialog = element<HTMLDialogElement>("reactivate-dialog");
  const reactivateForm = element<HTMLFormElement>("reactivate-account");
  const reactivateUser = element("reactivate-user");
  const reactivateFound = element("reactivate-found");
  const reactivateSubmit = element<HTMLButtonElement>("reactivate-submit");
  const grantDialog = element<HTMLDialogElement>("grant-dialog");
  const grantForm = element<HTMLFormElement>("grant-administrator");
  const grantUser = element("grant-user");
  const revokeDialog = element<HTMLDialogElement>("revoke-dialog");
  const revokeForm = element<HTMLFormElement>("revoke-administrator");
  const revokeUser = element("revoke-user");
  const createDialog = element<HTMLDialogElement>("create-dialog");
  const emailDialog = element<HTMLDialogElement>("email-dialog");
  const emailForm = element<HTMLFormElement>("set-email");
  const emailUser = element("email-user");
  const emailInput = element<HTMLInputElement>("account-email");
  const emailMessage = element("email-message");
  const emailRemove = element<HTMLButtonElement>("email-remove");
  const recordEmail = element("record-email");
  const record = element("record");
  const recordName = element("record-name");
  const recordStatus = element("record-status");
  const recordRole = element("record-role");
  const recordActions = element("record-actions");
  let reissue: (accountId: string) => void = () => {};
  let targetId = "";
  let select: (account: AccountResponse) => void = () => {};
  let editEmail: (account: AccountResponse) => void = () => {};
  let askReactivation: (account: AccountResponse) => void = () => {};
  let reactivatable = false;
  let recorded: (account?: AccountResponse) => void = () => {};
  let self = "";
  let selected: AccountResponse | undefined;

  element("add").addEventListener("click", () => createDialog.showModal());
  element("create-cancel").addEventListener("click", () => createDialog.close());
  element("rename-cancel").addEventListener("click", () => renameDialog.close());
  element("disable-cancel").addEventListener("click", () => disableDialog.close());
  element("recover-cancel").addEventListener("click", () => recoverDialog.close());
  element("reactivate-cancel").addEventListener("click", () => reactivateDialog.close());
  element("grant-cancel").addEventListener("click", () => grantDialog.close());
  element("revoke-cancel").addEventListener("click", () => revokeDialog.close());
  element("email-cancel").addEventListener("click", () => emailDialog.close());

  function showEmailMessage(message?: EmailMessage) {
    emailMessage.textContent = message ? EMAIL_MESSAGES[message] : "";
    emailMessage.dataset.state = message;
    if (message && message !== "working") {
      emailInput.setAttribute("aria-invalid", "true");
      emailInput.focus();
    } else emailInput.removeAttribute("aria-invalid");
  }

  function showReactivation(shown: Reactivation) {
    reactivatable = shown.state === "ready";
    reactivateSubmit.hidden = !reactivatable;
    reactivateFound.textContent = reactivationText(shown);
  }

  const open: Record<RowAction, (account: AccountResponse) => void> = {
    "new-code": (account) => reissue(account.id),
    rename: (account) => {
      targetId = account.id;
      renameUser.textContent = account.username;
      newName.value = account.username;
      renameDialog.showModal();
    },
    "edit-email": (account) => editEmail(account),
    reactivate: (account) => askReactivation(account),
    "make-admin": (account) => {
      targetId = account.id;
      grantUser.textContent = account.username;
      grantDialog.showModal();
    },
    "remove-admin": (account) => {
      targetId = account.id;
      revokeUser.textContent = account.username;
      revokeDialog.showModal();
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
    const email = root.createElement("span");
    email.className = "email";
    email.textContent = account.email ?? NO_EMAIL;
    button.append(name, " ", state, " ", email);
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
    recordEmail.textContent = account ? (account.email ?? NO_EMAIL) : "";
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
      reactivateDialog.close();
      recoverDialog.close();
      grantDialog.close();
      revokeDialog.close();
      emailDialog.close();
    },
    openEmail(account: AccountResponse) {
      targetId = account.id;
      emailUser.textContent = account.username;
      emailInput.value = account.email ?? "";
      emailRemove.hidden = account.email === null;
      showEmailMessage();
      emailDialog.showModal();
    },
    openReactivation(account: AccountResponse) {
      targetId = account.id;
      reactivateUser.textContent = account.username;
      showReactivation({ state: "reading" });
      reactivateDialog.showModal();
    },
    showReactivation,
    onAskReactivation(handler: (account: AccountResponse) => void) {
      askReactivation = handler;
    },
    onReactivate(handler: (accountId: string) => void) {
      reactivateForm.addEventListener("submit", (event) => {
        event.preventDefault();
        if (reactivatable) handler(targetId);
      });
    },
    showEmailMessage,
    emailOpen: () => emailDialog.open,
    onEditEmail(handler: (account: AccountResponse) => void) {
      editEmail = handler;
    },
    onSetEmail(handler: (accountId: string, email: string) => void) {
      emailForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId, emailInput.value);
      });
    },
    onRemoveEmail(handler: (accountId: string) => void) {
      emailRemove.addEventListener("click", () => handler(targetId));
    },
    onGrantAdministrator(handler: (accountId: string) => void) {
      grantForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId);
      });
    },
    onRevokeAdministrator(handler: (accountId: string) => void) {
      revokeForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId);
      });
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
