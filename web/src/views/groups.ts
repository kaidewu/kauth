import type { GroupState, MemberPanel } from "../groups-flow";
import type { AccountResponse } from "../types/account";
import type { GroupResponse } from "../types/group";
import { markCurrent } from "./list";

export const GROUP_MESSAGES: Record<GroupState["name"], string> = {
  checking: "Reading the groups.",
  ready: "",
  list_failed: "The group list could not be read. Reload the page to try again.",
  working: "Working.",
  created: "Group created.",
  group_name_taken: "That group name is already taken.",
  invalid_request: "That request was not accepted. Check the name rules.",
  members_failed: "The members could not be read. Try again.",
  member_added: "Member added.",
  member_removed: "Member removed.",
  member_added_unread: "Member added. The members could not be read. Try again.",
  member_removed_unread: "Member removed. The members could not be read. Try again.",
  not_found: "That group or user was not found.",
  unavailable: "The service is unavailable. Try again in a moment.",
  outcome_unknown: "The outcome is unknown. Check the list before trying again.",
};

const STALE_NOTE = "The list may be out of date. Reload the page.";

export function statusText({ name, stale }: GroupState): string {
  return stale ? `${GROUP_MESSAGES[name]} ${STALE_NOTE}` : GROUP_MESSAGES[name];
}

export function createGroupsView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const status = element<HTMLParagraphElement>("status");
  const management = element("management");
  const actions = element<HTMLFieldSetElement>("actions");
  const noGroups = element("no-groups");
  const groupList = element<HTMLUListElement>("groups");
  const panel = element("member-panel");
  const title = element("members-title");
  const groupName = element("members-group");
  const noMembers = element("no-members");
  const memberList = element<HTMLUListElement>("members");
  const addForm = element<HTMLFormElement>("add-member");
  const newMember = element<HTMLSelectElement>("new-member");
  const createForm = element<HTMLFormElement>("create-group");
  const newGroup = element<HTMLInputElement>("new-group");
  const createDialog = element<HTMLDialogElement>("create-dialog");
  let listed: GroupResponse[] = [];
  let openedId = "";
  let open: (group: GroupResponse) => void = () => {};
  let remove: (accountId: string) => void = () => {};

  function group(group: GroupResponse) {
    const item = root.createElement("li");
    const button = root.createElement("button");
    button.type = "button";
    button.id = `members-group-${group.id}`;
    const name = root.createElement("strong");
    name.id = `group-${group.id}`;
    name.textContent = group.name;
    button.append(name);
    button.addEventListener("click", () => open(group));
    item.append(button);
    return item;
  }

  element("add").addEventListener("click", () => createDialog.showModal());
  element("create-cancel").addEventListener("click", () => createDialog.close());

  function member(account: AccountResponse) {
    const item = root.createElement("li");
    const facts = root.createElement("div");
    const name = root.createElement("strong");
    name.id = `member-${account.id}`;
    name.textContent = account.username;
    const detail = root.createElement("span");
    detail.textContent = account.is_administrator
      ? `${account.status}, administrator`
      : account.status;
    facts.append(name, detail);
    const button = root.createElement("button");
    button.type = "button";
    button.id = `remove-${name.id}`;
    button.textContent = "Remove";
    button.setAttribute("aria-labelledby", `${button.id} ${name.id}`);
    button.addEventListener("click", () => remove(account.id));
    item.append(facts, button);
    return item;
  }

  function option(account: AccountResponse) {
    const choice = root.createElement("option");
    choice.value = account.id;
    choice.textContent = account.username;
    return choice;
  }

  return {
    onOpen(handler: (group: GroupResponse) => void) {
      open = handler;
    },
    onRemove(handler: (accountId: string) => void) {
      remove = handler;
    },
    onAdd(handler: (accountId: string) => void) {
      addForm.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(newMember.value);
      });
    },
    onCreate(handler: (name: string) => void) {
      createForm.addEventListener("submit", (event) => {
        event.preventDefault();
        // The message is behind an open dialog, where it could not take the focus.
        createDialog.close();
        handler(newGroup.value);
      });
    },
    firstGroup: (): GroupResponse | undefined => listed[0],
    show(state: GroupState, announce = false) {
      actions.disabled = state.name === "checking" || state.name === "working";
      status.textContent = statusText(state);
      status.dataset.state = state.name;
      if (announce) status.focus();
    },
    showGroups(groups?: GroupResponse[]) {
      management.hidden = groups === undefined;
      noGroups.hidden = groups?.length !== 0;
      listed = groups ?? [];
      groupList.replaceChildren(...listed.map(group));
      markCurrent(groupList, openedId);
    },
    showMembers(shown?: MemberPanel) {
      panel.hidden = shown === undefined;
      groupName.textContent = shown?.group.name ?? "";
      openedId = shown ? `members-group-${shown.group.id}` : "";
      markCurrent(groupList, openedId);
      noMembers.hidden = shown?.members.length !== 0;
      memberList.replaceChildren(...(shown?.members ?? []).map(member));
      addForm.hidden = !shown?.candidates.length;
      newMember.replaceChildren(...(shown?.candidates ?? []).map(option));
    },
    focusMembers() {
      title.focus();
    },
    resetForm() {
      createForm.reset();
    },
  };
}
