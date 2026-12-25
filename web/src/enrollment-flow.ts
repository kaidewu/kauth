import type { EnrollmentApi } from "./api/enrollment";
import type { ApiFailure } from "./types/api";
import { isCancellation } from "./webauthn";

export type EnrollmentStatus =
  | "unsupported"
  | "working"
  | "cancelled"
  | "rejected"
  | "unavailable"
  | "unknown_outcome"
  | "failed"
  | "registered";

export interface FlowDependencies {
  api: EnrollmentApi;
  createCredential(
    options: PublicKeyCredentialCreationOptionsJSON,
  ): Promise<RegistrationResponseJSON>;
  view: {
    show(status: EnrollmentStatus): void;
    clearCode(): void;
  };
}

export interface BrowserScope {
  PublicKeyCredential?: {
    parseCreationOptionsFromJSON?: unknown;
    prototype?: object;
  };
  navigator: { credentials?: { create?: unknown } };
}

export function isSupported({ PublicKeyCredential, navigator }: BrowserScope): boolean {
  return (
    typeof PublicKeyCredential?.parseCreationOptionsFromJSON === "function" &&
    "toJSON" in (PublicKeyCredential.prototype ?? {}) &&
    typeof navigator.credentials?.create === "function"
  );
}

export function createEnrollmentFlow({ api, createCredential, view }: FlowDependencies) {
  let busy = false;
  let registered = false;

  async function attempt(username: string, code: string): Promise<EnrollmentStatus> {
    const begun = await api.begin({ username, code });
    if (!begun.ok) return failureStatus(begun.error, "unavailable");

    let credential: RegistrationResponseJSON;
    try {
      credential = await createCredential(begun.value.options.publicKey);
    } catch (error) {
      return isCancellation(error) ? "cancelled" : "failed";
    }

    const finished = await api.finish({ ceremony_id: begun.value.ceremony_id, credential });
    return finished.ok ? "registered" : failureStatus(finished.error, "unknown_outcome");
  }

  return async function enroll(username: string, code: string): Promise<void> {
    if (busy || registered) return;
    busy = true;
    view.show("working");
    const status = await attempt(username, code);
    busy = false;
    if (status === "registered") {
      registered = true;
      view.clearCode();
    }
    view.show(status);
  };
}

function failureStatus(error: ApiFailure, noAnswer: EnrollmentStatus): EnrollmentStatus {
  if (error === "enrollment_rejected") return "rejected";
  if (error === "unavailable") return "unavailable";
  return error === "no_answer" ? noAnswer : "failed";
}
