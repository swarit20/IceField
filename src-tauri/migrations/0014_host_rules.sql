CREATE TABLE IF NOT EXISTS host_limits (
    domain TEXT PRIMARY KEY,
    maximum INTEGER NOT NULL CHECK(maximum BETWEEN 1 AND 64)
) STRICT;
INSERT OR IGNORE INTO host_limits VALUES ('*',4),('datanodes.to',1),('pixeldrain.com',2);
CREATE TABLE IF NOT EXISTS refreshed_sources (
    download_id INTEGER PRIMARY KEY REFERENCES downloads(id) ON DELETE CASCADE,
    original_url TEXT NOT NULL,
    credential TEXT
) STRICT;
