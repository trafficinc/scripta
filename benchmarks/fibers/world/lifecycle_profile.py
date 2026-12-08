#!/usr/bin/env python3
"""Rotate ordinary-layout lifecycle components; diagnostic, never acceptance."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess

PHASES = ("noop", "owner", "validate", "owner_validate", "checkout", "output_check",
          "current", "inline_frame", "cache", "guard", "direct", "proof_invoke",
          "guarded_invoke", "metadata", "new_close", "full")


def validate(row, phase):
    if (row.get("protocol") != "native_lifecycle_profile_v1" or row.get("phase") != phase
            or row.get("iterations") != 8192 or row.get("runtime_bytes") != 896
            or row.get("transfers") != 0 or row.get("admitted") != 1
            or row.get("owned") != 0
            or row.get("borrowed") != (56 * 8192 if phase == "full" else 0)):
        raise ValueError("unexpected lifecycle profile protocol/state")
    observations = row.get("observations_ns")
    if (not isinstance(observations, list) or len(observations) != 51
            or any(type(n) is not int or n <= 0 for n in observations)):
        raise ValueError("expected all 51 positive retained observations")
    return statistics.median(observations) / 8192


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=9)
    args = parser.parse_args()
    if args.rounds < 3:
        parser.error("at least three rounds required")
    worker = args.worker.resolve()
    report = {"protocol": "native_lifecycle_report_v1", "decision": "DIAGNOSTIC_NO_GATE_PROMOTION",
              "worker": str(worker), "worker_sha256": hashlib.sha256(worker.read_bytes()).hexdigest(),
              "rounds": [], "complete": False}
    with args.output.open("x") as output:
        def save():
            output.seek(0)
            json.dump(report, output, indent=2)
            output.write("\n")
            output.truncate()
            output.flush()
        save()
        for index in range(args.rounds):
            order = list(PHASES[index % len(PHASES):] + PHASES[:index % len(PHASES)])
            if index % 2:
                order.reverse()
            round_result = {"index": index, "order": order, "rows": {}}
            report["rounds"].append(round_result)
            for phase in order:
                run = subprocess.run([str(worker), "lifecycle_profile", phase],
                                     capture_output=True, text=True, check=True, timeout=120)
                lines = run.stdout.splitlines()
                if len(lines) != 1 or not lines[0].startswith("NATIVE_WORLD_BENCH "):
                    raise ValueError("unexpected worker output")
                row = json.loads(lines[0].split(" ", 1)[1])
                median = validate(row, phase)
                round_result["rows"][phase] = {"row": row, "median_ns": median,
                                               "stderr": run.stderr}
                save()
            print("completed round", index + 1, flush=True)
        report["median_ns"] = {phase: statistics.median(
            r["rows"][phase]["median_ns"] for r in report["rounds"]) for phase in PHASES}
        report["complete"] = True
        if hashlib.sha256(worker.read_bytes()).hexdigest() != report["worker_sha256"]:
            raise ValueError("worker changed during measurement")
        save()
        print(json.dumps(report["median_ns"], indent=2))


if __name__ == "__main__":
    main()
