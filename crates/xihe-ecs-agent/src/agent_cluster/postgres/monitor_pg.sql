CREATE INDEX IF NOT EXISTS xihe_workers_cap ON xihe_workers(capability,worker);
CREATE INDEX IF NOT EXISTS xihe_active_by_worker ON xihe_jobs(capability,worker) WHERE state='running';
CREATE TABLE IF NOT EXISTS xihe_streams(cap TEXT PRIMARY KEY,seq BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_events(cap TEXT NOT NULL,seq BIGINT NOT NULL,state TEXT NOT NULL,worker TEXT, PRIMARY KEY(cap,seq));
CREATE OR REPLACE FUNCTION xihe_emit_event() RETURNS trigger LANGUAGE plpgsql AS $body$
DECLARE pos BIGINT;
BEGIN
    IF TG_OP='UPDATE' AND OLD.state IS NOT DISTINCT FROM NEW.state THEN RETURN NEW; END IF;
    UPDATE xihe_streams SET seq=seq+1 WHERE cap=NEW.capability RETURNING seq INTO pos;
    IF FOUND THEN
        INSERT INTO xihe_events VALUES(NEW.capability,pos,NEW.state,NEW.worker);
        DELETE FROM xihe_events WHERE cap=NEW.capability AND seq<=pos-4096;
    END IF;
    RETURN NEW;
END;
$body$;
DROP TRIGGER IF EXISTS xihe_monitor ON xihe_jobs;
CREATE TRIGGER xihe_monitor AFTER INSERT OR UPDATE OF state ON xihe_jobs
FOR EACH ROW EXECUTE FUNCTION xihe_emit_event();
