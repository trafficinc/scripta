#!/usr/bin/env python3
"""Diagnostic handle components and classes controls; never replaces gate reports."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess

from run import digest, measure

PHASES = ("noop", "owner", "admission", "cache", "guard", "frame", "metadata",
          "direct", "proof_invoke", "guarded_invoke", "full")
TEST = "environment::handoff_probe::deferred_probe::select::persistent::handle_profile::measure"


def validate(row, phase):
    if (row.get("protocol") != "handle_profile_v1" or row.get("phase") != phase
            or row.get("iterations") != 8192 or row.get("transfers") != 0
            or row.get("admitted") != 1 or len(row.get("observations_ns", [])) != 51
            or any(type(n) is not int or n <= 0 for n in row["observations_ns"])):
        raise ValueError("invalid handle profile identity, accounting or observations")
    row["median_ns_per_operation"] = statistics.median(row["observations_ns"]) / row["iterations"]
    return row


def handle(worker, phase):
    env = dict(os.environ, SCRIPTA_HANDLE_PHASE=phase, SCRIPTA_HANDLE_SECONDS="0")
    result = subprocess.run([str(worker), TEST, "--exact", "--ignored", "--nocapture"],
                            env=env, check=True, capture_output=True, text=True, timeout=120)
    rows = [line.removeprefix("HANDLE_PROFILE ") for line in result.stdout.splitlines()
            if line.startswith("HANDLE_PROFILE ")]
    if len(rows) != 1:
        raise ValueError("missing or repeated handle profile marker")
    return validate(json.loads(rows[0]), phase)


def summarize_handles(rounds):
    medians = {phase: statistics.median(r["measurements"][phase]["median_ns_per_operation"]
                                      for r in rounds) for phase in PHASES}
    differences = {name: statistics.median(
        r["measurements"][a]["median_ns_per_operation"]
        - r["measurements"][b]["median_ns_per_operation"] for r in rounds)
        for name, a, b in (("full_minus_direct", "full", "direct"),
                          ("proof_invoke_minus_direct", "proof_invoke", "direct"),
                          ("guarded_invoke_minus_proof_invoke", "guarded_invoke", "proof_invoke"),
                          ("full_minus_guarded_invoke", "full", "guarded_invoke"))}
    return {"median_ns_per_operation": medians, "paired_difference_ns": differences}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("kind", choices=("handles", "classes"))
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--reference", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=9)
    args = parser.parse_args()
    if args.rounds < 5 or (args.kind == "classes" and args.reference is None):
        parser.error("use at least five rounds and a reference worker for classes")
    worker = args.worker.resolve()
    reference = args.reference.resolve() if args.reference else None
    report = {"schema": 1, "kind": args.kind, "utc": datetime.now(timezone.utc).isoformat(),
              "platform": platform.platform(), "machine": platform.machine(),
              "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
              "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
              "worker": {"path": str(worker), "sha256": digest(worker)},
              "reference": {"path": str(reference), "sha256": digest(reference)} if reference else None,
              "driver_sha256": digest(Path(__file__)), "rounds": [], "complete": False,
              "limits": ["diagnostic only; does not replace the retained acceptance gate",
                         "batched components are isolated estimates, not additive shares of full task time",
                         "metadata models completed status without executing the callable",
                         "handle batches amortize the outer native call; original gate includes it per task"]}
    with args.output.open("x") as output:
        try:
            for trial in range(args.rounds):
                modes = list(PHASES) if args.kind == "handles" else [
                    "candidate_direct", "candidate_coroutine", "reference_direct", "reference_coroutine"]
                offset = trial % len(modes)
                modes = modes[offset:] + modes[:offset]
                if trial % 2:
                    modes.reverse()
                measurements = {}
                for mode in modes:
                    if args.kind == "handles":
                        measurements[mode] = handle(worker, mode)
                    else:
                        who, operation = mode.split("_", 1)
                        measurements[mode] = measure(reference if who == "reference" else worker,
                                                     operation, "classes")
                report["rounds"].append({"round": trial+1, "order": modes, "measurements": measurements})
                print(f"{args.kind} round {trial+1} complete", flush=True)
            if args.kind == "handles":
                report["summary"] = summarize_handles(report["rounds"])
            else:
                report["summary"] = {}
                for a, b in (("candidate_direct", "reference_direct"),
                             ("candidate_coroutine", "reference_direct"),
                             ("candidate_coroutine", "candidate_direct")):
                    ratios = [r["measurements"][a]["median_ns_per_task"]
                              / r["measurements"][b]["median_ns_per_task"] for r in report["rounds"]]
                    report["summary"][a+"_to_"+b] = {
                        "round_ratios": ratios, "median_ratio": statistics.median(ratios)}
            report["complete"] = True
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
