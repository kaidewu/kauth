import { createPasskeysApi } from "./api/passkeys";
import { createSessionApi } from "./api/session";
import { isSupported as canCreate } from "./enrollment-flow";
import { createPasskeysFlow } from "./passkeys-flow";
import { isSupported as canGet } from "./sign-in-flow";
import { createPasskeysView } from "./views/passkeys";
import { createCredential, getCredential } from "./webauthn";

const view = createPasskeysView(document);
const flow = createPasskeysFlow({
  supported: canGet(window) && canCreate(window),
  api: createPasskeysApi(fetch),
  session: createSessionApi(fetch),
  getCredential,
  createCredential,
  navigate: (path) => location.replace(path),
  view,
});

view.onAdd(() => void flow.add());
view.onCreate(() => void flow.create());
view.onCreateCancel(() => flow.cancelCreate());
view.onRemove((passkeyId) => void flow.remove(passkeyId));
view.onSignOut(() => void flow.signOut());
window.addEventListener("pagehide", () => flow.hidden());
window.addEventListener("pageshow", (event) => void flow.restored(event.persisted));
void flow.load();
