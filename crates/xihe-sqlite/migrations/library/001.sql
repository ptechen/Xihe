CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL, data TEXT NOT NULL
);
CREATE TABLE rooms (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT UNIQUE NOT NULL, agent TEXT NOT NULL, title TEXT NOT NULL,
    folded TEXT NOT NULL, task TEXT, turn_count INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX agent_rooms ON rooms(agent,seq);
CREATE TABLE turns (
    room_id TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    turn_index INTEGER NOT NULL CHECK(turn_index>=0),
    model TEXT NOT NULL, question TEXT NOT NULL, answer TEXT NOT NULL,
    folded TEXT NOT NULL, detail TEXT NOT NULL, skills TEXT,
    PRIMARY KEY(room_id,turn_index)
) WITHOUT ROWID;
CREATE INDEX skill_turns ON turns(room_id,turn_index) WHERE skills IS NOT NULL;
CREATE TABLE pending_deliveries (
    id TEXT PRIMARY KEY, route TEXT NOT NULL, room TEXT NOT NULL REFERENCES rooms(id) ON DELETE CASCADE,
    service TEXT NOT NULL, event TEXT, body TEXT NOT NULL, created INTEGER NOT NULL
);
CREATE TABLE agents (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE models (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE desks (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE addons (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE addon_versions (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE knowledge (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE schedules (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE learning_profiles (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE extension_grants (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
CREATE TABLE evolution_configs (key TEXT PRIMARY KEY, position INTEGER NOT NULL, data TEXT NOT NULL);
