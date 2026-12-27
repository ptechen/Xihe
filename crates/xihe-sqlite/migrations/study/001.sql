CREATE TABLE IF NOT EXISTS gaps(id TEXT,name TEXT,question TEXT,template TEXT,PRIMARY KEY(id,name));
CREATE TABLE IF NOT EXISTS campaigns(id TEXT PRIMARY KEY,used INTEGER,paused INTEGER);
CREATE TABLE IF NOT EXISTS revoked(id TEXT,name TEXT,PRIMARY KEY(id,name));
CREATE TABLE IF NOT EXISTS agenda(id TEXT,name TEXT,policy TEXT,misses INTEGER,due REAL,answer TEXT,evidence TEXT,expires REAL,PRIMARY KEY(id,name));
