CREATE INDEX package_mode ON download_packages(mode);
CREATE INDEX package_extraction_work ON download_packages(extraction_state, id) WHERE auto_extract=1;
CREATE INDEX package_extraction_active ON download_packages(extraction_state) WHERE extraction_state='extracting';
