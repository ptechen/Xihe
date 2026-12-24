PRAGMA locking_mode=EXCLUSIVE;
BEGIN EXCLUSIVE;
CREATE TABLE IF NOT EXISTS tasks(id TEXT PRIMARY KEY,created INTEGER,channel TEXT,
    question TEXT,state TEXT,detail TEXT,revision INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS events(channel TEXT,event TEXT,task TEXT,PRIMARY KEY(channel,event));
CREATE TABLE IF NOT EXISTS inputs(task TEXT PRIMARY KEY,source TEXT,profile TEXT,
    scope TEXT,checkpoint TEXT,history TEXT);
CREATE TABLE IF NOT EXISTS training(seq INTEGER PRIMARY KEY,task TEXT UNIQUE,scope TEXT,flow TEXT);
CREATE INDEX IF NOT EXISTS samples ON training(scope,seq);
CREATE TABLE IF NOT EXISTS goals(id TEXT PRIMARY KEY,question TEXT,source TEXT,
    profile TEXT,period INTEGER,remaining INTEGER,due INTEGER,paused INTEGER,
    last TEXT,version INTEGER);
UPDATE tasks SET state=CASE WHEN id IN
    (SELECT task FROM inputs WHERE checkpoint IS NOT NULL) THEN 'suspended'
    ELSE 'interrupted' END, revision=revision+1 WHERE state IN ('running','approval','review');
COMMIT;
