-- Codes issued before scopes were stored count as openid only.
ALTER TABLE authorization_codes ADD COLUMN scope text NOT NULL DEFAULT 'openid'
    CHECK (scope ~ '^openid( [a-z_]+)*$');
ALTER TABLE authorization_codes ALTER COLUMN scope DROP DEFAULT;
