import { createAccessReader } from "./access";
import { createAccountsApi } from "./api/accounts";
import { createApplicationsApi } from "./api/applications";
import { createGroupsApi } from "./api/groups";
import { createSessionApi } from "./api/session";
import { createGroupsFlow, type MemberPanel } from "./groups-flow";
import { mountSessionMenu } from "./session-menu";
import { createGroupsView } from "./views/groups";
import { createOrbitView } from "./views/orbit";

const api = createGroupsApi(fetch);
const accounts = createAccountsApi(fetch);
const navigate = (path: "/") => location.replace(path);
const view = createGroupsView(document);
const showAccess = createAccessReader(
  { accounts, groups: api, applications: createApplicationsApi(fetch) },
  createOrbitView(document),
);
const flow = createGroupsFlow({
  api,
  accounts,
  navigate,
  view: {
    ...view,
    showMembers(panel?: MemberPanel) {
      view.showMembers(panel);
      void showAccess(panel && { kind: "group", id: panel.group.id });
    },
  },
});

async function previewFirst(work: Promise<void>): Promise<void> {
  await work;
  const group = view.firstGroup();
  if (group) await flow.preview(group);
}

view.onCreate(async (name) => {
  const created = await flow.create(name);
  if (created) await flow.preview(created);
});
view.onOpen((group) => void flow.open(group));
view.onAdd((accountId) => void flow.addMember(accountId));
view.onRemove((accountId) => void flow.removeMember(accountId));
view.onRename((name) => void flow.rename(name));
view.onDelete(() => void flow.remove());
window.addEventListener("pagehide", () => flow.hidden());
window.addEventListener("pageshow", (event) => {
  if (event.persisted) void previewFirst(flow.restored(true));
});
void previewFirst(flow.load());
void mountSessionMenu(document, createSessionApi(fetch), navigate);
