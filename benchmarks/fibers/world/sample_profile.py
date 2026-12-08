#!/usr/bin/env python3
"""Native macOS stack samples of diagnostic workers, separate from gate timing."""
import argparse
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import time

from profile import TEST as HANDLE_TEST
from run import TEST as WORLD_TEST, digest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--mode", choices=("classes_direct", "classes_coroutine", "full", "metadata", "direct"), required=True)
    parser.add_argument("--directory", type=Path, required=True)
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("native sampling requires macOS")
    args.directory.mkdir(parents=True, exist_ok=False)
    worker = args.worker.resolve()
    env = dict(os.environ)
    if args.mode.startswith("classes_"):
        env.update(SCRIPTA_WORLD_MODE=args.mode.removeprefix("classes_"),
                   SCRIPTA_WORLD_CASE="classes", SCRIPTA_WORLD_PROFILE_SECONDS="10")
        test, ready = WORLD_TEST, "WORLD_PROFILE_READY"
    else:
        env.update(SCRIPTA_HANDLE_PHASE=args.mode, SCRIPTA_HANDLE_SECONDS="10")
        test, ready = HANDLE_TEST, "HANDLE_PROFILE_READY"
    command = [str(worker), test, "--exact", "--ignored", "--nocapture"]
    raw = (args.directory / "sample.txt").resolve()
    report = {"worker": {"path": str(worker), "sha256": digest(worker)},
              "mode": args.mode, "driver_sha256": digest(Path(__file__)),
              "scope": "3-second native stack sample during diagnostic hold; not acceptance timing",
              "status": "running", "command": command}
    try:
        with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
            try:
                deadline = time.monotonic() + 45
                notices = []
                while True:
                    remaining = deadline - time.monotonic()
                    if remaining <= 0 or not select.select([child.stderr], [], [], remaining)[0]:
                        raise RuntimeError("worker readiness timed out")
                    line = child.stderr.readline().decode(errors="replace").strip()
                    if line == ready:
                        break
                    notices.append(line)
                    if not line and child.poll() is not None:
                        raise RuntimeError(f"worker exited before readiness: {notices}")
                sample_command = ["/usr/bin/sample", str(child.pid), "3", "1", "-mayDie", "-file", str(raw)]
                sampled = subprocess.run(sample_command, capture_output=True, text=True, timeout=45)
                report.update(sample_command=sample_command, sample_exit=sampled.returncode,
                              sample_stdout=sampled.stdout, sample_stderr=sampled.stderr)
                if sampled.returncode:
                    raise RuntimeError("native sample failed; see sample_stderr")
                stdout, stderr = child.communicate(timeout=30)
                (args.directory / "worker.stdout").write_bytes(stdout)
                (args.directory / "worker.stderr").write_bytes(stderr)
                if child.returncode:
                    raise RuntimeError("sampled worker failed")
                if not raw.is_file() or raw.stat().st_size == 0:
                    raise RuntimeError("empty native sample")
                report.update(status="complete", raw_sha256=digest(raw), worker_exit=child.returncode)
            finally:
                if child.poll() is None:
                    child.kill()
                    child.communicate()
    except Exception as error:
        report.update(status="failed", error=str(error))
        raise
    finally:
        (args.directory / "manifest.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
