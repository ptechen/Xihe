"""Single-writer offline evolution pipeline for a host-owned private directory."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import secrets
import sqlite3
import threading
import time
from itertools import islice
from tempfile import TemporaryDirectory

from xihe_transformer import Canary, train


class EvolutionPipeline:
    """Only sanitized, independently approved pairs may enter this training store."""

    def __init__(self, root, teacher, student, approve, *, batch=100, minimum=20,
                 floor=0.9, percent=5, validation_source=None, audit=None,
                 retries=0, **options):
        if (batch < 1 or minimum < 1 or not 0 < floor <= 1 or not 0 < percent < 100
                or not callable(approve) or type(retries) is not int or retries < 0
                or (audit is not None and not callable(audit))
                or (validation_source is not None and (not callable(validation_source) or audit is None))):
            raise ValueError("invalid evolution policy")
        self.root = Path(root)
        self.root.mkdir(mode=0o700, parents=True, exist_ok=True)
        self.teacher, self.student, self.approve = teacher, student, approve
        self.batch, self.options = batch, options
        self.validation_source, self.audit, self.retries = validation_source, audit, retries
        self.policy = dict(minimum=minimum, floor=floor, percent=percent,
                           device=options.get("device", "cpu"))
        self.lock = threading.RLock()
        self.fit_lock = threading.Lock()
        self.trainer = ThreadPoolExecutor(max_workers=1, thread_name_prefix="xihe-training")
        self.future = None
        self.dirty = self.running = False
        self.closed = False
        self.db = sqlite3.connect(self.root / "pipeline.db", check_same_thread=False)
        self.db.execute("CREATE TABLE IF NOT EXISTS samples (key TEXT PRIMARY KEY, q TEXT, a TEXT, test INTEGER)")
        self.db.execute("CREATE TABLE IF NOT EXISTS versions (name TEXT PRIMARY KEY, parent TEXT, seen INTEGER, result TEXT)")
        self.db.execute("CREATE TABLE IF NOT EXISTS route (id INTEGER PRIMARY KEY, state TEXT)")
        row = self.db.execute("SELECT state FROM route WHERE id=1").fetchone()
        self.route = json.loads(row[0]) if row else dict(processed=0, current=None,
            previous=None, state="base", accepted=0, reviewed=0)
        self.current = self._open(self.route["current"])
        if self.current:
            self.current.state = self.route["state"]
            self.current.accepted = self.route["accepted"]
            self.current.reviewed = self.route["reviewed"]
        self.previous = self._open(self.route["previous"])
        if self.previous:
            self.previous.state = "active"

    def schedule(self):
        """Coalesce ticks without losing feedback arriving during training."""
        with self.lock:
            if self.closed:
                raise RuntimeError("pipeline closed")
            self.dirty = True
            if not self.running:
                self.future = self.trainer.submit(self._tick)
                self.running = True
            return self.future

    def _tick(self):
        while True:
            with self.lock:
                self.dirty = False
            try:
                for attempt in range(self.retries + 1):
                    try:
                        result = self.advance()
                        break
                    except (OSError, sqlite3.OperationalError):
                        if attempt == self.retries:
                            raise
                        time.sleep(min(0.1 * (2 ** min(attempt, 5)), 2.0))
            except BaseException:
                with self.lock:
                    self.running = False
                raise
            with self.lock:
                if not self.dirty:
                    self.running = False
                    return result

    def close(self):
        with self.lock:
            self.closed = True
        self.trainer.shutdown(wait=True)
        self.db.close()
        if self.future:
            self.future.result()

    def _open(self, name):
        return Canary(self.root / name, **self.policy) if name else None

    def _save(self, *, release=None, **changes):
        state = dict(self.route, **changes)
        with self.db:
            if release:
                self.db.execute("INSERT INTO versions VALUES(?,?,?,?)", release)
            if state["current"]:
                self.db.execute("UPDATE versions SET result=? WHERE name=?", (state["state"], state["current"]))
            if state["current"] != self.route["current"] and state["current"] == self.route["previous"]:
                self.db.execute("UPDATE versions SET result='rollback' WHERE name=?", (self.route["current"],))
            self.db.execute("INSERT OR REPLACE INTO route VALUES(1, ?)", (json.dumps(state),))
        self.route = state
        return state["state"]

    def refresh_holdout(self):
        """Consume a bounded batch from an independent host stream. Never use live completions."""
        if self.validation_source is None:
            return 0
        return sum(self._capture(q, a, online=False, holdout=True)
                   for q, a in islice(self.validation_source(), max(self.batch, self.policy["minimum"] * 10)))

    def capture(self, question, answer, *, accepted, online=False):
        """Host approval returns a redacted pair or None. Duplicate samples have no weight."""
        if accepted is not True:
            return False
        return self._capture(question, answer, online=online, holdout=False)

    def _capture(self, question, answer, *, online, holdout):
        def partition(text):
            return hashlib.sha256(" ".join(text.split()).lower().encode()).digest()[0] < 51
        if (online and partition(question)) or (holdout and not partition(question)):
            return False
        pair = self.approve(question, answer)
        if pair is None:
            return False
        q, a = pair
        if not all(isinstance(t, str) and t.strip() and len(t) <= 32768 for t in (q, a)):
            raise ValueError("invalid reviewed sample")
        key = " ".join(q.split()).lower()
        test = partition(q)
        if (online and test) or (holdout and not test):
            return False
        if self.audit is not None and self.audit(q, a) is not True:
            return False
        with self.lock:
            with self.db:
                old = self.db.execute("SELECT a FROM samples WHERE key=?", (key,)).fetchone()
                if old:
                    if old[0] != a:
                        raise ValueError("conflicting labels")
                    return False
                self.db.execute("INSERT INTO samples VALUES(?,?,?,?)", (key, q, a, test))
            return True

    def versions(self):
        """Return immutable model IDs, lineage, training high water marks and rollout states."""
        with self.lock:
            return list(self.db.execute("SELECT name,parent,seen,result FROM versions ORDER BY rowid"))

    def advance(self):
        """Train a private snapshot outside the serving lock. Never replace a newer route."""
        with self.fit_lock, TemporaryDirectory(dir=self.root) as temp:
            with self.lock:
                if self.route["state"] == "canary":
                    return "canary"
                needed = self.db.execute("SELECT COUNT(*) FROM samples WHERE test=1").fetchone()[0]
            if needed < self.policy["minimum"]:
                self.refresh_holdout()
            with self.lock:
                counts = dict(self.db.execute("SELECT test, COUNT(*) FROM samples GROUP BY test"))
                if (counts.get(0, 0) - self.route["processed"] < self.batch
                        or counts.get(1, 0) < self.policy["minimum"]):
                    return "waiting"
                before = self.route["current"], self.route["state"]
                parent = before[0] if before[1] == "active" else None
                row = self.db.execute("SELECT seen FROM versions WHERE name=?", (parent,)).fetchone()
                offset = row[0] if row else 0
                rows = list(self.db.execute("SELECT q,a FROM samples WHERE test=0 ORDER BY rowid LIMIT -1 OFFSET ?", (offset,)))
                # A bounded, deterministic replay subset preserves older behavior.
                if offset:
                    rows.extend(self.db.execute("SELECT q,a FROM samples WHERE test=0 AND rowid IN "
                        "(SELECT rowid FROM samples WHERE test=0 ORDER BY rowid LIMIT ?) ORDER BY key LIMIT ?",
                        (offset, max(1, self.batch // 4))))
                tests = list(self.db.execute("SELECT q,a FROM samples WHERE test=1 ORDER BY rowid"))
            name = secrets.token_hex(16)
            for test, file in enumerate(("train.jsonl", "holdout.jsonl")):
                with (Path(temp) / file).open("x", encoding="utf-8") as out:
                    for q, a in (tests if test else rows):
                        item = dict(question=q, expected=a) if test else dict(messages=[
                            dict(role="user", content=q), dict(role="assistant", content=a)])
                        print(json.dumps(item), file=out)
            report = train(temp, self.root / name, self.teacher, self.student,
                           parent=self.root / parent if parent else None, **self.options)
            score = report["student"]
            floor = max(score["base"], self.policy["floor"] * report["holdout"])
            candidate = self._open(name) if (score["passed"] >= floor
                                             and not score["regressions"]) else None
            with self.lock:
                if before != (self.route["current"], self.route["state"]):
                    self._save(release=(name, parent, counts[0], "stale"))
                    return "stale"
                if not candidate:
                    self._save(processed=counts[0], release=(name, parent, counts[0], "rejected"))
                    return "rejected"
                old = self.current if parent else None
                self._save(processed=counts[0], current=name, state="canary", reviewed=0,
                           accepted=0, previous=parent, release=(name, parent, counts[0], "canary"))
                self.current, self.previous = candidate, old
                if old:
                    old.pending.clear()
                return "canary"

    def _serving(self, session):
        if not self.current or self.current.state == "rollback":
            return None
        if self.current.state == "canary":
            bucket = int.from_bytes(hashlib.sha256(session.encode()).digest()[:8], "big") % 100
            if bucket >= self.current.percent:
                return self.previous
        return self.current

    def predict(self, session, question):
        """Before the first release the host serves its existing baseline."""
        with self.lock:
            model = self._serving(session)
            if model is None:
                return None, None
            return model.predict(session, question, reviewable=model is self.current)

    def probe(self, session, question):
        """Practice without issuing or expiring any rollout tickets."""
        with self.lock:
            model = self._serving(session)
            if model is None:
                return None, False
            answer, _ = model.predict(session, question, reviewable=False)
            return answer, True

    def review(self, ticket, accepted):
        with self.lock:
            if not self.current:
                raise ValueError("no release")
            state = self.current.review(ticket, accepted)
            if state == "rollback":
                return self.rollback()
            return self._save(state=state, accepted=self.current.accepted,
                              reviewed=self.current.reviewed)

    def rollback(self):
        with self.lock:
            if self.previous:
                self._save(current=self.route["previous"], previous=None, state="active",
                           accepted=0, reviewed=0)
                self.current, self.previous = self.previous, None
                self.current.accepted = self.current.reviewed = 0
            elif self.current:
                self.current.rollback()
                self._save(state="rollback", accepted=0, reviewed=0)
            return "rollback"
