CREATE TABLE IF NOT EXISTS xihe_primary(
    slot INTEGER PRIMARY KEY CHECK(slot=1), term BIGINT NOT NULL, node TEXT NOT NULL, deadline BIGINT NOT NULL
);
INSERT INTO xihe_primary VALUES(1,0,'',0) ON CONFLICT(slot) DO NOTHING;
CREATE TABLE IF NOT EXISTS xihe_jobs(
    id TEXT PRIMARY KEY, seq BIGSERIAL, capability TEXT NOT NULL, prompt TEXT NOT NULL, attempts BIGINT NOT NULL,
    state TEXT NOT NULL DEFAULT 'queued', attempt BIGINT NOT NULL DEFAULT 0,
    worker TEXT, deadline BIGINT, output TEXT
);
CREATE INDEX IF NOT EXISTS xihe_jobs_ready ON xihe_jobs(capability,state,seq);
CREATE INDEX IF NOT EXISTS xihe_jobs_deadline ON xihe_jobs(deadline) WHERE state='running';
CREATE TABLE IF NOT EXISTS xihe_workers(worker TEXT PRIMARY KEY,capability TEXT NOT NULL,seen BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS xihe_skills(capability TEXT PRIMARY KEY,revision BIGINT,tools TEXT);
CREATE TABLE IF NOT EXISTS xihe_checkpoints(
    slot TEXT PRIMARY KEY, version INTEGER NOT NULL, revision BIGINT NOT NULL,
    payload BYTEA NOT NULL, effects TEXT[] NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS xihe_votes(capability TEXT NOT NULL,topic TEXT NOT NULL,worker TEXT NOT NULL,revision BIGINT NOT NULL,value TEXT NOT NULL,PRIMARY KEY(capability,topic,worker));

CREATE TABLE IF NOT EXISTS xihe_rounds(capability TEXT NOT NULL,topic TEXT NOT NULL,deadline BIGINT NOT NULL,ms BIGINT NOT NULL,PRIMARY KEY(capability,topic));

CREATE TABLE IF NOT EXISTS xihe_model_history(capability TEXT NOT NULL,revision BIGINT NOT NULL,version TEXT NOT NULL,PRIMARY KEY(capability,revision));
CREATE TABLE IF NOT EXISTS xihe_models(capability TEXT PRIMARY KEY,revision BIGINT NOT NULL,version TEXT NOT NULL);
