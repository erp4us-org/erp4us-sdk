"""Rehearse the current query owners on the SDK's disposable Compose replica set."""

import argparse
from hashlib import sha256
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from warehouse_workflow import replica_set

OWNER = "caeac7e205d9995e9ab44654e4de652f9b8eba4c"
LOCK_SHA256 = "947cb1521d7618b9807f2c3417c45126d0fe8abd3499dc71fd1634637cafd4b8"


def master_data_and_manufacturing(root, target, mongo):
    sys.path.insert(0, str(root / "tests/integration"))
    import article_attributes as article
    import article_pim
    import bom_structure as bom

    article_pim.BINARY = target / "debug/master-data"
    bom.BINARY = target / "debug/manufacturing"
    with TemporaryDirectory() as directory:
        identity = article.identity
        identity.DIRECTORY = Path(directory) / "identity"
        identity.KEY = identity.DIRECTORY / "issuer-test.key"
        identity.initialize()
        with article.master_data(mongo["master_data"], directory) as port:
            master_data = article.Client(port)
            classes, screws, _, _ = article.define_customer_model(master_data)
            for index in range(3):
                row = article.register(master_data, f"FIXTURE-SCREW-{index}", f"Fixture screw {index}")
                article.assign(master_data, row, classes["screws"], article.screw_values(index, screws))
            summary = article.facets(master_data, classes["screws"])
            weight = article.by_name(summary)["Weight"]
            assert (summary["articles"], weight["unit"], weight["min"], weight["max"],
                    weight["recorded"], weight["unknown"]) == (3, "G", "0.5", "2.5", 2, 1)
            narrowed = article.facets(master_data, classes["screws"], [{
                "attribute_id": screws["material"], "type": "enum", "value": article.MATERIALS[1],
            }])
            assert narrowed["articles"] == 1
            article.facets(master_data, classes["screws"], subject=article.ARTICLES_ONLY, expected=403)
            for scope in [(article.TENANT, article.COMPANY_B), (identity.OTHER_TENANT, article.COMPANY_A)]:
                article.facets(master_data, classes["screws"], scope=scope, expected=404)
            print("Pinned Master Data: exact facets, unknown and scoped denials passed", flush=True)

            with bom.manufacturing(mongo["manufacturing"], port, directory) as manufacturing:
                call = bom.Client(manufacturing)
                bom.machine_structures(call, master_data)
                bom.explosion_checks(call)
                bom.where_used_checks(call)
                bom.access_checks(call)
            print("Pinned Manufacturing: exact explosion, revision-aware where-used, paging and scoped denials passed", flush=True)


def procurement(binary, mongo):
    test = "query::purchase_directory_tests::mongo_numbers_and_lists_issued_orders_over_http"
    output = subprocess.run(
        [binary, test, "--exact", "--ignored"], check=True, capture_output=True, text=True, timeout=120,
        env={**os.environ, "PROCUREMENT_LIFECYCLE_TEST_MONGO_URI":
             mongo.replace("/?", "/procurement?", 1)},
    )
    assert "1 passed; 0 failed" in output.stdout, "the owner directory fixture must execute"
    print("Pinned Procurement: issuance replay, legacy and numbered directory, scope and receipt-source checks passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--owner-root", type=Path, required=True)
    parser.add_argument("--owner-target", type=Path, required=True)
    parser.add_argument("--procurement-test", type=Path, required=True)
    args = parser.parse_args()
    root = args.owner_root.resolve()
    target = args.owner_target.resolve()
    if (subprocess.check_output(["git", "-C", root, "rev-parse", "HEAD"], text=True).strip() != OWNER
            or subprocess.run(["git", "-C", root, "diff", "--quiet", "HEAD"], check=False).returncode
            or sha256((root / "Cargo.lock").read_bytes()).hexdigest() != LOCK_SHA256):
        parser.error(f"the pinned owner checkout and lock must be unchanged at {OWNER}")
    with replica_set(extra_owners=("manufacturing", "procurement")) as (_, mongo, _):
        master_data_and_manufacturing(root, target, mongo)
        procurement(args.procurement_test.resolve(), mongo["procurement"])


if __name__ == "__main__":
    main()
