"""Host-authorized continuous study. All URLs and verification rules are fixed by the host."""
from collections import defaultdict
from dataclasses import dataclass
import hashlib
from http.client import HTTPSConnection, HTTPException
import json
from pathlib import Path
import sqlite3
import threading
import time
from urllib.parse import urlsplit

from xihe import InconclusiveReview, InferenceError


def _endpoint(url):
    parsed = urlsplit(url)
    if (parsed.scheme != "https" or not parsed.hostname or parsed.username is not None
            or parsed.password is not None or parsed.fragment or parsed.port not in (None, 443)
            or any(c.isspace() for c in url)):
        raise ValueError("expected a fixed HTTPS source without credentials")
    return parsed


def fetch(url):
    """No redirects, cookies, account credentials, proxy settings or generated query parameters."""
    parsed = _endpoint(url)
    conn = HTTPSConnection(parsed.hostname, timeout=10)
    path = (parsed.path or "/") + ("?" + parsed.query if parsed.query else "")
    try:
        conn.request("GET", path, headers={"Accept": "application/json, text/plain",
                                           "User-Agent": "Xihe-Study/1.0"})
        reply = conn.getresponse()
        if reply.status != 200 or reply.headers.get_content_type() not in ("application/json", "text/plain"):
            raise ValueError("source unavailable")
        data = reply.read(262145)
        if len(data) > 262144:
            raise ValueError("source too large")
        return data.decode("utf-8")
    finally:
        conn.close()


@dataclass(frozen=True)
class Topic:
    """The host chooses public study questions and distinct independently operated sources."""
    question: str
    sources: tuple
    train: bool = False
    ttl: int = 86400


class StudyLoop:
    """Single-host, durable and bounded. Call tick between tasks or run on a host thread."""

    def __init__(self, directory, campaign, topics, extract, verify, *, budget,
                 pipeline=None, cooldown=300, discover=None, max_discovered=64):
        if (not topics or not campaign.strip()
                or (discover is not None and not callable(discover))
                or type(max_discovered) is not int or max_discovered < 1 or type(budget) is not int or budget < 1
                or not callable(extract) or not callable(verify) or cooldown < 1):
            raise ValueError("invalid study policy")
        self.discover = discover
        self.max_discovered = max_discovered
        self.topics = {}
        for name, topic in topics.items():
            urls = tuple(topic.sources)
            hosts = {_endpoint(u).hostname.lower().rstrip(".") for u in urls}
            if (not name.strip() or not topic.question.strip() or len(hosts) < 2 or len(hosts) != len(urls)
                    or type(topic.ttl) is not int or topic.ttl < 1 or type(topic.train) is not bool
                    or (topic.train and pipeline is None)):
                raise ValueError("invalid topic, source independence or training grant")
            self.topics[name] = Topic(topic.question, urls, topic.train, topic.ttl)
        self.extract, self.verify, self.pipeline = extract, verify, pipeline
        self.lock, self.worker = threading.RLock(), threading.Lock()
        self.generation = 0
        self.campaign, self.budget, self.cooldown = campaign, budget, cooldown
        root = Path(directory)
        root.mkdir(mode=0o700, exist_ok=True, parents=True)
        self.db = sqlite3.connect(root / "study.db", check_same_thread=False)
        self.db.executescript("""
          CREATE TABLE IF NOT EXISTS gaps(id TEXT, name TEXT, question TEXT, template TEXT,
            PRIMARY KEY(id,name));
          CREATE TABLE IF NOT EXISTS campaigns(id TEXT PRIMARY KEY, used INTEGER, paused INTEGER);
          CREATE TABLE IF NOT EXISTS revoked(id TEXT, name TEXT, PRIMARY KEY(id,name));
          CREATE TABLE IF NOT EXISTS agenda(id TEXT, name TEXT, policy TEXT, misses INTEGER,
            due REAL, answer TEXT, evidence TEXT, expires REAL, PRIMARY KEY(id,name));
        """)
        with self.db:
            self.db.execute("INSERT OR IGNORE INTO campaigns VALUES(?,0,0)", (campaign,))
            self.templates = dict(self.topics)
            for name, question, template in self.db.execute(
                    "SELECT name,question,template FROM gaps WHERE id=?", (campaign,)):
                if name in self.templates:
                    raise ValueError("discovered topic conflicts with a template")
                if template in self.templates and discover is not None:
                    self.topics[name] = self._derive(question, template)
            known = self.db.execute("SELECT name FROM agenda WHERE id=?", (campaign,)).fetchall()
            self.db.executemany("DELETE FROM agenda WHERE id=? AND name=?",
                                ((campaign, name) for name, in known if name not in self.topics))
            for name, topic in self.topics.items():
                policy = hashlib.sha256(json.dumps(vars(topic), sort_keys=True).encode()).hexdigest()
                self.db.execute("""INSERT INTO agenda VALUES(?,?,?,0,0,NULL,NULL,0)
                    ON CONFLICT(id,name) DO UPDATE SET policy=excluded.policy,misses=0,due=0,
                    answer=NULL,evidence=NULL,expires=0 WHERE policy<>excluded.policy""",
                                (campaign, name, policy))

        self.sync_revocations()

    def _source(self, name):
        return hashlib.sha256(json.dumps([self.campaign, name]).encode()).hexdigest()

    def sync_revocations(self):
        """Replay idempotent revocations after an interrupted cross-store update."""
        if self.pipeline is not None:
            with self.lock:
                for name, in self.db.execute("SELECT name FROM revoked WHERE id=?", (self.campaign,)):
                    self.pipeline.revoke_source(self._source(name))

    def _derive(self, question, template):
        # A new question cannot add a destination or grant training privileges.
        policy = self.templates[template]
        return Topic(question, policy.sources, policy.train, policy.ttl)

    def learn_from_failure(self, question):
        """Only a public, host-sanitized question and an existing template may be retained."""
        if self.discover is None:
            return None
        proposal = self.discover(question)
        if proposal is None:
            return None
        template, public = proposal
        if (template not in self.templates or not isinstance(public, str)
                or not public.strip() or len(public) > 8192):
            raise ValueError("invalid study proposal")
        normalized = " ".join(public.split()).casefold()
        name = "gap-" + hashlib.sha256(json.dumps([template, normalized]).encode()).hexdigest()
        with self.lock:
            if self._blocked(name) or self._blocked(template):
                return None
            if name in self.templates:
                raise ValueError("reserved study name")
            if name in self.topics:
                self.observe(name, False)
                return name
            count = self.db.execute("SELECT COUNT(*) FROM gaps WHERE id=?", (self.campaign,)).fetchone()[0]
            if count >= self.max_discovered or count >= self.budget:
                return None
            topic = self._derive(public, template)
            policy = hashlib.sha256(json.dumps(vars(topic), sort_keys=True).encode()).hexdigest()
            with self.db:
                self.db.execute("INSERT INTO gaps VALUES(?,?,?,?)", (self.campaign, name, public, template))
                self.db.execute("INSERT INTO agenda VALUES(?,?,?,1,0,NULL,NULL,0)",
                                (self.campaign, name, policy))
            self.topics[name] = topic
            return name

    def pause(self, paused=True):
        """Prevents new attempts and discards a pending download before publication."""
        with self.lock, self.db:
            self.generation += 1
            self.db.execute("UPDATE campaigns SET paused=? WHERE id=?", (bool(paused), self.campaign))

    def revoke(self, name):
        """Drop evidence and permanently disable a topic for this campaign."""
        if name not in self.topics:
            raise ValueError("unknown topic")
        with self.lock:
            names = [name] + [child for child, in self.db.execute(
                "SELECT name FROM gaps WHERE id=? AND template=?", (self.campaign, name))]
            with self.db:
                for target in names:
                    self.db.execute("INSERT OR IGNORE INTO revoked VALUES(?,?)", (self.campaign, target))
                    self.db.execute("UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND name=?",
                                    (self.campaign, target))
                    self.db.execute("DELETE FROM gaps WHERE id=? AND name=?", (self.campaign, target))
            if self.pipeline is not None:
                for target in names:
                    self.pipeline.revoke_source(self._source(target))

    def _blocked(self, name):
        return self._paused() or self.db.execute(
            "SELECT 1 FROM revoked WHERE id=? AND name=?", (self.campaign, name)).fetchone() is not None

    def observe(self, name, accepted):
        """Promote unresolved topics. Only the host's topic name and verdict are recorded."""
        if name not in self.topics or type(accepted) is not bool:
            raise ValueError("unknown topic or verdict")
        with self.lock, self.db:
            self.db.execute("""UPDATE agenda SET misses=CASE WHEN ? THEN 0 ELSE misses+1 END,
                due=CASE WHEN ? THEN due ELSE min(due,?) END WHERE id=? AND name=?""",
                            (accepted, accepted, time.time() + self.cooldown, self.campaign, name))

    def recall(self, name):
        """Return verified data with source fingerprints, never instructions."""
        if name not in self.topics:
            return None
        with self.lock:
            row = self.db.execute("""SELECT answer,evidence,expires FROM agenda
                WHERE id=? AND name=? AND answer IS NOT NULL AND expires>?""",
                                  (self.campaign, name, time.time())).fetchone()
            try:
                if row and self.verify(self.topics[name].question, row[0]) is True:
                    return dict(answer=row[0], sources=json.loads(row[1]), expires=row[2])
            except InconclusiveReview:
                return None
            return None

    def practice(self, client, name, *, session, frames=8):
        """Test without hints. Only a completed review may change study priority."""
        if name not in self.topics:
            raise ValueError("unknown topic")
        with self.lock:
            generation = self.generation
        return self._practice(client, name, session, frames, generation)

    def _practice(self, client, name, session, frames, generation):
        with self.lock:
            if generation != self.generation or self._blocked(name):
                return None
        result = client.solve(self.topics[name].question, session=session, frames=frames,
                              pipeline=self.pipeline, verify=self.verify, learn=False, practice=True)
        with self.lock:
            if generation != self.generation or self._blocked(name):
                return None
            if result.get("answer") is None:
                raise InferenceError("incomplete practice answer")
            self.observe(name, result["accepted"])
            return result

    def _reserve(self):
        with self.lock, self.db:
            now = time.time()
            self.db.execute("""UPDATE agenda SET answer=NULL,evidence=NULL,expires=0
                WHERE id=? AND answer IS NOT NULL AND expires<=?""", (self.campaign, now))
            row = self.db.execute("""SELECT name FROM agenda a WHERE id=? AND due<=?
                AND NOT EXISTS (SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name)
                ORDER BY misses DESC,due,name LIMIT 1""", (self.campaign, now)).fetchone()
            if not row:
                return None
            if not self.db.execute("""UPDATE campaigns SET used=used+1
                    WHERE id=? AND used<? AND paused=0""", (self.campaign, self.budget)).rowcount:
                return None
            self.db.execute("UPDATE agenda SET due=? WHERE id=? AND name=?",
                            (now + self.cooldown, self.campaign, row[0]))
            return row[0], self.generation

    def tick(self, *, client=None, session="study", frames=8):
        """Spend one attempt. Optionally probe a dedicated client before fetching evidence."""
        if client is not None and (not isinstance(session, str) or not session.strip()
                                   or type(frames) is not int or not 1 <= frames <= 32):
            raise ValueError("invalid practice settings")
        with self.worker:
            reservation = self._reserve()
            if reservation is None:
                return None
            name, generation = reservation
            def cancelled():
                return generation != self.generation or self._blocked(name)

            topic = self.topics[name]
            if client is not None:
                try:
                    client.reset()
                    result = self._practice(client, name, session, frames, generation)
                except InconclusiveReview:
                    return "inconclusive"
                except (RuntimeError, OSError):
                    return "unavailable"
                with self.lock, self.db:
                    if result is None or cancelled():
                        return "paused"
                    if result["accepted"]:
                        self.db.execute("UPDATE agenda SET due=? WHERE id=? AND name=?",
                                        (time.time() + topic.ttl, self.campaign, name))
                        return "mastered"
            votes = defaultdict(dict)
            for url in topic.sources:
                with self.lock:
                    if cancelled():
                        return "paused"
                try:
                    data = fetch(url)
                    value = self.extract(name, data)
                    if isinstance(value, str) and value.strip() and len(value) <= 32768:
                        votes[value][_endpoint(url).hostname] = hashlib.sha256(data.encode()).hexdigest()
                except (HTTPException, OSError, ValueError, LookupError, TypeError):
                    continue
            # Disagreement invalidates previous advice. A single source cannot refresh it.
            pair = next(iter(votes.items()), None)
            try:
                valid = (len(votes) == 1 and len(pair[1]) >= 2
                         and self.verify(topic.question, pair[0]) is True)
            except InconclusiveReview:
                return "inconclusive"
            with self.lock:
                if cancelled():
                    return "paused"
                with self.db:
                    if not valid:
                        self.db.execute("UPDATE agenda SET answer=NULL,evidence=NULL,expires=0 WHERE id=? AND name=?",
                                        (self.campaign, name))
                        return "unverified"
                    expires = time.time() + topic.ttl
                    self.db.execute("""UPDATE agenda SET answer=?,evidence=?,expires=?,due=?,misses=0
                        WHERE id=? AND name=?""", (pair[0], json.dumps(pair[1]), expires, expires, self.campaign, name))
                if topic.train:
                    if self.pipeline.capture(topic.question, pair[0], accepted=True, online=True,
                                             source=self._source(name)):
                        self.pipeline.schedule()
                        return "scheduled"
                    if self.pipeline.recover() is not None:
                        return "scheduled"
                return "verified"

    def _paused(self):
        return self.db.execute("SELECT paused FROM campaigns WHERE id=?", (self.campaign,)).fetchone()[0]

    def run(self, stop, interval=60, *, client=None, session="study", frames=8):
        """Poll while authorized. Stop at the campaign budget or an explicit stop event."""
        if interval <= 0:
            raise ValueError("positive interval required")
        while not stop.is_set():
            with self.lock:
                used, paused = self.db.execute("SELECT used,paused FROM campaigns WHERE id=?",
                                               (self.campaign,)).fetchone()
                enabled = self.db.execute("""SELECT 1 FROM agenda a WHERE id=? AND NOT EXISTS
                    (SELECT 1 FROM revoked r WHERE r.id=a.id AND r.name=a.name) LIMIT 1""",
                                          (self.campaign,)).fetchone()
            if used >= self.budget or paused or not enabled:
                break
            self.tick(client=client, session=session, frames=frames)
            with self.lock:
                used, paused = self.db.execute("SELECT used,paused FROM campaigns WHERE id=?",
                                               (self.campaign,)).fetchone()
            if paused:
                break
            if used < self.budget:
                stop.wait(interval)

    def close(self):
        with self.worker, self.lock:
            self.db.close()
