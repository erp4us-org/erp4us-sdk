"""Capture synthetic exchanges from the running, loopback Master Data #521 owner."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
from urllib.parse import urlencode

OWNER = "19d2ab059294a1abd67e6c1fa65ac80789ad0237"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner_root", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--fixture-identity-dir", type=Path, required=True)
    args = parser.parse_args()
    root = args.owner_root.resolve()
    head = subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip()
    if head != OWNER:
        parser.error(f"the owner checkout must be at {OWNER}")
    fixture_diff = subprocess.run(
        ["git", "-C", root, "diff", "--quiet", "HEAD", "--", "tests/integration"],
        check=False,
    )
    if fixture_diff.returncode:
        parser.error("the pinned owner integration fixtures must be unchanged")

    # The pinned stock smoke transport only talks to loopback. Supply an empty
    # env file so it cannot load checkout or operator configuration.
    os.environ["ERP4US_TEST_ENV_FILE"] = os.devnull
    os.environ["ERP4US_PORT"] = str(args.port)
    os.environ["ERP4US_TEST_IDENTITY_DIR"] = str(args.fixture_identity_dir.resolve())
    sys.path.insert(0, str(root / "tests/integration"))
    from classified_article_search import exercise
    from article_classification import CATALOG_READER
    from identity_fixture import ORGANIZATION, TENANT, token
    from smoke import request, wait_until_ready

    wait_until_ready()
    recorded = []

    def capture(target, data=None, **options):
        classified = target.endswith("/articles:search") and target.startswith("/v1/classification/")
        # Use the SDK's omitted first-page cursor. Leave the owner's padded
        # request-size probes untouched.
        if classified and data and not data.endswith(b" "):
            payload = json.loads(data)
            if payload.get("after", True) is None:
                del payload["after"]
            payload.setdefault("sort", "relevance")
            data = json.dumps(payload).encode()
        status, headers, body = request(target, data, **options)
        if status == 200 and target.endswith("/articles:search") and not data.endswith(b" "):
            recorded.append({"path": target, "request": json.loads(data), "response": body})
        return status, headers, body

    exercise(capture)
    classified = [exchange for exchange in recorded if "/classification/" in exchange["path"]]
    named = next(exchange for exchange in classified
                 if exchange["request"]["sort"] == "name" and exchange["request"]["query"] == "bol")
    class_path = named["path"].removesuffix(":search")
    reader = token(subject=CATALOG_READER)

    def pages(path, query, *, name_order=False):
        result = []
        for _ in range(5):
            status, _, body = request(f"{path}?{urlencode(query)}", bearer=reader)
            assert status == 200, status
            result.append({"path": path, "request": query.copy(), "response": body})
            if not body.get("next_after"):
                return result
            query["after"] = body["next_after"]
            if name_order:
                query["after_name"] = body["items"][-1]["name"]
        raise AssertionError("owner did not finish paging")

    browse = pages("/v1/articles", {
        "sort": "name", "limit": 5, "name": named["response"]["items"][0]["name"],
    }, name_order=True)
    facets = pages(class_path, {
        "criteria": json.dumps(named["request"]["criteria"], separators=(",", ":")), "limit": 2,
    })
    combined = [exchange for exchange in classified
                if exchange["response"]["truncated"] and exchange["request"]["sort"] == "name"]
    empty = [exchange for exchange in classified if exchange["request"]["query"] == "hydraulic pump"]
    assert len(browse) == len(facets) == len(combined) == 2
    assert [exchange["response"]["truncated"] for exchange in empty] == [False, True]
    args.output.write_text(json.dumps({
        "owner_revision": OWNER,
        "scope": {"X-Erp4us-Tenant": TENANT, "X-Erp4us-Organization": ORGANIZATION},
        "browse": browse,
        "classified_browse": facets,
        "classified_search": combined,
        "classified_empty": empty,
        "search": next(exchange for exchange in recorded if exchange["path"] == "/v1/articles:search"),
    }, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
