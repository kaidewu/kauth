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
    'theme_create', 'theme_publish', 'theme_delete', 'theme_rename'));
