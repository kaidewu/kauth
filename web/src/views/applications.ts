import type { ApplicationState, GroupPanel } from "../applications-flow";
import type { ApplicationRegistrationResponse, ApplicationResponse } from "../types/application";
import type { GroupResponse } from "../types/group";
import { markCurrent } from "./list";

export const APPLICATION_MESSAGES: Record<ApplicationState["name"], string> = {
  checking: "Reading the applications.",
  ready: "",
  list_failed: "The application list could not be read. Reload the page to try again.",
  working: "Working.",
  registered: "Application registered. The client secret is below.",
  application_name_taken: "That application name is already taken.",
  invalid_request: "That request was not accepted. Check the name and callback rules.",
  unavailable: "The service is unavailable. Try again in a moment.",
  outcome_unknown:
    "The outcome is unknown. If the application is in the list, its secret is lost: register it again under another name.",
  groups_failed: "The allowed groups could not be read. Try again.",
  group_allowed: "Group allowed.",
  group_removed: "Group removed.",
  group_allowed_unread: "Group allowed. The allowed groups could not be read. Try again.",
  group_removed_unread: "Group removed. The allowed groups could not be read. Try again.",
  not_found: "That application or group was not found.",
  change_unknown: "The outcome is unknown. Check the list before trying again.",
  signed_out:
    "You are no longer signed in as an administrator. Store the client secret, then reload the page.",
};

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
  const panel = element("group-panel");
  const title = element("allowed-title");
  const applicationName = element("allowed-application");
  const noAllowed = element("no-allowed");
  const allowedList = element<HTMLUListElement>("allowed");
  const allowForm = element<HTMLFormElement>("allow-group");
  const newAllowed = element<HTMLSelectElement>("new-allowed");
  const noCandidates = element("no-candidates");
  const createDialog = element<HTMLDialogElement>("create-dialog");
  let listed: ApplicationResponse[] = [];
  let openedId = "";
  let open: (application: ApplicationResponse) => void = () => {};
  let remove: (groupId: string) => void = () => {};

  element("add").addEventListener("click", () => createDialog.showModal());
  element("create-cancel").addEventListener("click", () => createDialog.close());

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
    onRegister(handler: (name: string, callbacks: string) => void) {
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        // The message is behind an open dialog, where it could not take the focus.
        createDialog.close();
        handler(newName.value, newCallbacks.value);
      });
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
      applicationName.textContent = name;
      element("issuer").textContent = shown ? issuer : "";
      element("client-id").textContent = client_id;
      element("callbacks").replaceChildren(...callbacks.map((callback) => text("li", callback)));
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
