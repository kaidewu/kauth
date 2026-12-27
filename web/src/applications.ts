import { createAccessReader } from "./access";
import { createAccountsApi } from "./api/accounts";
import { createApplicationsApi } from "./api/applications";
import { createGroupsApi } from "./api/groups";
import { createSessionApi } from "./api/session";
import { createApplicationsFlow, type GroupPanel } from "./applications-flow";
import { mountSessionMenu } from "./session-menu";
import { createApplicationsView } from "./views/applications";
import { createOrbitView } from "./views/orbit";

const api = createApplicationsApi(fetch);
const groups = createGroupsApi(fetch);
const navigate = (path: "/") => location.replace(path);
const view = createApplicationsView(document, location.origin);
const showAccess = createAccessReader(
  { accounts: createAccountsApi(fetch), groups, applications: api },
  createOrbitView(document),
);
const flow = createApplicationsFlow({
  api,
  groups,
  navigate,
  view: {
    ...view,
    showGroups(panel?: GroupPanel) {
      view.showGroups(panel);
      void showAccess(panel && { kind: "application", id: panel.application.client_id });
    },
  },
});

async function previewFirst(work: Promise<void>): Promise<void> {
  await work;
  const application = view.firstApplication();
  if (application) await flow.preview(application);
}

view.onRegister(async (name, callbacks, signOutAddresses) => {
  const registered = await flow.register(name, callbacks, signOutAddresses);
  if (registered) await flow.preview(registered);
});
view.onOpen((application) => void flow.open(application));
view.onEdit(
  (name, callbacks, signOutAddresses) => void flow.edit(name, callbacks, signOutAddresses),
);
view.onRenew(() => void flow.renewSecret());
view.onDelete(() => void flow.remove());
view.onAllow((groupId) => void flow.allowGroup(groupId));
view.onRemove((groupId) => void flow.removeGroup(groupId));
window.addEventListener("pagehide", () => flow.hidden());
window.addEventListener("pageshow", (event) => {
  if (event.persisted) void previewFirst(flow.restored(true));
});
void previewFirst(flow.load());
void mountSessionMenu(document, createSessionApi(fetch), navigate);
