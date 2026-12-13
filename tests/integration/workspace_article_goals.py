"""Rehearse the SDK client against the pinned Registry and Master Data owners."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import time

from warehouse_workflow import replica_set


SDK = Path(__file__).resolve().parents[2]
OWNER = "59cc4c09d69b53f4babec2e715a2dd894c76a341"
OWNER_LOCK = "2eb3e830f2677f37249bcc224010f1361111c71067def25c271bc764c9c2dd5d"
GOAL = "/v1/workspace/goals"
GEAR = "Synthetic Gear"
BELT = "Synthetic Belt"


def exercise(backend, target, scratch):
    sys.path.insert(0, str(backend / "tests/integration"))
    os.environ["CARGO_TARGET_DIR"] = str(target)
    from observer_registry import call, identity, master_data, registry, setup

    def sdk(port, text, *, mode="preview", subject="synthetic-writer",
            tenant=identity.TENANT, organization=identity.ORGANIZATION, authorized=True):
        authorization = f"Bearer {identity.token(subject=subject)}" if authorized else "Bearer invalid-fixture"
        request = {
            "address": f"127.0.0.1:{port}", "mode": mode, "text": text,
            "authorization": authorization,
            "scope": {"tenant_id": tenant, "organization_id": organization},
        }
        result = subprocess.check_output(
            [target / "debug/examples/workspace_article_probe"],
            input=json.dumps(request), text=True, timeout=20,
        )
        return json.loads(result)

    with replica_set(extra_owners=("registry",)) as (_, uris, _), socket.socket() as sentinel:
        sentinel.bind(("127.0.0.1", 0))
        sentinel.listen()
        sentinel.setblocking(False)
        settings = setup(scratch, uris["registry"])
        # Forward fixture settings only; ambient owner config can enable unrelated connectors.
        env = {key: settings[key] for key in (
            "ERP4US_IDENTITY_POLICY", "ERP4US_ISSUER_JWKS", "ERP4US_OBSERVER_APPROVAL",
            "ERP4US_REGISTRY_PORT", "ERP4US_REGISTRY_MONGO_URI",
        )}
        policy_path = Path(env["ERP4US_IDENTITY_POLICY"])
        policy = json.loads(policy_path.read_bytes())
        for grant in policy["principals"]["synthetic-writer"]["grants"]:
            grant["permissions"] += ["master-data.article.read", "master-data.article.rename"]
        policy["principals"]["synthetic-reader"]["grants"] = [
            identity.grant(identity.TENANT, identity.ORGANIZATION, "read"),
        ]
        policy_path.write_text(json.dumps(policy))
        workspace_file = scratch / "workspace.json"
        env["ERP4US_WORKSPACE_INTENT_CONFIG"] = str(workspace_file)

        with master_data(env, uris["master_data"]) as article_port:
            address = f"127.0.0.1:{article_port}"
            workspace_file.write_text(json.dumps({
                "master_data": address, "inventory": f"127.0.0.1:{sentinel.getsockname()[1]}",
            }))

            def register(sku, name, **scope):
                return call(article_port, (201,), "/v1/articles:register",
                            body={"sku": sku, "name": name}, **scope)[1]

            gear = register("SDK-GEAR", GEAR)
            belt = register("SDK-BELT", BELT)
            hidden = register("OTHER-GEAR", GEAR, organization=identity.OTHER_ORGANIZATION)

            def summary(article):
                return {key: article[key] for key in ("id", "sku", "name", "revision")}

            def classical(port, text, expected):
                raw = call(port, (200,), GOAL, body={"text": text, "mode": "article_search_v1"})[1]
                assert raw == expected
                assert sdk(port, text, mode="search") == {"status": 200, "body": raw}
                return raw

            gear_search = {
                "kind": "answer", "source": "deterministic", "evidence": "/v1/articles:search",
                "data": {"matches": [summary(gear)], "truncated": False},
            }
            miss = {"kind": "no_match", "source": "deterministic", "evidence": "/v1/articles:search"}

            def expect_preview(port, text, classic, coverage, expected=(), **actor):
                before = int(time())
                reply = sdk(port, text, **actor)
                after = int(time())
                assert reply["status"] == 200 and reply["body"]["kind"] == "article_evidence"
                assert reply["body"]["classical"] == classic
                retrieval = reply["body"]["retrieval"]
                assert retrieval["coverage"] == coverage, retrieval
                assert len(retrieval["items"]) == len(expected)
                for item, (article, profile) in zip(retrieval["items"], expected, strict=True):
                    observed = item["observed_at_unix_seconds"]
                    assert isinstance(observed, int) and before <= observed <= after
                    assert item == {
                        "profile": profile, "article_id": article["id"], "revision": article["revision"],
                        "source": f"/v1/articles/{article['id']}", "observed_at_unix_seconds": observed,
                    }

            with registry(env) as (port, _):
                classical(port, GEAR, gear_search)
                classical(port, "Unrelated spindle", miss)
                expect_preview(port, GEAR, gear_search, "disabled")
                for selectors in (
                    {"subject": "synthetic-editor"},
                    {"subject": "synthetic-reader", "tenant": identity.OTHER_TENANT},
                    {"subject": "synthetic-reader", "organization": identity.OTHER_ORGANIZATION},
                ):
                    for mode in ("search", "preview"):
                        assert sdk(port, GEAR, mode=mode, **selectors) == {"status": 403}
                assert sdk(port, GEAR, authorized=False) == {"status": 401}

            path = scratch / "retrieval.json"
            runtime = env | {"ERP4US_ARTICLE_RETRIEVAL_FIXTURE": str(path)}
            fixture = {"tenant": identity.TENANT, "organization": identity.ORGANIZATION, "actor": identity.ACTOR}

            def row(query, article):
                return {"query": query, "reader": identity.ACTOR,
                        "candidate": {"article_id": article["id"], "revision": article["revision"]}}

            ready = {"state": "ready", "rows": [row(GEAR, gear), row(GEAR, hidden), row(BELT, belt)]}
            other = {"state": "ready", "rows": [row(GEAR, gear), row(GEAR, belt)]}
            down = {"state": "unavailable"}
            path.write_text(json.dumps(fixture | {"catalog": ready, "service_parts": other}))
            with registry(runtime) as (port, _):
                expect_preview(port, GEAR, gear_search, "complete", [(gear, "catalog"), (belt, "service_parts")])
                expect_preview(port, GEAR, gear_search, "disabled", subject="synthetic-reader")
                expect_preview(port, "Unrelated spindle", miss, "complete")
                # The actual Master Data record advances; the pinned candidate does not.
                _, current = call(article_port, (200,), f"/v1/articles/{belt['id']}/rename",
                                  body={"expectedRevision": belt["revision"], "name": "Belt revised"})
                assert current["id"] == belt["id"] and current["revision"] == belt["revision"] + 1
                expect_preview(port, GEAR, gear_search, "incomplete", [(gear, "catalog")])

            path.write_text(json.dumps(fixture | {"catalog": ready, "service_parts": down}))
            with registry(runtime) as (port, _):
                expect_preview(port, GEAR, gear_search, "incomplete", [(gear, "catalog")])
            path.write_text(json.dumps(fixture | {"catalog": down, "service_parts": down}))
            with registry(runtime) as (port, _):
                expect_preview(port, GEAR, gear_search, "unavailable")

        try:
            connection, _ = sentinel.accept()
        except BlockingIOError:
            pass
        else:
            connection.close()
            raise AssertionError("an Article goal reached the unrelated Inventory endpoint")


def run(backend):
    def git(*args):
        return subprocess.check_output(["git", "-C", backend, *args], text=True, timeout=10).strip()

    if git("rev-parse", "HEAD") != OWNER or git("status", "--porcelain"):
        raise ValueError(f"Need a clean Backend checkout at {OWNER}")
    sdk_lock = (SDK / "Cargo.lock").read_bytes()

    def verify_locks():
        assert sha256((backend / "Cargo.lock").read_bytes()).hexdigest() == OWNER_LOCK
        assert (SDK / "Cargo.lock").read_bytes() == sdk_lock

    verify_locks()
    with TemporaryDirectory(prefix="workspace-article-goals-") as directory:
        scratch = Path(directory)
        target = Path(os.environ.get("CARGO_TARGET_DIR", scratch / "target")).resolve()
        env = os.environ | {"CARGO_TARGET_DIR": str(target)}
        try:
            for root, packages in (
                (SDK, ["-p", "erp4us-article-catalog", "--features", "hyper-transport",
                       "--example", "workspace_article_probe"]),
                (backend, ["-p", "registry", "-p", "master-data"]),
            ):
                subprocess.run(["cargo", "build", "--locked", *packages], cwd=root,
                               env=env, check=True, timeout=1500)
            exercise(backend, target, scratch)
        finally:
            verify_locks()
    print("Registry Article goals: preserved scoped search, exact evidence, denials, stale and partial retrieval.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run the Workspace Article probe with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backend", type=Path, help=f"clean Backend checkout at {OWNER}")
    run(parser.parse_args().backend.resolve())
