"""Verify the example Article observer bundle without fetching references."""

import argparse
from hashlib import sha256
import json
from pathlib import Path, PurePosixPath
import re

from jsonschema import Draft202012Validator, FormatChecker, SchemaError, ValidationError
from jsonschema_path import SchemaPath
from openapi_spec_validator import OpenAPIV31SpecValidator
from referencing import Registry
from referencing.exceptions import Unresolvable
from referencing.jsonschema import DRAFT202012

from verify_nats_bundle import unique_members

EXAMPLE = "examples/article-observer"
INDEX = f"{EXAMPLE}/bundle-v1.json"
MANIFEST = f"{EXAMPLE}/manifest.json"
OPENAPI = f"{EXAMPLE}/health.openapi.json"
MANIFEST_SCHEMA = f"{EXAMPLE}/service-manifest-v1.schema.json"
ARTICLE = "schemas/nats-article-registered-v1.json"
ENVELOPE = "schemas/nats-envelope-v1.json"
SAMPLE = "examples/nats/article-registered-v1.json"
BACKEND_REVISION = "54c17254677c7159e20c502fc682baeb0cc23194"
# Raw backend blob hashes at BACKEND_REVISION, independent of the bundle index.
BACKEND_HASHES = {
    MANIFEST_SCHEMA: "95c8049085101f7822dc8eca1b1b31e4110677410190d49428e511f75b186d97",
    ARTICLE: "ee89d81666c6288db759a1e4837d05449fea25d81ee6db37e9e064a13f978960",
    ENVELOPE: "ec56ac2f3e14bb92d4e36d38f46c8afd8ac7c43942a8bdda38c817634d25eeb3",
    SAMPLE: "c82e174cd7e8b6176e966082b81720eab53a2c14f2c31054521cf66e79434245",
}


def read_file(root, name):
    path = root / name
    if path.resolve() != path or not path.is_file():
        raise ValueError(f"Missing file or non-regular bundle path: {name}")
    return path.read_bytes()


def read_document(raw):
    document = json.loads(raw, object_pairs_hook=unique_members)
    if not isinstance(document, dict):
        raise ValueError("Bundle documents must be JSON objects")
    return document


def resolve_path(source, reference, allowed):
    """Resolve a plain relative path against its document, using inventory only."""
    parts = list(PurePosixPath(source).parent.parts)
    if reference:
        for segment in reference.split("/"):
            if not re.fullmatch(r"[a-zA-Z0-9._-]+", segment):
                raise ValueError(f"Non-local or ambiguous reference in {source}: {reference}")
            if segment == "..":
                if not parts:
                    raise ValueError(f"Reference escapes bundle root in {source}: {reference}")
                parts.pop()
            elif segment != ".":
                parts.append(segment)
        target = "/".join(parts)
    else:
        target = source
    if target not in allowed:
        raise ValueError(f"Reference target is not in the bundle: {target}")
    return target


def members(value):
    if isinstance(value, dict):
        for key, child in value.items():
            yield key, child
            yield from members(child)
    elif isinstance(value, list):
        for item in value:
            yield from members(item)


def article_validator(root, documents):
    schemas = (ARTICLE, ENVELOPE)
    registry = Registry().with_resources(
        ((root / name).as_uri(), DRAFT202012.create_resource(documents[name]))
        for name in schemas
    )
    for name in schemas:
        resolver = registry.resolver((root / name).as_uri())
        for key, reference in members(documents[name]):
            if key in {"$id", "$dynamicRef", "$recursiveRef"}:
                raise ValueError(f"Unsupported schema reference keyword in {name}: {key}")
            if key == "$ref":
                if not isinstance(reference, str) or not reference:
                    raise ValueError(f"Invalid $ref in {name}")
                path, _, fragment = reference.partition("#")
                resolve_path(name, path, schemas)
                if fragment and not fragment.startswith("/"):
                    raise ValueError(f"Expected a JSON Pointer fragment in {name}")
                try:
                    resolver.lookup(reference)
                except Unresolvable as error:
                    raise ValueError(f"Unresolved $ref in {name}: {reference}") from error
    return Draft202012Validator(
        {"$ref": (root / ARTICLE).as_uri()}, registry=registry, format_checker=FormatChecker()
    )


def load_verified_bundle(root, expected_digest=None):
    """Return the digest and the manifest from the very bytes verified."""
    root = root.resolve()
    raw_index = read_file(root, INDEX)
    digest = sha256(raw_index).hexdigest()
    if expected_digest is not None and digest != expected_digest:
        raise ValueError("Bundle digest does not match the reviewed digest")

    index = read_document(raw_index)
    if (
        index.get("bundleVersion") != "1"
        or index.get("backendRepository") != "erp4us-org/erp4us"
        or index.get("backendRevision") != BACKEND_REVISION
    ):
        raise ValueError("Unexpected observer bundle version or backend provenance")
    files = index.get("files")
    if not isinstance(files, dict) or files.keys() != {MANIFEST, OPENAPI, *BACKEND_HASHES}:
        raise ValueError("Unexpected observer bundle inventory")

    documents = {}
    for name, expected in files.items():
        raw = read_file(root, name)
        if sha256(raw).hexdigest() != expected:
            raise ValueError(f"SHA-256 mismatch: {name}")
        documents[name] = read_document(raw)

    # Check every wire-schema edge, including refs the positive sample might not use.
    article = article_validator(root, documents)
    for name, expected in BACKEND_HASHES.items():
        if files[name] != expected:
            raise ValueError(f"Backend byte parity mismatch: {name}")

    for name in (MANIFEST_SCHEMA, ARTICLE, ENVELOPE):
        Draft202012Validator.check_schema(documents[name])
    article.validate(documents[SAMPLE]["envelope"])

    manifest = documents[MANIFEST]
    Draft202012Validator(documents[MANIFEST_SCHEMA], format_checker=FormatChecker()).validate(
        manifest
    )
    openapi_target = resolve_path(MANIFEST, manifest["openapi"], files)
    contracts = [
        resolve_path(MANIFEST, entry["contract"], files)
        for entry in manifest.get("messaging", [])
    ]
    if openapi_target != OPENAPI or contracts != [ARTICLE] or manifest["entities"]:
        raise ValueError("Unexpected observer manifest targets")

    health = documents[OPENAPI]
    if any(key in {"$ref", "$dynamicRef", "operationRef"} for key, _ in members(health)):
        raise ValueError("The health OpenAPI must use inline definitions")
    OpenAPIV31SpecValidator(SchemaPath.from_dict(health, handlers={})).validate()
    live, ready = manifest["health"]["live"], manifest["health"]["ready"]
    expected_statuses = {live: {"200"}, ready: {"200", "503"}}
    paths = health.get("paths", {})
    if live == ready or paths.keys() != expected_statuses.keys():
        raise ValueError("Health OpenAPI paths must match the manifest")
    for path, statuses in expected_statuses.items():
        if paths[path].keys() != {"get"}:
            raise ValueError(f"Health path must expose only GET: {path}")
        responses = paths[path]["get"]["responses"]
        if responses.keys() != statuses or any("content" in entry for entry in responses.values()):
            raise ValueError(f"Unexpected health status codes or response bodies: {path}")
    return digest, manifest


def verify_bundle(root, expected_digest=None):
    digest, _ = load_verified_bundle(root, expected_digest)
    return digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parent)
    parser.add_argument("--expected-digest", help="reviewed SHA-256 of the raw bundle index")
    args = parser.parse_args()
    try:
        digest = verify_bundle(args.root, args.expected_digest)
    except (OSError, ValueError, SchemaError, ValidationError) as error:
        parser.exit(1, f"Observer bundle verification failed: {error}\n")
    print(f"Observer bundle verified: sha256:{digest}")


if __name__ == "__main__":
    main()
