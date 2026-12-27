import type { ApplicationState, GroupPanel } from "../applications-flow";
import type { ApplicationRegistrationResponse, ApplicationResponse } from "../types/application";
import type { GroupResponse } from "../types/group";
import { createDeleteDialog } from "./delete-dialog";
import { markCurrent } from "./list";

export const APPLICATION_MESSAGES: Record<ApplicationState["name"], string> = {
  checking: "Reading the applications.",
  ready: "",
  list_failed: "The application list could not be read. Reload the page to try again.",
  working: "Working.",
  registered: "Application registered. The client secret is below.",
  application_name_taken: "That application name is already taken.",
  invalid_request: "That request was not accepted. Check the name and address rules.",
  unavailable: "The service is unavailable. Try again in a moment.",
  outcome_unknown:
    "The outcome is unknown. If the application is in the list, its secret is lost: open it and renew the client secret.",
  edited: "Application saved.",
  secret_renewed: "Client secret renewed. The new one is below.",
  secret_unknown:
    "The outcome is unknown. The old client secret may no longer work. Renew it again.",
  groups_failed: "The allowed groups could not be read. Try again.",
  group_allowed: "Group allowed.",
  group_removed: "Group removed.",
  group_allowed_unread: "Group allowed. The allowed groups could not be read. Try again.",
  group_removed_unread: "Group removed. The allowed groups could not be read. Try again.",
  not_found: "That application or group was not found.",
  change_unknown: "The outcome is unknown. Check the list before trying again.",
  signed_out:
    "You are no longer signed in as an administrator. Store the client secret, then reload the page.",
  deleted: "Application deleted.",
};

export const DELETE_NOTE =
  "Its allowed groups, codes and refresh tokens are deleted with it; the groups themselves stay. " +
  "The application's own session stays open until the application ends it, and tokens already " +
  "issued work for up to 5 minutes. This cannot be undone.";

const STALE_NOTE =
  "The list may be out of date. Store any secret shown here before reloading the page.";

export function statusText({ name, stale }: ApplicationState): string {
  return stale ? `${APPLICATION_MESSAGES[name]} ${STALE_NOTE}` : APPLICATION_MESSAGES[name];
}

export function createApplicationsView(root: Document, issuer: string) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const status = element<HTMLParagraphElement>("status");
  const management = element("management");
  const actions = element<HTMLFieldSetElement>("actions");
  const noApplications = element("no-applications");
  const list = element<HTMLUListElement>("applications");
  const result = element("registration");
  const form = element<HTMLFormElement>("register-application");
  const newName = element<HTMLInputElement>("new-application");
  const newCallbacks = element<HTMLTextAreaElement>("new-callbacks");
  const newSignOuts = element<HTMLTextAreaElement>("new-sign-out-addresses");
  const panel = element("group-panel");
  const title = element("allowed-title");
  const applicationName = element("allowed-application");
  const noAllowed = element("no-allowed");
  const allowedList = element<HTMLUListElement>("allowed");
  const allowForm = element<HTMLFormElement>("allow-group");
  const newAllowed = element<HTMLSelectElement>("new-allowed");
  const noCandidates = element("no-candidates");
  const createDialog = element<HTMLDialogElement>("create-dialog");
  const editDialog = element<HTMLDialogElement>("edit-dialog");
  const editForm = element<HTMLFormElement>("edit-application");
  const editedName = element<HTMLInputElement>("edit-new-name");
  const editedCallbacks = element<HTMLTextAreaElement>("edit-callbacks");
  const editedSignOuts = element<HTMLTextAreaElement>("edit-sign-out-addresses");
  const renewDialog = element<HTMLDialogElement>("renew-dialog");
  const deleteDialog = createDeleteDialog(root);
  let current: ApplicationResponse | undefined;
  let listed: ApplicationResponse[] = [];
  let openedId = "";
  let open: (application: ApplicationResponse) => void = () => {};
  let remove: (groupId: string) => void = () => {};

  element("add").addEventListener("click", () => createDialog.showModal());
  element("create-cancel").addEventListener("click", () => createDialog.close());
  element("edit-open").addEventListener("click", () => editDialog.showModal());
  element("edit-cancel").addEventListener("click", () => {
    editForm.reset();
    editDialog.close();
  });
  editDialog.addEventListener("cancel", () => editForm.reset());
  element("renew-open").addEventListener("click", () => renewDialog.showModal());
  element("renew-cancel").addEventListener("click", () => renewDialog.close());
  element("delete-open").addEventListener("click", () => {
    if (current) deleteDialog.open({ name: current.name, note: DELETE_NOTE });
  });

  function text<K extends keyof HTMLElementTagNameMap>(tag: K, content: string) {
    const node = root.createElement(tag);
    node.textContent = content;
    return node;
  }

  function row(application: ApplicationResponse) {
    const button = text("button", "");
    button.type = "button";
    button.id = `allowed-groups-${application.client_id}`;
    const name = text("strong", application.name);
    name.id = `application-${application.client_id}`;
    button.append(name);
    button.addEventListener("click", () => open(application));
    const item = root.createElement("li");
    item.append(button);
    return item;
  }

  function allowedRow({ id, name }: GroupResponse) {
    const label = text("strong", name);
    label.id = `allowed-${id}`;
    const button = text("button", "Remove");
    button.type = "button";
    button.id = `remove-${id}`;
    button.setAttribute("aria-labelledby", `${button.id} ${label.id}`);
    button.addEventListener("click", () => remove(id));
    const item = root.createElement("li");
    item.append(label, button);
    return item;
  }

  function option({ id, name }: GroupResponse) {
    const choice = text("option", name);
    choice.value = id;
    return choice;
  }

  return {
    onRegister(handler: (name: string, callbacks: string, signOutAddresses: string) => void) {
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        // The message is behind an open dialog, where it could not take the focus.
        createDialog.close();
        handler(newName.value, newCallbacks.value, newSignOuts.value);
      });
    },
    onEdit(handler: (name: string, callbacks: string, signOutAddresses: string) => void) {
      editForm.addEventListener("submit", (event) => {
        event.preventDefault();
        // No reset: after a refusal the dialog opens again with what was typed.
        editDialog.close();
        handler(editedName.value, editedCallbacks.value, editedSignOuts.value);
      });
    },
    onRenew(handler: () => void) {
      element("renew-form").addEventListener("submit", (event) => {
        event.preventDefault();
        renewDialog.close();
        handler();
      });
    },
    onDelete(handler: () => void) {
      deleteDialog.onConfirm(handler);
    },
    renameResult(name: string) {
      element("registered-name").textContent = name;
    },
    onOpen(handler: (application: ApplicationResponse) => void) {
      open = handler;
    },
    onRemove(handler: (groupId: string) => void) {
      remove = handler;
    },
    onAllow(handler: (groupId: string) => void) {
      allowForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(newAllowed.value);
      });
    },
    firstApplication: (): ApplicationResponse | undefined => listed[0],
    showGroups(shown?: GroupPanel) {
      panel.hidden = shown === undefined;
      const { client_id = "", name = "", callbacks = [] } = shown?.application ?? {};
      const signOuts = shown?.application.sign_out_addresses ?? [];
      applicationName.textContent = name;
      element("edit-name").textContent = name;
      element("renew-name").textContent = name;
      editedName.defaultValue = name;
      editedCallbacks.defaultValue = callbacks.join("\n");
      editedSignOuts.defaultValue = signOuts.join("\n");
      editForm.reset();
      current = shown?.application;
      if (!shown) {
        editDialog.close();
        renewDialog.close();
        deleteDialog.close();
      }
      element("issuer").textContent = shown ? issuer : "";
      element("client-id").textContent = client_id;
      element("callbacks").replaceChildren(...callbacks.map((callback) => text("li", callback)));
      const addresses = shown && signOuts.length === 0 ? ["None."] : signOuts;
      element("sign-out-addresses").replaceChildren(
        ...addresses.map((address) => text("li", address)),
      );
      openedId = shown ? `allowed-groups-${client_id}` : "";
      markCurrent(list, openedId);
      noAllowed.hidden = shown?.allowed.length !== 0;
      allowedList.replaceChildren(...(shown?.allowed ?? []).map(allowedRow));
      allowForm.hidden = !shown?.candidates.length;
      noCandidates.hidden = shown?.candidates.length !== 0;
      newAllowed.replaceChildren(...(shown?.candidates ?? []).map(option));
    },
    focusGroups() {
      title.focus();
    },
    show(state: ApplicationState, announce = false) {
      actions.disabled = state.name === "checking" || state.name === "working";
      status.textContent = statusText(state);
      status.dataset.state = state.name;
      if (announce) status.focus();
    },
    showApplications(applications?: ApplicationResponse[]) {
      management.hidden = applications === undefined;
      noApplications.hidden = applications?.length !== 0;
      listed = applications ?? [];
      list.replaceChildren(...listed.map(row));
      markCurrent(list, openedId);
    },
    showResult(registration?: ApplicationRegistrationResponse) {
      result.hidden = registration === undefined;
      element("registered-name").textContent = registration?.application.name ?? "";
      element("registered-client-id").textContent = registration?.application.client_id ?? "";
      element("registered-client-secret").textContent = registration?.client_secret ?? "";
    },
    resetForm() {
      form.reset();
    },
  };
}
