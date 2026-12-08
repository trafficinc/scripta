#!/usr/bin/env python3
"""Benchmark the test-only shared-world ownership prototype, without a scheduler."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess

ROOT = Path(__file__).resolve().parents[2]
CASES = ("startup", "arithmetic", "calls", "closures", "classes", "exceptions")
MARKER = "HANDOFF_BENCH "


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def measurement(worker, mode, case):
    env = dict(os.environ, SCRIPTA_HANDOFF_MODE=mode, SCRIPTA_HANDOFF_CASE=case)
    result = subprocess.run([str(worker), "environment::handoff_probe::handoff_benchmark",
                             "--exact", "--ignored", "--nocapture"],
                            env=env, check=True, capture_output=True, text=True, timeout=120)
    lines = [line[len(MARKER):] for line in result.stdout.splitlines() if line.startswith(MARKER)]
    if len(lines) != 1:
        raise ValueError("missing or repeated benchmark result")
    row = json.loads(lines[0])
    expected_iterations = 2000 if case == "startup" else 5
    if (row["protocol"] != "handoff_probe_v1" or row["mode"] != mode
            or row["case"] != case or row["iterations"] != expected_iterations
            or row["runtime_bytes"] <= 0 or len(row["observations_ns"]) != 51
            or any(type(n) is not int or n <= 0 for n in row["observations_ns"])):
        raise ValueError("invalid ownership benchmark identity or observations")
    row["median_ns_per_task"] = statistics.median(row["observations_ns"]) / row["iterations"]
    return row


def reference_review(measurements):
    review = []
    for case in CASES:
        rows = [r for r in measurements if r["case"] == case]
        ratios = {
            "reference_handoff_to_direct": ("reference_handoff", "reference_direct"),
            "candidate_direct_to_reference_direct": ("direct", "reference_direct"),
            "candidate_handoff_to_reference_handoff": ("handoff", "reference_handoff"),
            "candidate_handoff_to_reference_direct": ("handoff", "reference_direct"),
        }
        row = {name: statistics.median(r[a]["median_ns_per_task"] / r[b]["median_ns_per_task"] for r in rows)
               for name, (a, b) in ratios.items()}
        row["case"] = case
        # A slower direct control must not make the candidate appear to pass.
        row["over_threshold"] = (row["candidate_direct_to_reference_direct"] > 1.05
                                 or row["candidate_handoff_to_reference_direct"] > 1.05)
        review.append(row)
    return review


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True, help="optimized scr-runtime unit-test binary")
    parser.add_argument("--reference", type=Path, help="preserved earlier optimized worker; control for both modes")
    parser.add_argument("--output", type=Path, required=True, help="new report; never overwritten")
    parser.add_argument("--rounds", type=int, default=5)
    args = parser.parse_args()
    worker = args.worker.resolve()
    reference = args.reference.resolve() if args.reference else None
    if (not worker.is_file() or not 1 <= args.rounds <= 100
            or (reference is not None and not reference.is_file())):
        parser.error("build the optimized worker first; rounds must be 1..100")
    with args.output.open("x", encoding="utf-8") as output:
        report = {
            "schema_version": 1, "stage": "test_only_lifo_world_handoff",
            "utc": datetime.now(timezone.utc).isoformat(),
            "platform": platform.platform(), "machine": platform.machine(),
            "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
            "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
            "worker": {"path": str(worker), "sha256": digest(worker)},
            "reference_worker": ({"path": str(reference), "sha256": digest(reference)}
                                 if reference else None),
            "sources": {str(p.relative_to(ROOT)): digest(p)
                        for p in sorted((ROOT / "crates/scr-runtime/src").rglob("*.rs"))},
            "lock_sha256": digest(ROOT / "Cargo.lock"),
            "driver_sha256": digest(Path(__file__).resolve()),
            "rounds": args.rounds, "threshold_percent": 5,
            "limitations": ["cfg(test) layout in both modes; not production-layout evidence",
                            "prepared idle handle; runtime setup excluded",
                            "nested LIFO native callbacks, not independent coroutine stacks",
                            "no scheduler or I/O; existing stack setup budget is unmeasured here"],
            "measurements": [], "complete": False,
        }
        try:
            for trial in range(args.rounds):
                cases = CASES if trial % 2 == 0 else tuple(reversed(CASES))
                for index, case in enumerate(cases):
                    order = ["direct", "handoff"]
                    if reference:
                        order += ["reference_direct", "reference_handoff"]
                        offset = (trial + index) % len(order)
                        order = order[offset:] + order[:offset]
                    if (trial + index) % 2:
                        order.reverse()
                    pair = {name: measurement(reference if name.startswith("reference_") else worker,
                                              name.removeprefix("reference_"), case) for name in order}
                    if len({row["runtime_bytes"] for row in pair.values()}) != 1:
                        raise ValueError("mismatched runtime layouts")
                    ratio = pair["handoff"]["median_ns_per_task"] / pair["direct"]["median_ns_per_task"]
                    report["measurements"].append({"round": trial+1, "case": case, "order": order,
                                                   "median_ratio": ratio, **pair})
                    print(f"round {trial+1} {case}: {(ratio-1)*100:+.2f}%", flush=True)
            report["review"] = []
            for case in CASES:
                ratios = [r["median_ratio"] for r in report["measurements"] if r["case"] == case]
                median = statistics.median(ratios)
                report["review"].append({"case": case, "round_ratios": ratios,
                                         "median_ratio": median, "over_threshold": median > 1.05,
                                         "any_round_over_threshold": any(r > 1.05 for r in ratios)})
            report["decision"] = ("STOP_FOR_REVIEW" if any(r["over_threshold"] for r in report["review"])
                                  else "WITHIN_PROVISIONAL_THRESHOLD")
            if reference:
                report["reference_review"] = reference_review(report["measurements"])
                if any(r["over_threshold"] for r in report["reference_review"]):
                    report["decision"] = "STOP_FOR_REVIEW"
            report["complete"] = True
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")
    print(report["decision"])


if __name__ == "__main__":
    main()
