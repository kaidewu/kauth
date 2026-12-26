CREATE TABLE refresh_tokens (
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    account_id uuid NOT NULL REFERENCES accounts (id),
    application_id uuid NOT NULL REFERENCES applications (id),
    session_id uuid NOT NULL REFERENCES sso_sessions (id),
    scope text NOT NULL CHECK (scope ~ '^openid( [a-z_]+)* offline_access$'),
    -- The last refusal that has a security event, so that a retry does not add another.
    refused_reason text
);
CREATE INDEX refresh_tokens_account_id ON refresh_tokens (account_id);

-- When an unknown refresh token of this application last had a security event.
ALTER TABLE applications ADD COLUMN unknown_token_at timestamptz;

ALTER TABLE audit_events DROP CONSTRAINT audit_events_operation_check;
ALTER TABLE audit_events ADD CONSTRAINT audit_events_operation_check CHECK (operation IN (
    'administrator_bootstrap', 'enrollment_code_issue',
    'enrollment_code_verify', 'enrollment_complete',
    'sign_in', 'session_end', 'account_create',
    'account_rename', 'account_disable', 'passkey_add', 'passkey_remove',
    'session_revoke', 'account_recover',
    'group_create', 'group_member_add', 'group_member_remove',
    'application_register', 'application_group_add', 'application_group_remove',
    'application_access', 'token_exchange',
    'administrator_grant', 'administrator_revoke', 'account_email_change',
    'token_renewal'));
