import { createAccessReader } from "./access";
import { createAccountsApi } from "./api/accounts";
import { createApplicationsApi } from "./api/applications";
import { createGroupsApi } from "./api/groups";
import { createSessionApi } from "./api/session";
import { createConsoleFlow } from "./console-flow";
import { createConsoleView } from "./views/console";
import { createOrbitView } from "./views/orbit";
import { createSessionsView } from "./views/sessions";

const accounts = createAccountsApi(fetch);
const view = { ...createConsoleView(document), ...createSessionsView(document) };
const flow = createConsoleFlow({
  api: createSessionApi(fetch),
  accounts,
  navigate: (path) => location.replace(path),
  view,
});
const showAccess = createAccessReader(
  { accounts, groups: createGroupsApi(fetch), applications: createApplicationsApi(fetch) },
  createOrbitView(document),
);

/** Every action closes the sessions; the record on screen gets them back once it is done. */
async function settled(work: Promise<void>): Promise<void> {
  await work;
  const account = view.selected();
  if (account?.status === "active") await flow.previewSessions(account);
}

view.onRecord((account) => void showAccess(account && { kind: "user", id: account.id }));
view.onSelect((account) => {
  if (account.status === "active") return void flow.openSessions(account);
  flow.closeSessions();
  view.focusRecord();
});
view.onSignOut(() => void flow.signOut());
view.onCreate((username) => void settled(flow.create(username)));
view.onReissue((accountId) => void settled(flow.reissue(accountId)));
view.onRename((accountId, username) => void settled(flow.rename(accountId, username)));
view.onEditEmail((account) => flow.editEmail(account));
view.onSetEmail((accountId, email) => void settled(flow.setEmail(accountId, email)));
view.onRemoveEmail((accountId) => void settled(flow.removeEmail(accountId)));
view.onDisable((accountId) => void settled(flow.disable(accountId)));
view.onAskReactivation((account) => void flow.askReactivation(account));
view.onReactivate((accountId) => void settled(flow.reactivate(accountId)));
view.onRecover((accountId) => void settled(flow.recover(accountId)));
view.onGrantAdministrator((accountId) => void settled(flow.grantAdministrator(accountId)));
view.onRevokeAdministrator((accountId) => void settled(flow.revokeAdministrator(accountId)));
view.onRevoke((sessionId) => void flow.revoke(sessionId));
window.addEventListener("pagehide", () => {
  void showAccess();
  flow.hidden();
});
window.addEventListener("pageshow", (event) => {
  if (event.persisted) void settled(flow.restored(true));
});
void settled(flow.load());
