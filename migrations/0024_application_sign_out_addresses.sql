ALTER TABLE applications ADD COLUMN sign_out_addresses text[] NOT NULL DEFAULT '{}'
    CHECK (cardinality(sign_out_addresses) <= 10);
