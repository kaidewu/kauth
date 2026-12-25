import { createSessionApi } from "./api/session";
import { createSignInFlow, isSupported, resumeTarget } from "./sign-in-flow";
import { createSignInView } from "./views/sign-in";
import { getCredential } from "./webauthn";

const view = createSignInView(document);
const flow = createSignInFlow({
  supported: isSupported(window),
  api: createSessionApi(fetch),
  getCredential,
  navigate: (path) => location.replace(path),
  resume: resumeTarget(location),
  view,
});

view.onSubmit((username) => void flow.signIn(username));
view.onSignOut(() => void flow.signOut());
window.addEventListener("pageshow", (event) => void flow.restored(event.persisted));
void flow.load();
