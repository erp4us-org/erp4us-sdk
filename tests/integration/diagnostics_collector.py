"""Drive the pinned Platform collector projection with synthetic Engine replies."""

from argparse import Namespace
from hashlib import sha256
from importlib.util import module_from_spec, spec_from_file_location
from time import time_ns
from unittest.mock import patch

from consumer import require

COLLECTOR_REVISION = "61e6cb544c684e6495cf882ace62f1bdb948a0ac"  # Platform #244
COLLECTOR_SHA256 = "a2176581fd9f3c09a0f19a8bbf7991020cf43c0a09e075a11bc0018a2235f3d4"
CORRELATION = "4e80d550-66c3-46cf-a3af-befa04b7dc40"
POLICY = {
    "worker-process": {"job_ready": {"severity": "info", "correlation": True}},
    "stopped": {"job_ready": {"severity": "info", "correlation": False}},
}


class CollectorFixture:
    def __init__(self, path, project):
        require(sha256(path.read_bytes()).hexdigest() == COLLECTOR_SHA256,
                f"Expected the exact Platform collector at {COLLECTOR_REVISION}")
        spec = spec_from_file_location("pinned_collector", path)
        self.collector = module_from_spec(spec)
        spec.loader.exec_module(self.collector)
        self.args = Namespace(project=project, writable_layer_size=True, erpctl_root=None)
        self.services = ("worker-process", "stopped", "outside-catalog")
        self.feeds = self.collector.EventFeeds(self.services, POLICY)
        self.stamp = None

    def sample(self, *, replacement=False, expired=False):
        collector = self.collector
        wall_time = time_ns() // 1_000_000
        self.stamp = wall_time - 8_000 if self.stamp is None else self.stamp + 1_000
        now = wall_time - 35_000 if expired else self.stamp
        running = ("c" if replacement else "a") * 64
        exited = "b" * 64
        started = collector.wire_time(now - 60_000)

        def docker(args, _byte_limit, **_):
            if args[0] == "ps":
                # The actual Compose service name differs from the Diagnostics ID.
                return b"\n".join(collector.encode(row) for row in [
                    [running, self.args.project, "worker-process", "False", "1"],
                    [exited, self.args.project, "worker-process", "False", "2"],
                    ["d" * 64, "foreign-project", "worker-process", "False", "3"],
                ])
            if args[0] == "logs":
                stamp = collector.wire_time(now - 500 if args[1] == running else now - 499)
                return (f"{stamp} erp4us-diagnostic-v2 job_ready {CORRELATION}\n"
                        f"{stamp} private_canary\n").encode("ascii")
            identifier = args[-1]
            state = "running" if identifier == running else "exited"
            if "--size" in args:
                return b"4096\n"
            if args[-2] == collector.INSPECT_FORMAT:
                return (f'{state}\t{started}\t0\t"example.invalid/worker:9.9.9"\t'
                        f'sha256:{"e" * 64}\tv\n').encode("ascii")
            assert args[:2] == ["container", "inspect"], "Unexpected collector query"
            return f"{state}\t{started}\n".encode("ascii")

        def metrics(identifier, _deadline):
            assert identifier == running
            return (now, now - 1_000, collector.measure("available", 0.0),
                    collector.measure("available", 1024), collector.measure("available", 8192))

        with patch.multiple(collector, now_ms=lambda: now, docker=docker, resource_metrics=metrics):
            artifact = collector.configured_sample(self.args, self.services, self.feeds)
        assert b"private_canary" not in collector.encode(artifact)
        return artifact

    def publish(self, directory, artifact):
        name = "observation-v2.json"
        self.collector.publish_artifact(directory, name, "observation-v2.next", self.collector.encode(artifact))
        return directory / name
