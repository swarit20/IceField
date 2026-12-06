CREATE TABLE download_packages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    display_name TEXT NOT NULL,
    save_dir TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('running', 'paused', 'canceling'))
);
CREATE TABLE package_parts (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    package_id INTEGER NOT NULL REFERENCES download_packages(id) ON DELETE CASCADE,
    part_index INTEGER NOT NULL,
    name TEXT NOT NULL,
    url TEXT NOT NULL,
    size INTEGER,
    error TEXT,
    download_id INTEGER UNIQUE REFERENCES downloads(id) ON DELETE SET NULL,
    UNIQUE(package_id, part_index)
);
