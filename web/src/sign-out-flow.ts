import type { SignOutApi } from "./api/sign-out";

export type SignOutState =
  | { name: "working" }
  | { name: "confirm"; username: string }
  | { name: "signed_out" }
  | { name: "kept" }
  | { name: "sign_out_unconfirmed" };

export interface SignOutDependencies {
  request: string;
  api: SignOutApi;
  navigate(address: string): void;
  view: { show(state: SignOutState): void };
}

/**
 * Takes the request of the application out of the document, and its ID token out of the address
 * bar and history.
 */
export function takeRequest(
  meta: Pick<HTMLMetaElement, "content" | "remove"> | null,
  location: Pick<Location, "pathname">,
  history: Pick<History, "replaceState">,
): string {
  history.replaceState(null, "", location.pathname);
  const request = meta?.content ?? "";
  meta?.remove();
  return request;
}

export function createSignOutFlow({ request, api, navigate, view }: SignOutDependencies) {
  let busy = false;
  let confirmed = false;
  // An answer asked for before the page was restored is dropped.
  let visit = 0;

  async function call(yes: boolean): Promise<void> {
    if (busy) return;
    busy = true;
    confirmed = yes;
    const turn = visit;
    view.show({ name: "working" });
    const answer = await api.signOut({ request, confirmed: yes });
    if (turn !== visit) return;
    // Busy until the page is gone: nothing else may be asked while it leaves.
    if (answer.ok && answer.value.outcome === "signed_out" && answer.value.return_to) {
      return navigate(answer.value.return_to);
    }
    busy = false;
    if (!answer.ok) return view.show({ name: "sign_out_unconfirmed" });
    if (answer.value.outcome === "signed_out") return view.show({ name: "signed_out" });
    view.show({ name: "confirm", username: answer.value.username });
  }

  return {
    load: () => call(false),
    confirm: () => call(true),
    retry: () => call(confirmed),
    stay(): void {
      if (!busy) view.show({ name: "kept" });
    },
    /** A page from the back/forward cache may show a session state that is no longer true. */
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      visit += 1;
      busy = false;
      await call(false);
    },
  };
}
