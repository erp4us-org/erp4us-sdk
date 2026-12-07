"""Read scoped NovaMotion owner evidence through the exact-pin Registry rehearsal."""

import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

from jsonschema import Draft202012Validator
from referencing import Registry, Resource

SDK = Path(__file__).resolve().parents[2]
BACKEND = Path.cwd()
sys.path.insert(0, str(BACKEND / "tests/integration"))
from fixture_mongo import fixture_replica_databases
from observer_registry import TARGET, call, identity, master_data, registry, setup
from workspace_intent import ENGLISH, FAILURE, GOAL, HEALTH, TLS_HOST, TLS_TOKEN, fixture_tls, model_provider


def article_validator():
    base = "https://owner.invalid/"
    schemas = BACKEND / "contracts/schemas"
    resources = Registry().with_resources(
        (base + name, Resource.from_contents(json.loads((schemas / name).read_bytes())))
        for name in ("article-v1.json", "register-article-v1.json")
    )
    return Draft202012Validator(
        {"$ref": base + "article-v1.json"}, registry=resources,
        format_checker=Draft202012Validator.FORMAT_CHECKER,
    )


def prove_fallback(directory, env, owner_port, sku, expected_article):
    evidence = f"/v1/articles:find-by-sku?sku={sku}"
    exact = f"Find article with SKU {sku}"
    # Keep both configured sockets inside the fixture. The Article-only grant cannot dispatch stock reads.
    address = f"127.0.0.1:{owner_port}"
    config = {"master_data": address, "inventory": address}
    config_path = directory / "workspace.json"
    runtime = env | {"ERP4US_WORKSPACE_INTENT_CONFIG": str(config_path)}
    validator = article_validator()
    _, article = call(owner_port, (200,), evidence, subject="synthetic-reader")
    validator.validate(article)
    assert {key: article[key] for key in expected_article} == expected_article
    assert (article["tenant_id"], article["organization_id"]) == (identity.TENANT, identity.ORGANIZATION)

    def goal(port, text, **scope):
        return call(port, (200,), GOAL, body={"text": text, "allow_model": True},
                    subject="synthetic-reader", **scope)[1]

    deterministic = {"kind": "answer", "source": "deterministic", "evidence": evidence, "data": article}
    config_path.write_text(json.dumps(config))
    with registry(runtime) as (port, _):
        assert goal(port, ENGLISH) == {"kind": "clarification", "reason": "model_disabled"}
        assert goal(port, exact) == deterministic

    secret_file = directory / "fixture-token"
    secret_file.touch(mode=0o600)
    secret_file.write_text(TLS_TOKEN + "\n")
    tls = fixture_tls(directory)
    with model_provider(tls) as (model_port, seen, _):
        config["model"] = {
            "scope": {"tenant": identity.TENANT, "organization": identity.ORGANIZATION},
            "egress": "trusted_https",
            "calls_per_minute": 4,
            "routes": {"fast": "fixture"},
            "profiles": {"fixture": {"capability": "text", "openai": {
                "model": "synthetic-intent",
                "max_input_tokens": 1024,
                "endpoint": {
                    "origin": f"https://{TLS_HOST}:{model_port}",
                    "connect_ip": "127.0.0.1",
                    "ca_file": str(directory / "ca.der"),
                },
                "secret_file": str(secret_file),
            }}},
        }
        config_path.write_text(json.dumps(config))
        with registry(runtime, forbidden_log_text=(TLS_TOKEN, str(secret_file))) as (port, _):
            assert goal(port, ENGLISH) == deterministic | {"source": "model"}
            assert goal(port, FAILURE) == {"kind": "clarification", "reason": "model_unavailable"}
            # The consumer explicitly switches to the documented exact read after failure.
            assert goal(port, exact) == deterministic
            assert goal(port, exact, organization=identity.OTHER_ORGANIZATION) == {
                "kind": "no_match", "source": "deterministic", "evidence": evidence,
            }
            call(port, (403,), GOAL, body={"text": exact}, subject="synthetic-reader",
                 tenant=identity.OTHER_TENANT)
            health = call(port, (200,), HEALTH)[1]
            assert health["fast"] == "configured" and health["last_observation"] == "unavailable"
            assert health["embedding"] == "disabled"
        assert [question for question, _ in seen] == [ENGLISH, FAILURE]


def main():
    scenario = json.loads((BACKEND / "tests/integration/fixtures/novamotion/v1/scenario.json").read_bytes())
    catalog = json.loads((SDK / "contracts/examples/article-catalog.json").read_bytes())
    sku = scenario["product"]["sku"]
    expected_article = next(row for row in catalog["pages"]["first"]["body"]["items"] if row["sku"] == sku)
    with (
        fixture_replica_databases({"registry": "registry", "master_data": "master_data"}) as (uris, _, _),
        TemporaryDirectory(prefix="novamotion-workspace-") as scratch,
    ):
        directory = Path(scratch)
        env = setup(directory, uris["registry"])
        policy_path = Path(env["ERP4US_IDENTITY_POLICY"])
        policy = json.loads(policy_path.read_bytes())
        policy["principals"]["synthetic-reader"]["grants"] = [
            identity.grant(identity.TENANT, organization, "read")
            for organization in (identity.ORGANIZATION, identity.OTHER_ORGANIZATION)
        ]
        policy["principals"]["synthetic-writer"]["platform_permissions"] = ["platform.health.read"]
        policy_path.write_text(json.dumps(policy))
        subprocess.run(
            [TARGET / "debug" / "master-data", "seed-preview-catalog-v1"], check=True, timeout=30,
            env=env | {"MASTER_DATA_MONGODB_URI": uris["master_data"], "ERP4US_DISPOSABLE_CATALOG_SEED": "1"},
        )
        with master_data(env, uris["master_data"]) as port:
            prove_fallback(directory, env, port, sku, expected_article)
    print("NovaMotion Article evidence matches the SDK catalog with AI off, local HTTPS and manual fallback.")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run the NovaMotion consumer proof with assertions enabled")
    main()
