"""Capture synthetic exchanges from the running, loopback Master Data #521 owner."""

import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import sys
from urllib.parse import urlencode

OWNER = "19d2ab059294a1abd67e6c1fa65ac80789ad0237"


def run_rust_example(combined, request, reader):
    """Send exactly the Rust example's serialized requests to the live owner."""
    first = combined[0]
    segments = first["path"].split("/")
    criterion, = first["request"]["criteria"]
    command = [
        "cargo", "run", "--quiet", "--locked", "-p", "erp4us-article-catalog",
        "--example", "classified_search", "--", segments[4], segments[6],
        first["request"]["query"], criterion["attribute_id"], criterion["value"],
    ]
    with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE, text=True) as consumer:
        try:
            for expected in combined:
                ready, _, _ = select.select([consumer.stdout], [], [], 60)
                assert ready, "Rust consumer did not produce its next request"
                outgoing = json.loads(consumer.stdout.readline())
                assert outgoing == {key: expected[key] for key in ("path", "request")}
                status, _, body = request(
                    outgoing["path"], json.dumps(outgoing["request"]).encode(), bearer=reader,
                )
                assert status == 200 and body == expected["response"]
                consumer.stdin.write(json.dumps(body) + "\n")
                consumer.stdin.flush()
            remaining, displayed = consumer.communicate(timeout=10)
            assert consumer.returncode == 0 and not remaining
            assert displayed.count("Results may be incomplete") == len(combined)
            assert all(row["sku"] in displayed for page in combined for row in page["response"]["items"])
        finally:
            if consumer.poll() is None:
                consumer.kill()
    print("Rust classified search paged live and displayed truncation on both pages")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("owner_root", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--fixture-identity-dir", type=Path, required=True)
    parser.add_argument("--rust-example", action="store_true", help="run the Rust consumer from the SDK checkout")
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
    if args.rust_example:
        run_rust_example(combined, request, reader)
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
