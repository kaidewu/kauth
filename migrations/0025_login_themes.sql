CREATE TABLE themes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL UNIQUE CHECK (name ~ '^[a-z0-9][a-z0-9._-]{2,63}$'),
    built_in boolean NOT NULL DEFAULT false
);

INSERT INTO themes (id, name, built_in) VALUES
    ('00000000-0000-4000-8000-000000000001', 'nostromo', true),
    ('00000000-0000-4000-8000-000000000002', 'graphite', true);

CREATE TABLE default_theme (
    singleton boolean PRIMARY KEY DEFAULT true CHECK (singleton),
    theme_id uuid NOT NULL REFERENCES themes (id)
);

INSERT INTO default_theme (theme_id) VALUES ('00000000-0000-4000-8000-000000000001');

-- Null means the default theme.
ALTER TABLE applications ADD COLUMN theme_id uuid REFERENCES themes (id);
CREATE INDEX applications_theme_id ON applications (theme_id) WHERE theme_id IS NOT NULL;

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
    'account_reactivate', 'application_theme_change', 'default_theme_change'));
ALTER TABLE audit_events ADD COLUMN theme_id uuid;
