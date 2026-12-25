CREATE TABLE sso_sessions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id uuid NOT NULL REFERENCES accounts (id),
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    authenticated_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    last_used_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    ended_at timestamptz
);

CREATE INDEX sso_sessions_account_id ON sso_sessions (account_id);

ALTER TABLE audit_events DROP CONSTRAINT audit_events_operation_check;
ALTER TABLE audit_events ADD CONSTRAINT audit_events_operation_check CHECK (operation IN (
    'administrator_bootstrap', 'enrollment_code_issue',
    'enrollment_code_verify', 'enrollment_complete',
    'sign_in', 'session_end'));

ALTER TABLE audit_events DROP CONSTRAINT audit_events_actor_kind_check;
ALTER TABLE audit_events ADD CONSTRAINT audit_events_actor_kind_check
    CHECK (actor_kind IN ('operator', 'unauthenticated', 'account'));

ALTER TABLE audit_events ADD CONSTRAINT audit_events_actor_account_check
    CHECK ((actor_kind = 'account') = (actor_account_id IS NOT NULL));
