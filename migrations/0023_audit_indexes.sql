CREATE INDEX audit_events_actor ON audit_events (actor_account_id, id) WHERE actor_account_id IS NOT NULL;
CREATE INDEX audit_events_target ON audit_events (target_account_id, id) WHERE target_account_id IS NOT NULL;
CREATE INDEX audit_events_group ON audit_events (group_id, id) WHERE group_id IS NOT NULL;
CREATE INDEX audit_events_application ON audit_events (application_id, id) WHERE application_id IS NOT NULL;
CREATE INDEX audit_events_operation ON audit_events (operation, id);
CREATE INDEX audit_events_occurred_at ON audit_events (occurred_at);
