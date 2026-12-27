CREATE TABLE IF NOT EXISTS scores(
route BLOB, difficulty INTEGER, attempts INTEGER, hits INTEGER,
seconds REAL, cost REAL, PRIMARY KEY(route,difficulty))
