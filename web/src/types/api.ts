export const ERROR_CODES = [
  "invalid_request",
  "enrollment_rejected",
  "sign_in_rejected",
  "unauthenticated",
  "forbidden",
  "not_found",
  "username_taken",
  "email_taken",
  "account_not_pending",
  "cannot_disable_self",
  "account_not_recoverable",
  "account_not_active",
  "cannot_remove_own_role",
  "initial_administrator_protected",
  "passkey_rejected",
  "last_passkey",
  "group_name_taken",
  "application_name_taken",
  "group_in_use",
  "unavailable",
  "internal",
] as const;

export type ErrorCode = (typeof ERROR_CODES)[number];

export interface ErrorResponse {
  error: ErrorCode;
}

/** `no_answer`: nothing recognizably from Kauth came back, so the server's outcome is unknown. */
export type ApiFailure = ErrorCode | "no_answer";

export type ApiResult<T> = { ok: true; value: T } | { ok: false; error: ApiFailure };
