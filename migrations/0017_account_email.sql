-- Lowercase ASCII is enforced here, so UNIQUE ignores case. The check is the rule of Email::parse.
ALTER TABLE accounts ADD COLUMN email text
    CONSTRAINT accounts_email_key UNIQUE
    CONSTRAINT accounts_email_check CHECK (octet_length(email) <= 254
        AND octet_length(split_part(email, '@', 1)) <= 64
        AND email ~ '^[a-z0-9!#$%&''*+/=?^_`{|}~-]+(\.[a-z0-9!#$%&''*+/=?^_`{|}~-]+)*@([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$');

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
    'administrator_grant', 'administrator_revoke', 'account_email_change'));
