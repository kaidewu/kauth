ALTER TABLE enrollment_codes
    ADD COLUMN lifetime_ms integer NOT NULL DEFAULT 600000
        CHECK (lifetime_ms BETWEEN 1 AND 86400000);
