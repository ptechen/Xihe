"""Single-host routing among authorized inference clients, with no prompt storage."""
from dataclasses import dataclass
import hashlib
import json
import math
from pathlib import Path
import sqlite3
import time

from xihe import InferenceError, Xihe


@dataclass(frozen=True)
class ModelRoute:
    """Prices use a common currency. Estimate is per task when token usage is unknown."""
    client: Xihe
    estimate: float
    quality: float = 0.5
    seconds: float = 1.0
    input_per_million: float = 0.0
    output_per_million: float = 0.0
    strategies: object = None

    def __post_init__(self):
        if (not 0 <= self.quality <= 1 or not all(
                type(x) in (int, float) and math.isfinite(x) and x >= 0 for x in
                (self.estimate, self.seconds, self.input_per_million, self.output_per_million))):
            raise ValueError("invalid route estimates")

    def price(self, usage):
        inputs, outputs = usage.get("input_tokens", 0), usage.get("output_tokens", 0)
        if inputs + outputs == 0 or not (self.input_per_million or self.output_per_million):
            return self.estimate
        return (inputs * self.input_per_million + outputs * self.output_per_million) / 1_000_000


class ModelRouter:
    """Synchronous, one task domain. Caller owns a separate Xihe client for each route."""

    def __init__(self, root, domain, routes, *, cost_scale, seconds_scale=10, exploration=0.15,
                 classify=None):
        self.routes = dict(routes)
        if (not self.routes or not isinstance(domain, str) or not domain.strip()
                or any(not isinstance(k, str) or not k.strip() or not isinstance(v, ModelRoute)
                       for k, v in self.routes.items())
                or len({id(r.client) for r in self.routes.values()}) != len(self.routes)
                or not all(math.isfinite(x) and x > 0 for x in (cost_scale, seconds_scale))
                or not 0 <= exploration <= 1 or (classify is not None and not callable(classify))):
            raise ValueError("invalid routing policy")
        self.keys = {k: hashlib.sha256(json.dumps([domain, k, r.client.session_identity]).encode()).digest()
                     for k, r in self.routes.items()}
        self.cost_scale, self.seconds_scale = cost_scale, seconds_scale
        self.exploration, self.classify = exploration, classify
        Path(root).mkdir(mode=0o700, parents=True, exist_ok=True)
        self.db = sqlite3.connect(Path(root) / "routing.db")
        self.db.execute("""CREATE TABLE IF NOT EXISTS scores(
            route BLOB, difficulty INTEGER, attempts INTEGER, hits INTEGER,
            seconds REAL, cost REAL, PRIMARY KEY(route,difficulty))""")

    def scores(self, difficulty, *, max_cost=None):
        """Explain the current choice without issuing any request."""
        if (type(difficulty) is not int or not 1 <= difficulty <= 5 or
                (max_cost is not None and (not math.isfinite(max_cost) or max_cost < 0))):
            raise ValueError("expected difficulty 1-5 and a nonnegative cost ceiling")
        choices = {}
        for name, route in self.routes.items():
            row = self.db.execute("SELECT attempts,hits,seconds,cost FROM scores WHERE route=? AND difficulty=?",
                                  (self.keys[name], difficulty)).fetchone()
            n, hits, seconds, cost = row or (0, 0, route.seconds, route.estimate)
            if max_cost is not None and max(cost, route.estimate) > max_cost:
                continue
            choices[name] = dict(attempts=n, success=(hits + 2 * route.quality) / (n + 2),
                                 seconds=seconds, cost=cost)
        total = sum(item["attempts"] for item in choices.values())
        for item in choices.values():
            # Difficult tasks put more weight on correctness. UCB explores under-sampled routes.
            bonus = self.exploration * math.sqrt(math.log1p(total) / (item["attempts"] + 1))
            penalty = item["seconds"] / self.seconds_scale + item["cost"] / self.cost_scale
            item["score"] = item["success"] + bonus - penalty / difficulty
        return choices

    def _record(self, name, difficulty, accepted, seconds, cost):
        with self.db:
            self.db.execute("""INSERT INTO scores VALUES(?,?,1,?,?,?)
                ON CONFLICT(route,difficulty) DO UPDATE SET attempts=attempts+1, hits=hits+excluded.hits,
                seconds=0.8*seconds+0.2*excluded.seconds, cost=0.8*cost+0.2*excluded.cost""",
                            (self.keys[name], difficulty, int(accepted), seconds, cost))

    def solve(self, question, *, verify, difficulty=None, max_cost=None, frames=8, practice=False):
        """Run exactly once. Practice and inconclusive verification do not affect scores."""
        if not callable(verify):
            raise ValueError("independent verifier required")
        if difficulty is None and self.classify is not None:
            difficulty = self.classify(question)
        choices = self.scores(difficulty, max_cost=max_cost)
        if not choices:
            raise ValueError("no authorized model within estimated cost ceiling")
        name = max(choices, key=lambda key: choices[key]["score"])
        route = self.routes[name]
        started, seconds = time.monotonic(), None

        def timed_review(q, a):
            nonlocal seconds
            seconds = time.monotonic() - started
            return verify(q, a)

        try:
            result = route.client.solve(question, verify=timed_review, frames=frames,
                                        strategies=route.strategies, practice=practice)
        except InferenceError:
            # Do not attribute a verifier's own failure to the selected model.
            if not practice and seconds is None:
                self._record(name, difficulty, False, time.monotonic() - started, route.price(route.client.last_usage))
            raise
        if seconds is None:
            seconds = time.monotonic() - started
        cost = route.price(route.client.last_usage)
        if not practice:
            self._record(name, difficulty, result["accepted"], seconds, cost)
        return dict(result, route=name, difficulty=difficulty, seconds=seconds, cost=cost)

    def close(self):
        self.db.close()
