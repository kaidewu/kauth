import type { PasskeysApi } from "./api/passkeys";
import type { SessionApi } from "./api/session";
import type { ApiFailure } from "./types/api";
import type { BeginEnrollmentResponse } from "./types/enrollment";
import type { PasskeyResponse } from "./types/passkey";
import { isCancellation } from "./webauthn";

export type PasskeyNotice =
  | "unsupported"
  | "checking"
  | "ready"
  | "list_failed"
  | "working"
  | "confirmed"
  | "add_cancelled"
  | "added"
  | "removed"
  | "cancelled"
  | "duplicate"
  | "rejected"
  | "last_passkey"
  | "not_found"
  | "outcome_unknown"
  | "unavailable"
  | "failed"
  | "signing_out"
  | "sign_out_unconfirmed";

export interface PasskeyState {
  name: PasskeyNotice;
  /** The list on screen may be out of date. */
  stale?: boolean;
}

export interface PasskeysDependencies {
  supported: boolean;
  api: PasskeysApi;
  session: SessionApi;
  getCredential(options: PublicKeyCredentialRequestOptionsJSON): Promise<AuthenticationResponseJSON>;
  createCredential(
    options: PublicKeyCredentialCreationOptionsJSON,
  ): Promise<RegistrationResponseJSON>;
  navigate(path: "/"): void;
  view: {
    /** `announce` moves focus to the message; only for outcomes of a user action. */
    show(state: PasskeyState, announce?: boolean): void;
    showList(passkeys?: PasskeyResponse[]): void;
    showCreate(open: boolean): void;
    closeDialogs(): void;
  };
}

export function createPasskeysFlow({
  supported,
  api,
  session,
  getCredential,
  createCredential,
  navigate,
  view,
}: PasskeysDependencies) {
  let busy = false;
  // Answers that arrive after the page was hidden or restored are dropped.
  let visit = 0;
  // The registration ceremony waiting for the second click.
  let creation: BeginEnrollmentResponse | undefined;

  function drop(): void {
    creation = undefined;
    view.showCreate(false);
  }

  function finish(name: PasskeyNotice, stale = false): void {
    busy = false;
    view.show({ name, stale }, true);
  }

  async function load(): Promise<void> {
    drop();
    view.closeDialogs();
    view.showList();
    if (!supported) return view.show({ name: "unsupported" });
    const turn = visit;
    busy = true;
    view.show({ name: "checking" });
    const listed = await api.list();
    if (turn !== visit) return;
    if (!listed.ok && listed.error === "unauthenticated") return navigate("/");
    busy = false;
    if (listed.ok) view.showList(listed.value.passkeys);
    view.show({ name: listed.ok ? "ready" : "list_failed" });
  }

  async function relist(turn: number, name: PasskeyNotice): Promise<void> {
    const listed = await api.list();
    if (turn !== visit) return;
    if (!listed.ok && listed.error === "unauthenticated") return navigate("/");
    if (listed.ok) view.showList(listed.value.passkeys);
    finish(name, !listed.ok);
  }

  /** `finishing`: the request could have changed something, so a lost answer is not a failure. */
  async function refuse(turn: number, error: ApiFailure, finishing = false): Promise<void> {
    if (error === "unauthenticated") return navigate("/");
    if (error === "last_passkey" || error === "not_found") return relist(turn, error);
    if (error === "passkey_rejected") {
      drop();
      return finish("rejected");
    }
    if (error === "unavailable") return finish("unavailable");
    if (finishing && (error === "no_answer" || error === "internal")) {
      return relist(turn, "outcome_unknown");
    }
    finish(error === "no_answer" ? "unavailable" : "failed");
  }

  /** Undefined when the prompt did not produce a credential or the page moved on. */
  async function prompt<T>(
    turn: number,
    ask: () => Promise<T>,
    creating = false,
  ): Promise<T | undefined> {
    try {
      const credential = await ask();
      return turn === visit ? credential : undefined;
    } catch (error) {
      if (turn !== visit) return undefined;
      const name = error instanceof DOMException ? error.name : "";
      if (creating && name === "InvalidStateError") finish("duplicate");
      else finish(isCancellation(error) ? "cancelled" : "failed");
      return undefined;
    }
  }

  function start(): number | undefined {
    if (busy) return undefined;
    busy = true;
    view.closeDialogs();
    view.show({ name: "working" });
    return visit;
  }

  return {
    load,
    async add(): Promise<void> {
      const turn = start();
      if (turn === undefined) return;
      drop();
      const begun = await api.verifyForAdd();
      if (turn !== visit) return;
      if (!begun.ok) return refuse(turn, begun.error);
      const credential = await prompt(turn, () => getCredential(begun.value.options.publicKey));
      if (!credential) return;
      const options = await api.options({ ceremony_id: begun.value.ceremony_id, credential });
      if (turn !== visit) return;
      if (!options.ok) return refuse(turn, options.error);
      creation = options.value;
      view.showCreate(true);
      finish("confirmed");
    },
    async create(): Promise<void> {
      const pending = creation;
      if (!pending) return;
      const turn = start();
      if (turn === undefined) return;
      // No request before the prompt: it needs this click's user activation.
      const ask = () => createCredential(pending.options.publicKey);
      const credential = await prompt(turn, ask, true);
      if (!credential) return;
      const added = await api.add({ ceremony_id: pending.ceremony_id, credential });
      if (turn !== visit) return;
      drop();
      if (!added.ok) return refuse(turn, added.error, true);
      await relist(turn, "added");
    },
    cancelCreate(): void {
      if (busy || !creation) return;
      drop();
      view.show({ name: "add_cancelled" }, true);
    },
    async remove(passkeyId: string): Promise<void> {
      const turn = start();
      if (turn === undefined) return;
      drop();
      const begun = await api.verifyForRemoval(passkeyId);
      if (turn !== visit) return;
      if (!begun.ok) return refuse(turn, begun.error);
      const credential = await prompt(turn, () => getCredential(begun.value.options.publicKey));
      if (!credential) return;
      const removed = await api.remove(passkeyId, {
        ceremony_id: begun.value.ceremony_id,
        credential,
      });
      if (turn !== visit) return;
      if (!removed.ok) return refuse(turn, removed.error, true);
      await relist(turn, "removed");
    },
    hidden(): void {
      visit += 1;
      drop();
      view.closeDialogs();
    },
    async restored(persisted: boolean): Promise<void> {
      if (!persisted) return;
      visit += 1;
      busy = false;
      await load();
    },
    async signOut(): Promise<void> {
      if (busy) return;
      busy = true;
      const turn = visit;
      drop();
      view.closeDialogs();
      view.show({ name: "signing_out" });
      const ended = await session.end();
      if (turn !== visit) return;
      if (ended.ok) return navigate("/");
      finish("sign_out_unconfirmed");
    },
  };
}
