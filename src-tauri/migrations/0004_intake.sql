ALTER TABLE downloads ADD COLUMN category TEXT CHECK (category IN ('Videos','Archives','Software','Documents','Audio'));
-- Snapshot of the regular destination file the user explicitly agreed to replace.
ALTER TABLE downloads ADD COLUMN replace_stamp TEXT;
CREATE INDEX downloads_filename ON downloads(display_name COLLATE NOCASE);
