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
  "theme_name_taken",
  "theme_limit_reached",
  "theme_built_in",
  "theme_not_published",
  "theme_changed",
  "theme_in_use",
  "theme_too_large",
  "file_too_large",
  "theme_faulty",
  "theme_too_many_files",
  "file_name_refused",
  "file_type_refused",
  "file_content_refused",
  "theme_json_malformed",
  "theme_json_refused",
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
