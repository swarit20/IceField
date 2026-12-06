-- Existing rows keep the transfer plan that owns their saved offsets.
ALTER TABLE downloads ADD COLUMN connection_mode TEXT
    CHECK(connection_mode IN ('verified', 'sha256', 'unversioned', 'single'));
ALTER TABLE downloads ADD COLUMN open_ended INTEGER NOT NULL DEFAULT 0 CHECK(open_ended IN (0,1));
