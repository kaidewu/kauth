import type { SessionApi } from "./api/session";
import type { ApiFailure } from "./types/api";
import type { SessionResponse } from "./types/session";
import { isCancellation } from "./webauthn";

export type FormNotice = "cancelled" | "rejected" | "unavailable" | "lost_answer" | "failed";

export type SignInState =
  | { name: "unsupported" | "checking" | "working" | "unchecked" }
  | { name: "form"; notice?: FormNotice }
  | {
      name: "signed_in";
      session: SessionResponse;
      notice?: "completed" | "signing_out" | "sign_out_unconfirmed";
    };

export interface SignInDependencies {
  supported: boolean;
  api: SessionApi;
  getCredential(options: PublicKeyCredentialRequestOptionsJSON): Promise<AuthenticationResponseJSON>;
  navigate(path: string): void;
  /** The authorization request to load again after a finished sign-in. */
  resume?: string;
  view: {
    /** `announce` moves focus to the message; only for outcomes of a user action. */
    show(state: SignInState, announce?: boolean): void;
  };
}

export interface BrowserScope {
  PublicKeyCredential?: {
    parseRequestOptionsFromJSON?: unknown;
    prototype?: object;
  };
  navigator: { credentials?: { get?: unknown } };
}

export function isSupported({ PublicKeyCredential, navigator }: BrowserScope): boolean {
  return (
    typeof PublicKeyCredential?.parseRequestOptionsFromJSON === "function" &&
    "toJSON" in (PublicKeyCredential.prototype ?? {}) &&
    typeof navigator.credentials?.get === "function"
  );
}

export function resumeTarget({ pathname, search }: { pathname: string; search: string }) {
  return pathname === "/oidc/authorize" ? pathname + search : undefined;
}

export function createSignInFlow({
  supported,
  api,
  getCredential,
  navigate,
  resume,
  view,
}: SignInDependencies) {
  let busy = false;
  let session: SessionResponse | undefined;

  function signedIn(next: SessionResponse, announce: boolean): void {
    session = next;
    const notice = announce ? "completed" : undefined;
    view.show({ name: "signed_in", session: next, notice }, announce);
  }

  async function attempt(username: string): Promise<SignInState | SessionResponse> {
    const begun = await api.begin({ username });
    if (!begun.ok) return { name: "form", notice: failureNotice(begun.error) };

    let credential: AuthenticationResponseJSON;
    try {
      credential = await getCredential(begun.value.options.publicKey);
    } catch (error) {
      return { name: "form", notice: isCancellation(error) ? "cancelled" : "failed" };
    }

    const finished = await api.finish({ credential });
    if (finished.ok) return finished.value;
    if (finished.error !== "no_answer") {
      return { name: "form", notice: failureNotice(finished.error) };
    }
    const read = await api.read();
    if (read.ok) return read.value;
    return read.error === "unauthenticated"
      ? { name: "form", notice: "lost_answer" }
      : { name: "unchecked" };
  }

  async function load(): Promise<void> {
    if (!supported) return view.show({ name: "unsupported" });
    session = undefined;
    if (resume) return view.show({ name: "form" });
    view.show({ name: "checking" });
    const read = await api.read();
    if (read.ok) return signedIn(read.value, false);
    view.show({ name: read.error === "unauthenticated" ? "form" : "unchecked" });
  }

  return {
    load,
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      busy = false;
      await load();
    },
    async signIn(username: string): Promise<void> {
      if (busy) return;
      busy = true;
      view.show({ name: "working" });
      const result = await attempt(username);
      busy = false;
      if ("name" in result) return view.show(result, true);
      if (resume) return navigate(resume);
      signedIn(result, true);
      if (result.is_administrator) navigate("/console");
    },
    async signOut(): Promise<void> {
      if (busy || !session) return;
      busy = true;
      view.show({ name: "signed_in", session, notice: "signing_out" });
      const ended = await api.end();
      busy = false;
      if (ended.ok) return navigate("/");
      view.show({ name: "signed_in", session, notice: "sign_out_unconfirmed" }, true);
    },
  };
}

function failureNotice(error: ApiFailure): FormNotice {
  if (error === "sign_in_rejected") return "rejected";
  return error === "unavailable" || error === "no_answer" ? "unavailable" : "failed";
}
