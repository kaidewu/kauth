ALTER TABLE audit_events DROP CONSTRAINT audit_events_operation_check;
ALTER TABLE audit_events ADD CONSTRAINT audit_events_operation_check CHECK (operation IN (
    'administrator_bootstrap', 'enrollment_code_issue',
    'enrollment_code_verify', 'enrollment_complete',
    'sign_in', 'session_end', 'account_create',
    'account_rename', 'account_disable', 'passkey_add', 'passkey_remove'));

-- No foreign key: the row must outlive the deleted passkey.
ALTER TABLE audit_events ADD COLUMN passkey_id uuid;

ALTER TABLE passkeys ADD COLUMN last_used_at timestamptz;
