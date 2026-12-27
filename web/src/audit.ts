import { createAccountsApi } from "./api/accounts";
import { createApplicationsApi } from "./api/applications";
import { createAuditApi } from "./api/audit";
import { createGroupsApi } from "./api/groups";
import { createSessionApi } from "./api/session";
import { createAuditFlow } from "./audit-flow";
import { mountSessionMenu } from "./session-menu";
import { createAuditView } from "./views/audit";

const view = createAuditView(document);
const navigate = (path: "/") => location.replace(path);
const flow = createAuditFlow({
  api: createAuditApi(fetch),
  accounts: createAccountsApi(fetch),
  groups: createGroupsApi(fetch),
  applications: createApplicationsApi(fetch),
  navigate,
  view,
});

view.onFilter((chosen) => void flow.filter(chosen));
view.onOlder(() => void flow.older());
window.addEventListener("pagehide", () => flow.hidden());
window.addEventListener("pageshow", (event) => void flow.restored(event.persisted));
void flow.load();
void flow.loadSubjects();
void mountSessionMenu(document, createSessionApi(fetch), navigate);
