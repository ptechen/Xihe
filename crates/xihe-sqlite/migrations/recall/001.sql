CREATE TABLE IF NOT EXISTS recall_votes(ns TEXT,k TEXT,source TEXT,rev INTEGER,value TEXT,PRIMARY KEY(ns,k,source));
CREATE TABLE IF NOT EXISTS recall_items(ns TEXT,k TEXT,fact BLOB,vec BLOB,PRIMARY KEY(ns,k));
CREATE TABLE IF NOT EXISTS recall_buckets(ns TEXT,t INTEGER,b INTEGER,k TEXT,PRIMARY KEY(ns,t,b,k));
CREATE INDEX IF NOT EXISTS recall_by_topic ON recall_buckets(ns,k);
