import { createAuditApi } from "./api/audit";
import { createSessionApi } from "./api/session";
import { createAuditFlow } from "./audit-flow";
import { mountSessionMenu } from "./session-menu";
import { createAuditView } from "./views/audit";

const view = createAuditView(document);
const navigate = (path: "/") => location.replace(path);
const flow = createAuditFlow({
  api: createAuditApi(fetch),
  navigate,
  view,
});

view.onFilter((operation) => void flow.filter(operation));
view.onOlder(() => void flow.older());
window.addEventListener("pagehide", () => flow.hidden());
window.addEventListener("pageshow", (event) => void flow.restored(event.persisted));
void flow.load();
void mountSessionMenu(document, createSessionApi(fetch), navigate);
