ALTER TABLE downloads ADD COLUMN auto_connections INTEGER NOT NULL DEFAULT 0 CHECK(auto_connections IN (0,1));
