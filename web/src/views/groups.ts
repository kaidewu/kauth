import type { GroupState, MemberPanel } from "../groups-flow";
import type { AccountResponse } from "../types/account";
import type { ApplicationResponse } from "../types/application";
import type { GroupResponse } from "../types/group";
import { createDeleteDialog } from "./delete-dialog";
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
  renamed: "Group renamed.",
  deleted: "Group deleted.",
  group_in_use: "An application allows this group, so it was not deleted.",
  not_found: "That group or user was not found.",
  unavailable: "The service is unavailable. Try again in a moment.",
  outcome_unknown: "The outcome is unknown. Check the list before trying again.",
};

const STALE_NOTE = "The list may be out of date. Reload the page.";

export function statusText({ name, stale }: GroupState): string {
  return stale ? `${GROUP_MESSAGES[name]} ${STALE_NOTE}` : GROUP_MESSAGES[name];
}

export function deleteNote(members: number): string {
  const has =
    members === 0
      ? "It has no members."
      : members === 1
        ? "It has 1 member. Their account stays."
        : `It has ${members} members. Their accounts stay.`;
  return `${has} This cannot be undone.`;
}

/** Why the group cannot be deleted; empty when it can. */
export function inUseText(applications?: ApplicationResponse[]): string {
  if (!applications) {
    return "The applications that allow this group could not be read, so it cannot be deleted now.";
  }
  if (applications.length === 0) return "";
  const names = new Intl.ListFormat("en").format(applications.map(({ name }) => name));
  const them = applications.length === 1 ? "it" : "them";
  return `Allowed by ${names}. Remove the group from ${them} to delete it.`;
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
  const renameDialog = element<HTMLDialogElement>("rename-dialog");
  const renameForm = element<HTMLFormElement>("rename-group");
  const renameName = element("rename-name");
  const newName = element<HTMLInputElement>("new-name");
  const deleteButton = element<HTMLButtonElement>("delete-open");
  const inUse = element("in-use");
  const deleteDialog = createDeleteDialog(root);
  let current: MemberPanel | undefined;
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
  element("rename-cancel").addEventListener("click", () => renameDialog.close());
  element("rename-open").addEventListener("click", () => {
    if (!current) return;
    renameName.textContent = current.group.name;
    newName.value = current.group.name;
    renameDialog.showModal();
  });
  deleteButton.addEventListener("click", () => {
    if (!current) return;
    deleteDialog.open({ name: current.group.name, note: deleteNote(current.members.length) });
  });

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
    onRename(handler: (name: string) => void) {
      renameForm.addEventListener("submit", (event) => {
        event.preventDefault();
        renameDialog.close();
        handler(newName.value);
      });
    },
    onDelete(handler: () => void) {
      deleteDialog.onConfirm(handler);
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
      current = shown;
      if (!shown) {
        renameDialog.close();
        deleteDialog.close();
      }
      panel.hidden = shown === undefined;
      groupName.textContent = shown?.group.name ?? "";
      const blocked = inUseText(shown?.applications);
      deleteButton.hidden = blocked !== "";
      inUse.hidden = blocked === "";
      inUse.textContent = blocked;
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
