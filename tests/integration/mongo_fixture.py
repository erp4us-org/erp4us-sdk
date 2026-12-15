"""Disposable single-node MongoDB replica set with one scoped user per owner database."""

from contextlib import contextmanager
import os
from pathlib import Path
import re
import secrets
import subprocess
from time import monotonic, sleep

COMPOSE = ["docker", "compose", "-f", str(Path(__file__).with_name("compose.mongo.yaml").resolve())]
SHELL_URI = "mongodb://127.0.0.1/?directConnection=true&serverSelectionTimeoutMS=1000"


@contextmanager
def replica_set(owners):
    if not os.getenv("COMPOSE_PROJECT_NAME"):
        raise RuntimeError("Set COMPOSE_PROJECT_NAME for the disposable Mongo fixture")
    shell = COMPOSE + ["exec", "-T", "mongo", "mongosh", "--quiet", "--nodb", "--file", "/dev/stdin"]

    def mongo(script):
        run = subprocess.run(shell, input=script, text=True, capture_output=True, timeout=30)
        if run.returncode:
            raise RuntimeError("Mongo fixture command failed")
        return run.stdout.strip()

    try:
        subprocess.run(COMPOSE + ["up", "-d"], check=True, timeout=120)
        deadline = monotonic() + 40
        while True:
            probe = subprocess.run(
                COMPOSE + ["exec", "-T", "mongo", "mongosh", "--quiet", SHELL_URI, "--eval",
                           "quit(db.adminCommand({ping:1}).ok === 1 ? 0 : 1)"],
                capture_output=True, timeout=10,
            )
            if probe.returncode == 0:
                break
            if monotonic() >= deadline:
                raise RuntimeError("Mongo fixture did not start")
            sleep(0.25)
        address = subprocess.check_output(COMPOSE + ["port", "mongo", "27017"], text=True, timeout=10).strip()
        assert re.fullmatch(r"127\.0\.0\.1:[0-9]+", address), "fixture must be published on loopback"
        bootstrap = secrets.token_hex(32)
        passwords = {owner: secrets.token_hex(32) for owner in owners}
        users = "\n".join(
            f'admin.createUser({{user:"fixture-{owner}",pwd:"{password}",'
            f'roles:[{{role:"readWrite",db:"{owner}"}}]}});'
            for owner, password in passwords.items()
        )
        mongo(f'''
            const admin = new Mongo("{SHELL_URI}").getDB("admin");
            if (!admin.runCommand({{replSetInitiate:{{_id:"fixture",members:[{{_id:0,host:"localhost:27017"}}]}}}}).ok)
                throw Error("replica set initialization failed");
            const deadline = Date.now() + 20000;
            while (!admin.runCommand({{hello:1}}).isWritablePrimary) {{
                if (Date.now() > deadline) throw Error("no primary");
                sleep(100);
            }}
            admin.createUser({{user:"bootstrap",pwd:"{bootstrap}",roles:["root"]}});
            admin.auth("bootstrap","{bootstrap}");
            {users}
        ''')
        yield {
            owner: (f"mongodb://fixture-{owner}:{password}@{address}/"
                    "?authSource=admin&directConnection=true&serverSelectionTimeoutMS=5000")
            for owner, password in passwords.items()
        }
    finally:
        subprocess.run(COMPOSE + ["down", "--volumes"], check=True, timeout=60)
