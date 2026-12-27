import type { SignOutState } from "../sign-out-flow";

export const SIGN_OUT_HEADINGS: Record<SignOutState["name"], string> = {
  working: "Sign out",
  confirm: "Sign out of Kauth?",
  signed_out: "You are signed out",
  kept: "You are still signed in",
  sign_out_unconfirmed: "Sign out",
};

export const SIGN_OUT_STATUS: Partial<Record<SignOutState["name"], string>> = {
  working: "Signing out.",
  sign_out_unconfirmed: "Sign-out is not confirmed. Your session may still be active. Try again.",
};

/** The elements of the page, and the one state each belongs to. */
const PARTS = {
  ask: "confirm",
  confirm: "confirm",
  stay: "confirm",
  ended: "signed_out",
  "sign-in": "signed_out",
  unchanged: "kept",
  open: "kept",
  retry: "sign_out_unconfirmed",
} satisfies Record<string, SignOutState["name"]>;

export function createSignOutView(root: Document) {
  const element = <T extends HTMLElement>(id: string) => root.getElementById(id) as T;
  const title = element("title");
  const signedInUser = element("signed-in-user");
  const status = element("status");
  const onClick = (id: string, handler: () => void) =>
    element(id).addEventListener("click", handler);

  return {
    onConfirm: (handler: () => void) => onClick("confirm", handler),
    onStay: (handler: () => void) => onClick("stay", handler),
    onRetry: (handler: () => void) => onClick("retry", handler),
    show(state: SignOutState) {
      for (const [id, name] of Object.entries(PARTS)) element(id).hidden = name !== state.name;
      title.textContent = SIGN_OUT_HEADINGS[state.name];
      signedInUser.textContent = state.name === "confirm" ? state.username : "";
      status.textContent = SIGN_OUT_STATUS[state.name] ?? "";
      status.dataset.state = state.name;
      if (state.name === "sign_out_unconfirmed") status.focus();
      else if (state.name !== "working") title.focus();
    },
  };
}
