UPDATE tasks SET state=CASE WHEN id IN
    (SELECT task FROM inputs WHERE checkpoint IS NOT NULL) THEN 'suspended'
    ELSE 'interrupted' END, revision=revision+1 WHERE state IN ('running','approval','review');
-- Startup transitions bypass Host::set. Keep private references only for resumable jobs.
DELETE FROM quality WHERE NOT EXISTS (
    SELECT 1 FROM tasks WHERE id=quality.task AND state IN ('suspended','waiting')
);
INSERT OR IGNORE INTO dependencies SELECT id,json_extract(detail,'$.after') FROM tasks WHERE state='waiting';
