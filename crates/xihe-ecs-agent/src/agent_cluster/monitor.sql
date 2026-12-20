CREATE INDEX IF NOT EXISTS xihe_workers_cap ON xihe_workers(capability,worker);
CREATE INDEX IF NOT EXISTS xihe_active_by_worker ON xihe_jobs(capability,worker) WHERE state='running';
CREATE TABLE IF NOT EXISTS xihe_streams(cap TEXT PRIMARY KEY,seq BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_events(cap TEXT NOT NULL,seq BIGINT NOT NULL,state TEXT NOT NULL,worker TEXT, PRIMARY KEY(cap,seq));
CREATE TRIGGER IF NOT EXISTS xihe_monitor_insert AFTER INSERT ON xihe_jobs
WHEN EXISTS(SELECT 1 FROM xihe_streams WHERE cap=NEW.capability)
BEGIN
    UPDATE xihe_streams SET seq=seq+1 WHERE cap=NEW.capability;
    INSERT INTO xihe_events SELECT cap,seq,NEW.state,NEW.worker FROM xihe_streams WHERE cap=NEW.capability;
    DELETE FROM xihe_events WHERE cap=NEW.capability AND seq<=(SELECT seq-4096 FROM xihe_streams WHERE cap=NEW.capability);
END;
CREATE TRIGGER IF NOT EXISTS xihe_monitor_update AFTER UPDATE OF state ON xihe_jobs
WHEN OLD.state<>NEW.state AND EXISTS(SELECT 1 FROM xihe_streams WHERE cap=NEW.capability)
BEGIN
    UPDATE xihe_streams SET seq=seq+1 WHERE cap=NEW.capability;
    INSERT INTO xihe_events SELECT cap,seq,NEW.state,NEW.worker FROM xihe_streams WHERE cap=NEW.capability;
    DELETE FROM xihe_events WHERE cap=NEW.capability AND seq<=(SELECT seq-4096 FROM xihe_streams WHERE cap=NEW.capability);
END;
