CREATE TABLE applications (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL UNIQUE CHECK (name ~ '^[a-z0-9][a-z0-9._-]{2,63}$'),
    callbacks text[] NOT NULL CHECK (cardinality(callbacks) BETWEEN 1 AND 10),
    secret_hash bytea NOT NULL CHECK (octet_length(secret_hash) = 32)
);

ALTER TABLE audit_events DROP CONSTRAINT audit_events_operation_check;
ALTER TABLE audit_events ADD CONSTRAINT audit_events_operation_check CHECK (operation IN (
    'administrator_bootstrap', 'enrollment_code_issue',
    'enrollment_code_verify', 'enrollment_complete',
    'sign_in', 'session_end', 'account_create',
    'account_rename', 'account_disable', 'passkey_add', 'passkey_remove',
    'session_revoke', 'account_recover',
    'group_create', 'group_member_add', 'group_member_remove',
    'application_register'));
ALTER TABLE audit_events ADD COLUMN application_id uuid;
