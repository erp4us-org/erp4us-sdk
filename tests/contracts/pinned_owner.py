"""Read and verify reviewed owner blobs from a local Git object database."""

import hashlib
import subprocess


def verified_blobs(repository, revision, sha256_by_path):
    blobs = {}
    for path, digest in sha256_by_path.items():
        raw = subprocess.check_output(
            ["git", "--no-lazy-fetch", "-C", repository, "show", f"{revision}:{path}"],
            timeout=10,
        )
        if hashlib.sha256(raw).hexdigest() != digest:
            raise ValueError(f"Owner blob byte drift: {path}")
        blobs[path] = raw
    return blobs
