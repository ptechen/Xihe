CREATE TABLE IF NOT EXISTS xihe_checkpoints (
    slot TEXT PRIMARY KEY, version INTEGER NOT NULL, payload BLOB NOT NULL
);
CREATE TABLE IF NOT EXISTS xihe_effects (
    slot TEXT NOT NULL REFERENCES xihe_checkpoints(slot) ON DELETE CASCADE,
    agent TEXT NOT NULL,
    PRIMARY KEY(slot,agent)
) WITHOUT ROWID
