"""Opt-in live HTTPS smoke test. Reads public release metadata, never trains."""
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "sdk/python"))
from xihe_autonomy import StudyLoop, Topic


SOURCES = ("https://pypi.org/pypi/requests/2.32.3/json",
           "https://api.github.com/repos/psf/requests/releases/tags/v2.32.3")


def extract(name, text):
    data = json.loads(text)
    if not isinstance(data, dict) or name != "release":
        raise ValueError("unexpected record")
    if isinstance(data.get("info"), dict) and data["info"].get("name") == "requests":
        return data["info"]["version"]
    if (data.get("html_url") == "https://github.com/psf/requests/releases/tag/v2.32.3"
            and isinstance(data.get("tag_name"), str)):
        return data["tag_name"].removeprefix("v")
    raise ValueError("unexpected release metadata")


def main():
    question = "What version corresponds to the requests tag v2.32.3?"
    with TemporaryDirectory() as tmp:
        study = StudyLoop(tmp, "public", {"release": Topic(question, SOURCES)}, extract,
                          lambda q, value: q == question and value == "2.32.3", budget=1)
        try:
            outcome = study.tick()
            evidence = study.recall("release")
            if outcome != "verified" or not evidence or len(evidence["sources"]) != 2:
                raise SystemExit("could not verify both public sources")
            print(json.dumps(dict(outcome=outcome, sources=evidence["sources"])))
        finally:
            study.close()


if __name__ == "__main__":
    main()
