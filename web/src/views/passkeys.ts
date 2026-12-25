import type { PasskeyNotice, PasskeyState } from "../passkeys-flow";
import type { PasskeyResponse } from "../types/passkey";
import { localTime, timeLine } from "./time";

export const PASSKEY_MESSAGES: Record<PasskeyNotice, string> = {
  unsupported: "This page needs a current browser with passkey support.",
  checking: "Reading your passkeys.",
  ready: "",
  list_failed: "The passkey list could not be read. Reload the page to try again.",
  working: "Working. Follow your browser's passkey prompt.",
  confirmed: "Confirmed. Now create the new passkey.",
  add_cancelled: "Nothing was added.",
  added: "Passkey added.",
  removed: "Passkey removed and your other sessions ended.",
  cancelled: "The passkey prompt was cancelled or timed out. Nothing changed.",
  duplicate: "That device already has a passkey for this account.",
  rejected: "The passkey was not accepted. Start again.",
  last_passkey: "Your only passkey cannot be removed. Add another first.",
  not_found: "That passkey was not found.",
  outcome_unknown: "The outcome is unknown. Check the list before trying again.",
  unavailable: "The service is unavailable. Try again in a moment.",
  failed: "That did not work. Try again.",
  signing_out: "Signing out.",
  sign_out_unconfirmed:
    "Sign-out is not confirmed. Your session may still be active. Try again.",
};

const STALE_NOTE = "The list may be out of date. Reload the page.";

export function statusText({ name, stale }: PasskeyState): string {
  return stale ? `${PASSKEY_MESSAGES[name]} ${STALE_NOTE}` : PASSKEY_MESSAGES[name];
}

export const canRemove = (passkeys: PasskeyResponse[]) => passkeys.length > 1;

export function createPasskeysView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const status = element<HTMLParagraphElement>("status");
  const management = element("management");
  const actions = element<HTMLFieldSetElement>("actions");
  const only = element("only-passkey");
  const list = element<HTMLUListElement>("passkeys");
  const addButton = element<HTMLButtonElement>("add-passkey");
  const createPanel = element("create-panel");
  const createButton = element<HTMLButtonElement>("create-passkey");
  const createCancel = element<HTMLButtonElement>("create-cancel");
  const dialog = element<HTMLDialogElement>("remove-dialog");
  const removeForm = element<HTMLFormElement>("remove-passkey");
  const removeAdded = element("remove-added");
  const signOut = element<HTMLButtonElement>("sign-out");
  let targetId = "";

  element("remove-cancel").addEventListener("click", () => dialog.close());

  function item(passkey: PasskeyResponse, removable: boolean) {
    const row = root.createElement("li");
    const added = timeLine(root, `added-${passkey.id}`, "Added", passkey.created_at);
    let used: HTMLSpanElement;
    if (passkey.last_used_at === null) {
      used = root.createElement("span");
      used.textContent = "No use recorded";
    } else used = timeLine(root, `used-${passkey.id}`, "Last used", passkey.last_used_at);
    const facts = root.createElement("div");
    facts.append(added, used);
    row.append(facts);
    if (removable) {
      const button = root.createElement("button");
      button.type = "button";
      button.id = `remove-${passkey.id}`;
      button.textContent = "Remove";
      button.setAttribute("aria-labelledby", `${button.id} ${added.id}`);
      button.addEventListener("click", () => {
        targetId = passkey.id;
        removeAdded.textContent = localTime(passkey.created_at).text;
        dialog.showModal();
      });
      row.append(button);
    }
    return row;
  }

  return {
    onAdd(handler: () => void) {
      addButton.addEventListener("click", handler);
    },
    onCreate(handler: () => void) {
      createButton.addEventListener("click", handler);
    },
    onCreateCancel(handler: () => void) {
      createCancel.addEventListener("click", handler);
    },
    onRemove(handler: (passkeyId: string) => void) {
      removeForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(targetId);
      });
    },
    onSignOut(handler: () => void) {
      signOut.addEventListener("click", handler);
    },
    show(state: PasskeyState, announce = false) {
      const busy = ["checking", "working", "signing_out"].includes(state.name);
      signOut.disabled = busy;
      actions.disabled = busy;
      status.textContent = statusText(state);
      status.dataset.state = state.name;
      if (announce) status.focus();
    },
    showList(passkeys?: PasskeyResponse[]) {
      management.hidden = passkeys === undefined;
      const all = passkeys ?? [];
      only.hidden = all.length !== 1;
      list.replaceChildren(...all.map((passkey) => item(passkey, canRemove(all))));
    },
    showCreate(open: boolean) {
      createPanel.hidden = !open;
      addButton.hidden = open;
    },
    closeDialogs() {
      dialog.close();
    },
  };
}
