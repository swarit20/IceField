ALTER TABLE download_packages ADD COLUMN auto_extract INTEGER NOT NULL DEFAULT 0;
ALTER TABLE download_packages ADD COLUMN extraction_state TEXT NOT NULL DEFAULT 'pending'
    CHECK (extraction_state IN ('pending', 'extracting', 'done', 'notice'));
ALTER TABLE download_packages ADD COLUMN extraction_notice TEXT;
