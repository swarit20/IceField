-- All sizes are integer bytes. All times are UTC Unix milliseconds.
-- Byte ranges use half-open [start_byte, end_byte) bounds.
CREATE TABLE downloads (
    id INTEGER PRIMARY KEY,
    source_url TEXT NOT NULL,
    display_name TEXT NOT NULL CHECK(length(display_name) > 0),
    destination_path TEXT NOT NULL UNIQUE,
    part_path TEXT NOT NULL UNIQUE CHECK(part_path <> destination_path),
    status TEXT NOT NULL DEFAULT 'queued' CHECK(status IN
        ('queued','probing','active','paused','quota_paused','failed','verifying','completed')),
    total_bytes INTEGER CHECK(total_bytes IS NULL OR total_bytes >= 0),
    accepts_ranges INTEGER CHECK(accepts_ranges IN (0,1)),
    etag TEXT,
    last_modified TEXT,
    connections INTEGER NOT NULL DEFAULT 8 CHECK(connections IN (4,8,16,32)),
    budget_bytes INTEGER CHECK(budget_bytes IS NULL OR budget_bytes >= 0),
    checkpoint_sequence INTEGER NOT NULL DEFAULT 0 CHECK(checkpoint_sequence >= 0),
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX downloads_url ON downloads(source_url);
CREATE INDEX downloads_status ON downloads(status);

CREATE TABLE chunks (
    id INTEGER PRIMARY KEY,
    download_id INTEGER NOT NULL REFERENCES downloads(id) ON DELETE CASCADE,
    start_byte INTEGER NOT NULL CHECK(start_byte >= 0),
    end_byte INTEGER NOT NULL CHECK(end_byte > start_byte),
    next_byte INTEGER NOT NULL CHECK(next_byte BETWEEN start_byte AND end_byte),
    UNIQUE(download_id, start_byte)
) STRICT;
CREATE TRIGGER chunks_insert_bounds BEFORE INSERT ON chunks BEGIN
    SELECT RAISE(ABORT,'chunk exceeds file length') WHERE
        NEW.end_byte > (SELECT total_bytes FROM downloads WHERE id=NEW.download_id);
    SELECT RAISE(ABORT,'overlapping chunk') WHERE EXISTS (
        SELECT 1 FROM chunks WHERE download_id=NEW.download_id
        AND start_byte < NEW.end_byte AND NEW.start_byte < end_byte);
END;
CREATE TRIGGER chunks_update_bounds BEFORE UPDATE OF start_byte,end_byte,download_id ON chunks BEGIN
    SELECT RAISE(ABORT,'chunk exceeds file length') WHERE
        NEW.end_byte > (SELECT total_bytes FROM downloads WHERE id=NEW.download_id);
    SELECT RAISE(ABORT,'overlapping chunk') WHERE EXISTS (
        SELECT 1 FROM chunks WHERE download_id=NEW.download_id AND id<>OLD.id
        AND start_byte < NEW.end_byte AND NEW.start_byte < end_byte);
END;
CREATE TRIGGER downloads_length_bounds BEFORE UPDATE OF total_bytes ON downloads BEGIN
    SELECT RAISE(ABORT,'file length smaller than chunk') WHERE EXISTS (
        SELECT 1 FROM chunks WHERE download_id=OLD.id AND end_byte > NEW.total_bytes);
END;

CREATE TABLE usage_periods (
    id INTEGER PRIMARY KEY,
    cycle TEXT NOT NULL CHECK(cycle IN ('session','daily','monthly','manual')),
    started_ms INTEGER NOT NULL,
    ended_ms INTEGER CHECK(ended_ms IS NULL OR ended_ms >= started_ms)
) STRICT;
CREATE UNIQUE INDEX one_open_period ON usage_periods((1)) WHERE ended_ms IS NULL;

CREATE TABLE quota_policy (
    id INTEGER PRIMARY KEY CHECK(id=1),
    enabled INTEGER NOT NULL DEFAULT 0 CHECK(enabled IN (0,1)),
    limit_bytes INTEGER NOT NULL DEFAULT 1500000000 CHECK(limit_bytes>=0),
    warn_first INTEGER NOT NULL DEFAULT 80 CHECK(warn_first BETWEEN 1 AND 99),
    warn_second INTEGER NOT NULL DEFAULT 95 CHECK(warn_second BETWEEN warn_first+1 AND 100),
    active_period INTEGER NOT NULL REFERENCES usage_periods(id)
) STRICT;
CREATE TABLE usage_ledger (
    id INTEGER PRIMARY KEY,
    period_id INTEGER NOT NULL REFERENCES usage_periods(id),
    download_id INTEGER REFERENCES downloads(id) ON DELETE SET NULL,
    checkpoint_key TEXT NOT NULL UNIQUE,
    bytes INTEGER NOT NULL CHECK(bytes > 0),
    recorded_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX ledger_period ON usage_ledger(period_id);
CREATE INDEX ledger_download ON usage_ledger(download_id);

INSERT INTO usage_periods(id,cycle,started_ms)
VALUES (1,'manual',CAST(strftime('%s','now') AS INTEGER)*1000);
INSERT INTO quota_policy(id,active_period) VALUES (1,1);
