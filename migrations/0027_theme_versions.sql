-- The draft and the published copy of an own theme. Built-in themes have no rows here.
CREATE TABLE theme_versions (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    theme_id uuid NOT NULL REFERENCES themes (id) ON DELETE CASCADE,
    state text NOT NULL CHECK (state IN ('draft', 'published')),
    -- The public version, in the URL of every file. Files hang from `id`, so it can change.
    address uuid NOT NULL UNIQUE DEFAULT gen_random_uuid(),
    UNIQUE (theme_id, state)
);

CREATE TABLE theme_files (
    version_id uuid NOT NULL REFERENCES theme_versions (id) ON DELETE CASCADE,
    name text NOT NULL CHECK (name ~ '^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$'),
    body bytea NOT NULL CHECK (octet_length(body) <= 1048576),
    PRIMARY KEY (version_id, name)
);

ALTER TABLE deleted_names DROP CONSTRAINT deleted_names_kind_check;
ALTER TABLE deleted_names ADD CONSTRAINT deleted_names_kind_check
    CHECK (kind IN ('group', 'application', 'theme'));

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
    'token_renewal', 'group_rename', 'group_delete',
    'application_edit', 'application_secret_renew', 'application_delete',
    'account_reactivate', 'application_theme_change', 'default_theme_change',
    'theme_create', 'theme_publish', 'theme_delete'));
CREATE INDEX audit_events_theme ON audit_events (theme_id, id) WHERE theme_id IS NOT NULL;
