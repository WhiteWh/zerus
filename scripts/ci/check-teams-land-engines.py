#!/usr/bin/env python3
"""Prove that a real predecessor refuses the opt-in Land contract.

Use a private target directory and no installed CLI, credentials, native agent,
Git ref mutation or live state. The candidate owns a real private team until
both engines have completed; only the predecessor receives the test driver.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
PREVIOUS = "21987132fedfa67864f80e98a6372c5b27ed10bf"
CANDIDATE_TEST = "teams::ops::tests::land::land_two_engines_candidate_keeps_the_versioned_stage_until_old_refusal"
PREVIOUS_TEST = "teams::ops::tests::land_previous::old_engine_refuses_the_new_land_contract_before_a_plain_verdict"


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def image(source, target, label, evidence, env):
    command = ["cargo", "+1.100.1", "test", "--offline", "--locked", "-j2", "--bin", "hgs", "--no-run", "--message-format=json", "--target-dir", str(target)]
    result = subprocess.run(command, cwd=source, env=env, capture_output=True, text=True, timeout=1200)
    (evidence / f"{label}-build.jsonl").write_text(result.stdout)
    (evidence / f"{label}-build.stderr").write_text(result.stderr)
    result.check_returncode()
    rows = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    binaries = [Path(row["executable"]) for row in rows if row.get("reason") == "compiler-artifact" and row.get("executable") and row.get("profile", {}).get("test") and row["target"]["name"] == "hgs"]
    assert len(binaries) == 1, binaries
    return binaries[0]


def exercise(candidate, previous, evidence, env):
    for binary, selector in [(candidate, CANDIDATE_TEST), (previous, PREVIOUS_TEST)]:
        inventory = subprocess.check_output([str(binary), "--list"], text=True, env=env, timeout=15)
        assert selector + ": test" in inventory, (binary, selector)
    proof = {"previous_source": PREVIOUS, "candidate_binary": str(candidate), "candidate_sha256": digest(candidate), "candidate_new_test": CANDIDATE_TEST, "previous_binary": str(previous), "previous_sha256": digest(previous), "previous_test": PREVIOUS_TEST}
    assert candidate != previous and proof["candidate_sha256"] != proof["previous_sha256"]
    with tempfile.TemporaryDirectory(prefix="land-engines-") as name:
        scope = Path(name)
        private = dict(env, HOME=name, TMPDIR=name, ZERUS_TEAMS_LAND_PROBE=name)
        with (evidence / "candidate.log").open("w") as log:
            child = subprocess.Popen([str(candidate), "--ignored", "--exact", CANDIDATE_TEST, "--test-threads=1", "--nocapture"], stdin=subprocess.PIPE, stdout=log, stderr=subprocess.STDOUT, env=private)
            try:
                deadline = time.monotonic() + 30
                while not (scope / "ready.json").exists():
                    if child.poll() is not None:
                        raise RuntimeError("candidate exited before publishing its private fixture")
                    if time.monotonic() >= deadline:
                        raise TimeoutError("candidate fixture did not become ready")
                    time.sleep(0.02)
                with (evidence / "previous.log").open("w") as output:
                    result = subprocess.run([str(previous), "--ignored", "--exact", PREVIOUS_TEST, "--test-threads=1", "--nocapture"], env=private, stdout=output, stderr=subprocess.STDOUT, timeout=30)
                result.check_returncode()
                proof["refusal"] = json.loads((scope / "old-refusal.json").read_text())
                child.stdin.write(b"release\n")
                child.stdin.close()
                assert child.wait(timeout=15) == 0
            finally:
                if child.poll() is None:
                    child.stdin.close()
                    child.terminate()
                    child.wait(timeout=10)
    (evidence / "engine-images.json").write_text(json.dumps(proof, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    args = parser.parse_args()
    target, evidence = args.target_dir.resolve(), args.evidence.resolve()
    assert target != ROOT and not ROOT.is_relative_to(target), "target cannot contain the source checkout"
    target.mkdir(parents=True, exist_ok=True)
    evidence.mkdir(parents=True, exist_ok=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("HGS_") and key not in ["TMUX", "TMUX_PANE", "ZERUS_TEAMS_LAND_PROBE"]}
    with tempfile.TemporaryDirectory(prefix="land-previous-") as temporary:
        # Extract a new pinned source every time. Never trust a cached source
        # tree, or use the candidate's Cargo output path for its predecessor.
        previous_source = Path(temporary)
        archive = subprocess.run(["git", "archive", PREVIOUS], cwd=ROOT, capture_output=True, check=True)
        import io
        with tarfile.open(fileobj=io.BytesIO(archive.stdout), mode="r:") as entries:
            entries.extractall(previous_source, filter="data")
        driver = ROOT / "tests/fixtures/teams/land_previous.rs"
        (previous_source / "src/teams/ops/tests/land_previous.rs").write_bytes(driver.read_bytes())
        module = previous_source / "src/teams/ops/tests/mod.rs"
        module.write_text(module.read_text() + "\nmod land_previous;\n")
        previous = image(previous_source, target / "previous-target", "previous", evidence, env)
        candidate = image(ROOT, target / "candidate-target", "candidate", evidence, env)
        exercise(candidate, previous, evidence, env)
    print("Actual predecessor refused land_v1 reads and plain Verdict without writes; current engine retained its original plan and refs.")


if __name__ == "__main__":
    main()
