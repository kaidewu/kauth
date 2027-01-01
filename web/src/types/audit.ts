export type AuditOperation =
  | "administrator_bootstrap"
  | "enrollment_code_issue"
  | "enrollment_code_verify"
  | "enrollment_complete"
  | "sign_in"
  | "session_end"
  | "account_create"
  | "account_rename"
  | "account_disable"
  | "passkey_add"
  | "passkey_remove"
  | "session_revoke"
  | "account_recover"
  | "group_create"
  | "group_member_add"
  | "group_member_remove"
  | "application_register"
  | "application_group_add"
  | "application_group_remove"
  | "application_access"
  | "token_exchange"
  | "administrator_grant"
  | "administrator_revoke"
  | "account_email_change"
  | "token_renewal"
  | "group_rename"
  | "group_delete"
  | "application_edit"
  | "application_secret_renew"
  | "application_delete"
  | "account_reactivate"
  | "application_theme_change"
  | "default_theme_change"
  | "theme_create"
  | "theme_publish"
  | "theme_delete"
  | "theme_rename";

export interface AuditEventResponse {
  id: number;
  occurred_at: string;
  operation: AuditOperation;
  outcome: "success" | "denied";
  reason: string | null;
  actor_kind: "operator" | "unauthenticated" | "account";
  actor_id: string | null;
  actor_username: string | null;
  target_account_id: string | null;
  target_username: string | null;
  group_id: string | null;
  group_name: string | null;
  group_deleted: boolean;
  application_id: string | null;
  application_name: string | null;
  application_deleted: boolean;
  passkey_id: string | null;
  session_id: string | null;
  theme_id: string | null;
  theme_name: string | null;
  theme_deleted: boolean;
}

export interface AuditEventListResponse {
  events: AuditEventResponse[];
  next_before: number | null;
}

export type AuditSubjectKind = "account" | "group" | "application";

export interface AuditSubject {
  kind: AuditSubjectKind;
  id: string;
}

export interface AuditQuery {
  before?: number;
  operation?: AuditOperation;
  subject?: AuditSubject;
}
