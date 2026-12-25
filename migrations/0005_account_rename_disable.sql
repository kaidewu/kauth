ALTER TABLE accounts DROP CONSTRAINT accounts_status_check;
ALTER TABLE accounts ADD CONSTRAINT accounts_status_check
    CHECK (status IN ('pending', 'active', 'disabled'));

ALTER TABLE audit_events DROP CONSTRAINT audit_events_operation_check;
ALTER TABLE audit_events ADD CONSTRAINT audit_events_operation_check CHECK (operation IN (
    'administrator_bootstrap', 'enrollment_code_issue',
    'enrollment_code_verify', 'enrollment_complete',
    'sign_in', 'session_end', 'account_create',
    'account_rename', 'account_disable'));
