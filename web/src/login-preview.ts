// The script of a preview: no passkey, no session and no API, only the look in the fragment.
import { readResolved } from "./preview-colours";
import { readLook, type PreviewLook } from "./preview-look";
import { currentScheme, setScheme } from "./scheme";
import type { SignInState } from "./sign-in-flow";
import { createSignInView } from "./views/sign-in";

const STATES: Record<Exclude<PreviewLook["state"], "denied">, SignInState> = {
  form: { name: "form" },
  working: { name: "working" },
  cancelled: { name: "form", notice: "cancelled" },
  long_error: { name: "form", notice: "lost_answer" },
};

const page = document.querySelector<HTMLElement>(".page");
const view = page?.dataset.page === "sign-in" ? createSignInView(document) : undefined;
if (page?.dataset.page === "denied") {
  (document.getElementById("return") as HTMLAnchorElement).href = "/";
  (document.getElementById("return-line") as HTMLElement).hidden = false;
}

function paint() {
  const { state = "form", scheme } = readLook(location.hash);
  view?.show(STATES[state === "denied" ? "form" : state]);
  setScheme(scheme ?? currentScheme("", matchMedia("(prefers-color-scheme: dark)").matches));
}

// A followed link would leave an error page in the frame, and the console decides the scheme.
function still(event: Event) {
  if (!(event.target as Element | null)?.closest("a, #scheme")) return;
  event.preventDefault();
  event.stopImmediatePropagation();
}

document.addEventListener("click", still, true);
document.addEventListener("auxclick", still, true);
addEventListener("hashchange", paint);
paint();

// Once per document, when the styles of the theme have arrived. It carries only colours and a size.
addEventListener("load", () => {
  if (page && parent !== window) parent.postMessage(readResolved(page), location.origin);
});
