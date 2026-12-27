CREATE TABLE IF NOT EXISTS xihe_jobs(
id TEXT PRIMARY KEY, capability TEXT NOT NULL, prompt TEXT NOT NULL, attempts INTEGER NOT NULL,
state TEXT NOT NULL DEFAULT 'queued', attempt INTEGER NOT NULL DEFAULT 0,
worker TEXT, deadline INTEGER, output TEXT);
CREATE TABLE IF NOT EXISTS xihe_rounds(capability TEXT NOT NULL,topic TEXT NOT NULL,deadline BIGINT NOT NULL,ms BIGINT NOT NULL,PRIMARY KEY(capability,topic));
CREATE TABLE IF NOT EXISTS xihe_votes(capability TEXT NOT NULL,topic TEXT NOT NULL,worker TEXT NOT NULL,revision BIGINT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(capability,topic,worker));
CREATE TABLE IF NOT EXISTS xihe_primary(slot INTEGER PRIMARY KEY CHECK(slot=1),term INTEGER NOT NULL,node TEXT NOT NULL,deadline INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_publications(capability TEXT PRIMARY KEY,revision INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_model_history(capability TEXT NOT NULL,revision INTEGER NOT NULL,version TEXT NOT NULL,PRIMARY KEY(capability,revision));
CREATE TABLE IF NOT EXISTS xihe_models(capability TEXT PRIMARY KEY,revision INTEGER NOT NULL,version TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_workers(worker TEXT PRIMARY KEY,capability TEXT NOT NULL,seen INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_skills(capability TEXT PRIMARY KEY,tools TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS xihe_jobs_ready ON xihe_jobs(capability,state);
CREATE INDEX IF NOT EXISTS xihe_jobs_deadline ON xihe_jobs(deadline) WHERE state='running';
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
