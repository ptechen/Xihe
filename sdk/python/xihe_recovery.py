"""Single-host agent checkpoints with optional model release and training state."""
from contextlib import contextmanager, nullcontext
import json
import secrets


@contextmanager
def _checkpoint_store(study, pipeline):
    if study.pipeline is not pipeline:
        raise ValueError("campaign belongs to a different pipeline")
    # A running fit may call a validation source that reads the study store.
    fit = pipeline.fit_lock if pipeline is not None else nullcontext()
    route = pipeline.lock if pipeline is not None else nullcontext()
    with fit, study.worker, study.lock, route:
        if pipeline is not None:
            yield pipeline.db
        else:
            study.db.execute("CREATE TABLE IF NOT EXISTS recovery(campaign TEXT PRIMARY KEY, point TEXT)")
            yield study.db


def _state(client, study, pipeline):
    study.sync_revocations()
    with study.db:
        study.db.execute("CREATE TABLE IF NOT EXISTS study_identity(id INTEGER PRIMARY KEY, token TEXT)")
        study.db.execute("INSERT OR IGNORE INTO study_identity VALUES(1,?)",(secrets.token_hex(16),))
    identity = study.db.execute("SELECT token FROM study_identity WHERE id=1").fetchone()[0]
    used, = study.db.execute("SELECT used FROM campaigns WHERE id=?", (study.campaign,)).fetchone()
    point = dict(identity=identity, campaign=study.campaign, used=used,
                 runtime=json.loads(json.dumps(client.session_identity)))
    if pipeline is not None:
        point.update(generation=pipeline.route["generation"], model=pipeline.route["current"],
                     state=pipeline.route["state"])
    return point


def save(client, study, pipeline=None):
    """Publish the pointer last. No pending task, prompt or key is copied into the manifest."""
    with _checkpoint_store(study, pipeline) as store:
        point = _state(client, study, pipeline)
        slot = secrets.token_hex(16)
        point.update(slot=slot, **client.runtime("save", slot=slot))
        with store:
            store.execute("INSERT OR REPLACE INTO recovery VALUES(?,?)",
                          (study.campaign, json.dumps(point)))
        return slot


def restore(client, study, pipeline=None):
    """Restore a fresh MCP session and resume interrupted work without rewinding host decisions."""
    with _checkpoint_store(study, pipeline) as store:
        live = _state(client, study, pipeline)
        row = store.execute("SELECT point FROM recovery WHERE campaign=?", (study.campaign,)).fetchone()
        if not row:
            raise ValueError("no committed recovery point")
        saved = json.loads(row[0])
        if any(live[k] != saved[k] for k in live if k != "used") or live["used"] < saved["used"]:
            raise ValueError("incompatible or stale recovery point")
        state = client.runtime("restore", slot=saved["slot"], sequence=saved["sequence"])
        if pipeline is not None and not study._paused():
            pipeline.recover()
        return state
