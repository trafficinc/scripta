#!/usr/bin/env python3
"""Native macOS attribution for public suspension or group setup/teardown."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def validate(row, case):
    if case == "setup":
        if row.get("protocol") != "public_suspend_group_profile_v1" or row.get("groups", 0) <= 0:
            raise ValueError("incomplete group lifecycle profile")
    else:
        if row.get("protocol") != "public_suspend_v1" or row.get("debug_assertions") is not False:
            raise ValueError("wrong profiling worker")
        if (row["width"], row["chunk"], row["cycles"], row["order"], row["registry"]) != (4, 0, 1000000 if case == "fiber" else 8000000, "rotate", 256):
            raise ValueError("wrong held workload")
        if len(row["rows"]) != 1 or row["rows"][0]["fiber"] != (case == "fiber"):
            raise ValueError("mixed profile modes")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--case", choices=("fiber", "direct", "setup"), required=True)
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("requires native macOS sampling")
    worker, output = args.worker.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    command = [str(worker), "suspend", "profile", args.case]
    report = {"protocol": "public_suspend_sample_v1", "complete": False, "case": args.case,
              "command": command, "worker_sha256": digest(worker), "driver_sha256": digest(Path(__file__)),
              "interpretation": "stack attribution only; counts and durations are not comparable performance timings"}
    try:
        with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as child:
            try:
                time.sleep(0.15)
                sample = ["/usr/bin/sample", str(child.pid), "3", "1", "-mayDie", "-file", str(output / "sample.txt")]
                sampled = subprocess.run(sample, capture_output=True, text=True, timeout=30)
                report.update(sample_command=sample, sample_exit=sampled.returncode, sample_stderr=sampled.stderr)
                if sampled.returncode or child.poll() is not None:
                    raise RuntimeError("sampling failed or worker exited before sampling finished")
                stdout, stderr = child.communicate(timeout=120)
                report.update(worker_stdout=stdout, worker_stderr=stderr, worker_exit=child.returncode)
                if child.returncode or stderr:
                    raise RuntimeError("profile worker failed")
                validate(json.loads(stdout), args.case)
                if digest(worker) != report["worker_sha256"]:
                    raise ValueError("worker changed during profiling")
                report.update(complete=True, sample_sha256=digest(output / "sample.txt"))
            finally:
                if child.poll() is None:
                    child.kill()
                    child.communicate()
    finally:
        (output / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
