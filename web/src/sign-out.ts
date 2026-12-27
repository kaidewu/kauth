import { createSignOutApi } from "./api/sign-out";
import { createSignOutFlow, takeRequest } from "./sign-out-flow";
import { createSignOutView } from "./views/sign-out";

const meta = document.querySelector<HTMLMetaElement>('meta[name="sign-out-request"]');
const view = createSignOutView(document);
const flow = createSignOutFlow({
  request: takeRequest(meta, location, history),
  api: createSignOutApi(fetch),
  navigate: (address) => location.replace(address),
  view,
});

view.onConfirm(() => void flow.confirm());
view.onStay(() => flow.stay());
view.onRetry(() => void flow.retry());
window.addEventListener("pageshow", (event) => void flow.restored(event.persisted));

// A prerendered page was not opened by anybody yet.
if ((document as Document & { prerendering?: boolean }).prerendering) {
  document.addEventListener("prerenderingchange", () => void flow.load(), { once: true });
} else {
  void flow.load();
}
