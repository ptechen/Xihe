DELETE FROM grants WHERE route LIKE 'hook:%';
DELETE FROM permissions WHERE token NOT IN (SELECT token FROM grants);
UPDATE outbox SET status='recover' WHERE status='preparing';
UPDATE outbox SET status='unknown' WHERE status='sending';
UPDATE inbound SET state='interrupted' WHERE state='started';
