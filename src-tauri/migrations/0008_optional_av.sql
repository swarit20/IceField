-- Make post-completion antivirus scanning optional by default and clear legacy quota caps.
UPDATE completion_settings SET auto_scan=0 WHERE id=1;
UPDATE downloads SET av_status='unavailable' WHERE status='completed' AND av_status='scanning';
UPDATE quota_policy SET enabled=0 WHERE id=1;
UPDATE downloads SET status='paused' WHERE status='quota_paused';
