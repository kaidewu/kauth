CREATE TABLE accounts (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    username text NOT NULL UNIQUE CHECK (username ~ '^[a-z0-9][a-z0-9._-]{2,63}$'),
    is_administrator boolean NOT NULL DEFAULT false,
    status text NOT NULL CHECK (status IN ('pending', 'active')),
    created_at timestamptz NOT NULL DEFAULT now(),
    activated_at timestamptz,
    CHECK (status <> 'active' OR activated_at IS NOT NULL)
);

CREATE TABLE administrator_bootstrap (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    account_id uuid UNIQUE REFERENCES accounts (id) ON DELETE RESTRICT,
    initialized_at timestamptz,
    CHECK ((account_id IS NULL) = (initialized_at IS NULL))
);

INSERT INTO administrator_bootstrap (singleton) VALUES (true);

CREATE TABLE enrollment_codes (
    account_id uuid PRIMARY KEY REFERENCES accounts (id),
    code_id uuid NOT NULL UNIQUE,
    purpose text NOT NULL CHECK (purpose IN ('activation', 'recovery')),
    code_hash bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    issued_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    denied_attempts smallint NOT NULL DEFAULT 0 CHECK (denied_attempts BETWEEN 0 AND 5),
    consumed_at timestamptz
);

CREATE TABLE passkeys (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id uuid NOT NULL REFERENCES accounts (id),
    credential_id bytea NOT NULL UNIQUE,
    credential jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX passkeys_account_id ON passkeys (account_id);

CREATE TABLE audit_events (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    occurred_at timestamptz NOT NULL DEFAULT clock_timestamp(),
    operation text NOT NULL CHECK (operation IN (
        'administrator_bootstrap', 'enrollment_code_issue',
        'enrollment_code_verify', 'enrollment_complete')),
    outcome text NOT NULL CHECK (outcome IN ('success', 'denied')),
    actor_kind text NOT NULL CHECK (actor_kind IN ('operator', 'unauthenticated')),
    actor_account_id uuid REFERENCES accounts (id),
    target_account_id uuid REFERENCES accounts (id),
    reason text
);
