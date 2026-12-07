"""Export the reviewed synthetic forecast to an independent fixture reader."""

import argparse
import json
import subprocess
import sys
import tempfile
from dataclasses import asdict, replace
from pathlib import Path

from pinned_owner import verified_blobs


BACKEND_REVISION = "524a71aa42713a8da6215b724e6d31964a2a14ba"
BACKEND_FILES = {
    "tests/contracts/cost_forecast/forecast.py":
        "1ba63dc6fe280e3c30ae618e6ca1bf48e29e41b4d20c63d5535cee41f12e6026",
    "tests/contracts/cost_forecast/test_forecast.py":
        "12cd43aecf624c6b6f62a5500d54d8e31d82f558cf95891c45511c44b4e3545e",
}


def export_fixture():
    # These imports resolve to the verified temporary copies in the child process.
    from forecast import Cutoff, ForecastError, forecast
    from test_forecast import BUILD, FIRST, LATER, SECOND, JobCompletionForecastTest, revise

    fixture = JobCompletionForecastTest()
    fixture.setUp()
    other = fixture.progress.other_estimate
    alternative = replace(
        fixture.progress,
        other_estimate=(*other, revise(other[-1], SECOND, 1_700_000, recorded_at=LATER)),
    )

    def complete(cutoff, facts):
        result = forecast(BUILD, cutoff, facts)
        return {
            "status": "complete",
            "scope": asdict(result.scope),
            "cutoff": {key: value.isoformat() for key, value in asdict(result.cutoff).items()},
            "currency": result.currency,
            "sources": {
                role: [
                    {
                        **asdict(snapshot.ref),
                        "through": snapshot.through.isoformat(),
                        "recorded_at": snapshot.recorded_at.isoformat(),
                    }
                    for snapshot in history
                ]
                for role, history in vars(result.evidence).items()
            },
            "amounts": {
                "baseline_cents": result.baseline_cents,
                "actual_cents": result.actual_cents,
                "open_committed_cents": result.open_committed_cents,
                "other_estimate_cents": result.other_estimate_cents,
                "eac_cents": result.eac_cents,
            },
        }

    cutoff = Cutoff(SECOND, LATER)
    cases = {
        "initial": complete(Cutoff(FIRST, FIRST), fixture.initial),
        "recognized": complete(cutoff, fixture.progress),
        "alternative": complete(cutoff, alternative),
    }
    try:
        forecast(BUILD, cutoff, replace(fixture.progress, other_estimate=()))
    except ForecastError as error:
        if str(error) != "other estimate: missing evidence":
            raise
        cases["incomplete"] = {
            "status": "unknown",
            "scope": cases["recognized"]["scope"],
            "cutoff": cases["recognized"]["cutoff"],
            "currency": cases["recognized"]["currency"],
            "missing": "other_estimate",
        }
    else:
        raise AssertionError("Backend produced a forecast with missing evidence")

    print(json.dumps({"fixture_version": 1, "backend_revision": BACKEND_REVISION, "cases": cases}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    args = parser.parse_args()
    sources = verified_blobs(args.owner_root, BACKEND_REVISION, BACKEND_FILES)
    with tempfile.TemporaryDirectory(prefix="sdk-job-forecast-") as directory:
        for path, data in sources.items():
            (Path(directory) / Path(path).name).write_bytes(data)
        # -I ignores caller PYTHONPATH. Import only the verified copies in the temp directory.
        export = (
            "import sys; sys.path[:0] = sys.argv[1:]; "
            "from job_forecast_fixture import export_fixture; export_fixture()"
        )
        subprocess.run(
            [sys.executable, "-IB", "-c", export, directory, str(Path(__file__).resolve().parent)],
            check=True,
            timeout=10,
        )


if __name__ == "__main__":
    main()
