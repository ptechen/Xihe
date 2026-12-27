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
CREATE TABLE IF NOT EXISTS quality(task TEXT PRIMARY KEY,mode TEXT,answer TEXT,paused INTEGER);
CREATE TABLE IF NOT EXISTS decisions(task TEXT,revision INTEGER,actor TEXT,action TEXT,at INTEGER,PRIMARY KEY(task,revision));
CREATE TABLE IF NOT EXISTS decision_window(task TEXT PRIMARY KEY,expires INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS dependencies(child TEXT PRIMARY KEY,parent TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS remote_notice(task TEXT PRIMARY KEY, revision INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS remote_tasks ON tasks(channel,state);
