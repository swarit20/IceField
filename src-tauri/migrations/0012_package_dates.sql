ALTER TABLE download_packages ADD COLUMN created_ms INTEGER NOT NULL DEFAULT 0;
UPDATE download_packages SET created_ms = COALESCE((
    SELECT MIN(d.created_ms) FROM package_parts p JOIN downloads d ON d.id = p.download_id
    WHERE p.package_id = download_packages.id
), 0);
CREATE TRIGGER package_date AFTER INSERT ON download_packages WHEN NEW.created_ms = 0
BEGIN
    UPDATE download_packages SET created_ms = CAST(strftime('%s','now') AS INTEGER) * 1000
    WHERE id = NEW.id;
END;
