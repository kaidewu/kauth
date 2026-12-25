CREATE TABLE authorization_codes (
    code_hash bytea PRIMARY KEY CHECK (octet_length(code_hash) = 32),
    account_id uuid NOT NULL REFERENCES accounts (id),
    application_id uuid NOT NULL REFERENCES applications (id),
    session_id uuid NOT NULL REFERENCES sso_sessions (id),
    callback text NOT NULL,
    code_challenge bytea NOT NULL CHECK (octet_length(code_challenge) = 32),
    nonce text,
    decided_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    consumed_at timestamptz
);

CREATE INDEX authorization_codes_account_id ON authorization_codes (account_id);
