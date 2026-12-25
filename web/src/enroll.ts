import { createEnrollmentApi } from "./api/enrollment";
import { createEnrollmentFlow, isSupported } from "./enrollment-flow";
import { createEnrollmentView } from "./views/enrollment";
import { createCredential } from "./webauthn";

const view = createEnrollmentView(document);

if (isSupported(window)) {
  const enroll = createEnrollmentFlow({
    api: createEnrollmentApi(fetch),
    createCredential,
    view,
  });
  view.onSubmit((username, code) => void enroll(username, code));
  view.ready();
} else {
  view.show("unsupported");
}
