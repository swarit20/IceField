-- Replace the constrained status column without rebuilding referenced rows.
DROP INDEX downloads_status;
DROP TRIGGER enqueue_completion;
ALTER TABLE downloads RENAME COLUMN status TO previous_status;
ALTER TABLE downloads ADD COLUMN status TEXT NOT NULL DEFAULT 'queued'
 CHECK(status IN ('queued','probing','active','paused','quota_paused','failed','verifying','completed','deleted_threat'));
UPDATE downloads SET status=previous_status;
ALTER TABLE downloads DROP COLUMN previous_status;
CREATE INDEX downloads_status ON downloads(status);

ALTER TABLE downloads ADD COLUMN av_status TEXT NOT NULL DEFAULT 'unavailable'
 CHECK(av_status IN ('scanning','clean','threat','unavailable'));
ALTER TABLE downloads ADD COLUMN av_engine TEXT NOT NULL DEFAULT '';
ALTER TABLE downloads ADD COLUMN av_details TEXT NOT NULL DEFAULT '';
ALTER TABLE downloads ADD COLUMN av_stamp TEXT;
ALTER TABLE downloads ADD COLUMN av_part_stamp TEXT;
ALTER TABLE downloads ADD COLUMN active_ms INTEGER NOT NULL DEFAULT 0;
ALTER TABLE downloads ADD COLUMN active_since_ms INTEGER;
CREATE TABLE completion_settings (
 id INTEGER PRIMARY KEY CHECK(id=1), close_hud INTEGER NOT NULL DEFAULT 1,
 show_popup INTEGER NOT NULL DEFAULT 1, auto_scan INTEGER NOT NULL DEFAULT 1,
 chime INTEGER NOT NULL DEFAULT 1, custom_exe TEXT NOT NULL DEFAULT '',
 custom_args TEXT NOT NULL DEFAULT '["{file}"]', threat_codes TEXT NOT NULL DEFAULT '[1]',
 vt_enabled INTEGER NOT NULL DEFAULT 0
) STRICT;
INSERT INTO completion_settings(id) VALUES(1);
ALTER TABLE completion_queue ADD COLUMN recovered INTEGER NOT NULL DEFAULT 0;
CREATE TRIGGER enqueue_completion AFTER UPDATE OF status ON downloads
WHEN NEW.status='completed' AND OLD.status<>'completed' BEGIN
 UPDATE downloads SET av_status=CASE (SELECT auto_scan FROM completion_settings) WHEN 1 THEN 'scanning' ELSE 'unavailable' END WHERE id=NEW.id;
 INSERT OR IGNORE INTO completion_queue(download_id) VALUES(NEW.id);
END;
CREATE TRIGGER timing_start AFTER UPDATE OF status ON downloads WHEN NEW.status='active' AND OLD.status<>'active' BEGIN
 UPDATE downloads SET active_since_ms=CAST((julianday('now')-2440587.5)*86400000 AS INTEGER) WHERE id=NEW.id;
END;
CREATE TRIGGER timing_stop AFTER UPDATE OF status ON downloads WHEN OLD.status='active' AND NEW.status<>'active' BEGIN
 UPDATE downloads SET active_ms=active_ms+MAX(0,CAST((julianday('now')-2440587.5)*86400000 AS INTEGER)-COALESCE(OLD.active_since_ms,OLD.updated_ms)),active_since_ms=NULL WHERE id=NEW.id;
END;
CREATE TRIGGER keep_removed_record BEFORE UPDATE OF status ON downloads
WHEN OLD.status='deleted_threat' AND NEW.status<>'deleted_threat' BEGIN
 SELECT RAISE(ABORT,'The downloaded file has been permanently removed');
END;
