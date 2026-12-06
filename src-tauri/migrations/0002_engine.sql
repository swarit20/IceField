ALTER TABLE downloads ADD COLUMN error TEXT;
ALTER TABLE quota_policy ADD COLUMN speed_bps INTEGER CHECK(speed_bps > 0);
ALTER TABLE usage_periods ADD COLUMN warned INTEGER NOT NULL DEFAULT 0;
-- A lease owns a bounded request and reserves quota before any worker sends it.
CREATE TABLE leases (
  chunk_id INTEGER PRIMARY KEY REFERENCES chunks(id) ON DELETE CASCADE,
  period_id INTEGER NOT NULL REFERENCES usage_periods(id),
  stop_byte INTEGER NOT NULL,
  held INTEGER NOT NULL CHECK(held>=0)
) STRICT;
-- A power failure can interrupt reception before the next durable checkpoint.
-- Keep that exposure separate from confirmed payload bytes.
CREATE TABLE interrupted_reservations (
  id INTEGER PRIMARY KEY,
  download_id INTEGER REFERENCES downloads(id) ON DELETE SET NULL,
  period_id INTEGER NOT NULL REFERENCES usage_periods(id),
  bytes INTEGER NOT NULL CHECK(bytes>0)
) STRICT;
CREATE INDEX interrupted_period ON interrupted_reservations(period_id);
CREATE INDEX interrupted_download ON interrupted_reservations(download_id);
-- Materialized byte totals keep quota admission O(1) as the ledger grows.
ALTER TABLE usage_periods ADD COLUMN confirmed_bytes INTEGER NOT NULL DEFAULT 0 CHECK(confirmed_bytes >= 0);
ALTER TABLE downloads ADD COLUMN charged_bytes INTEGER NOT NULL DEFAULT 0 CHECK(charged_bytes >= 0);
UPDATE usage_periods SET confirmed_bytes=(SELECT COALESCE(SUM(bytes),0) FROM usage_ledger WHERE period_id=usage_periods.id);
UPDATE downloads SET charged_bytes=(SELECT COALESCE(SUM(bytes),0) FROM usage_ledger WHERE download_id=downloads.id);
CREATE TRIGGER charge_payload AFTER INSERT ON usage_ledger BEGIN
    UPDATE usage_periods SET confirmed_bytes=confirmed_bytes+NEW.bytes WHERE id=NEW.period_id;
    UPDATE downloads SET charged_bytes=charged_bytes+NEW.bytes WHERE id=NEW.download_id;
END;
ALTER TABLE downloads ADD COLUMN ledger_key TEXT;
UPDATE downloads SET ledger_key=lower(hex(randomblob(16)));
CREATE UNIQUE INDEX downloads_ledger_key ON downloads(ledger_key);
CREATE TRIGGER init_download_key AFTER INSERT ON downloads BEGIN
    UPDATE downloads SET ledger_key=lower(hex(randomblob(16))) WHERE id=NEW.id;
END;
