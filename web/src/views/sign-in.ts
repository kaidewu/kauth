import type { FormNotice, SignInState } from "../sign-in-flow";

export const SIGN_IN_MESSAGES = {
  unsupported: "This page needs a current browser with passkey support.",
  checking: "Checking your session.",
  working: "Working. Follow your browser's passkey prompt.",
  unchecked: "Your session could not be checked. Reload the page to try again.",
  cancelled: "The passkey prompt was cancelled or timed out. Try again.",
  rejected: "Sign-in was not accepted.",
  unavailable: "The service is unavailable. Try again in a moment.",
  lost_answer: "No answer was received and you are not signed in. Try again.",
  failed: "You could not be signed in. Try again.",
  completed: "You are signed in.",
  signing_out: "Signing out.",
  sign_out_unconfirmed:
    "Sign-out is not confirmed. Your session may still be active. Try again.",
} satisfies Record<FormNotice, string> & Record<string, string>;

export function createSignInView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const form = element<HTMLFormElement>("sign-in");
  const fields = element<HTMLFieldSetElement>("fields");
  const username = element<HTMLInputElement>("username");
  const panel = element("session");
  const signedInUser = element("signed-in-user");
  const consoleLink = element("console-link");
  const noConsole = element("no-console");
  const signOut = element<HTMLButtonElement>("sign-out");
  const status = element<HTMLParagraphElement>("status");

  return {
    onSubmit(handler: (username: string) => void) {
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        handler(username.value);
      });
    },
    onSignOut(handler: () => void) {
      signOut.addEventListener("click", handler);
    },
    show(state: SignInState, announce = false) {
      const session = state.name === "signed_in" ? state.session : undefined;
      form.hidden = session !== undefined;
      fields.disabled = state.name !== "form";
      panel.hidden = session === undefined;
      signedInUser.textContent = session?.username ?? "";
      consoleLink.hidden = !session?.is_administrator;
      noConsole.hidden = session?.is_administrator !== false;
      signOut.disabled = state.name === "signed_in" && state.notice === "signing_out";

      const key =
        state.name === "form" || state.name === "signed_in" ? state.notice : state.name;
      status.textContent = key ? SIGN_IN_MESSAGES[key] : "";
      status.dataset.state = key ?? state.name;
      if (announce && key) status.focus();
    },
  };
}
