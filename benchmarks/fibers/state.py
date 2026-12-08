#!/usr/bin/env python3
"""Compare preserved real interpreter builds before/after execution-state extraction."""
import argparse
from datetime import datetime, timezone
import importlib.util
import json
from pathlib import Path
import platform
import statistics
import subprocess

SPEC = importlib.util.spec_from_file_location("execution_state_common", Path(__file__).with_name("run.py"))
common = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(common)
CASES = {"startup": 1, "arithmetic": 100000, "calls": 20000, "classes": 5000,
         "closures": 10000, "scope_churn": 5000, "exceptions": 1000}


def validate(row, case, samples, warmups):
    if (row["protocol"] != "execution_state_v1" or row["case"] != case
            or row["iterations"] != CASES[case] or row["samples"] != samples
            or row["warmups"] != warmups or row["debug_assertions"] is not False
            or len(row["observations_ns"]) != samples or row["runtime_bytes"] <= 0):
        raise ValueError("invalid execution-state measurement identity")
    row["summary"] = common.summary(row["observations_ns"])
    return row


def review(rows, threshold, selected_cases=None):
    selected_cases = list(CASES) if selected_cases is None else selected_cases
    cases = []
    for case in selected_cases:
        ratios = [row["median_ratio"] for row in rows if row["case"] == case]
        if not ratios:
            raise ValueError("missing execution-state gate case")
        median = statistics.median(ratios)
        cases.append({"case": case, "round_ratios": ratios, "median_ratio": median,
                      "over_threshold": median > 1 + threshold / 100,
                      "any_round_over_threshold": any(r > 1 + threshold / 100 for r in ratios)})
    return {"threshold_percent": threshold, "cases": cases,
            "all_cases_present": set(selected_cases) == set(CASES),
            "decision": "STOP_FOR_REVIEW" if any(c["over_threshold"] for c in cases) else "WITHIN_PROVISIONAL_THRESHOLD",
            "round_variability_requires_review": any(c["any_round_over_threshold"] for c in cases),
            "scope": "bookkeeping extraction only; shared-arena fibers are not implemented"}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="new JSON path, never overwritten")
    parser.add_argument("--samples", type=common.positive, default=51)
    parser.add_argument("--warmups", type=common.positive, default=5)
    parser.add_argument("--rounds", type=common.positive, default=5)
    parser.add_argument("--threshold-percent", type=float, default=5)
    parser.add_argument("--case", choices=list(CASES), action="append", help="focused confirmation; default measures the full gate")
    parser.add_argument("--timeout", type=common.positive, default=120)
    args = parser.parse_args()
    if args.samples > 1000 or args.warmups > 100 or args.rounds > 100 or not 0 <= args.threshold_percent <= 100:
        parser.error("invalid benchmark bounds")
    workers = {name: path.resolve() for name, path in [("reference", args.reference), ("candidate", args.candidate)]}
    if any(not path.is_file() for path in workers.values()):
        parser.error("preserve a baseline and build the candidate worker first")
    with args.output.open("x", encoding="utf-8") as output:
        report = {"schema_version": 1, "stage": "execution_state_extraction",
                  "utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(), "machine": platform.machine(),
                  "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
                  "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=common.ROOT, text=True).strip(),
                  "working_tree": subprocess.check_output(["git", "status", "--short"], cwd=common.ROOT, text=True),
                  "workers": {name: {"path": str(path), "sha256": common.digest(path)} for name, path in workers.items()},
                  "fixture_sha256": common.digest(common.ROOT / "crates/scr-runtime/examples/execution_state_bench.rs"),
                  "runtime_source_sha256": {str(p.relative_to(common.ROOT)): common.digest(p)
                                            for p in sorted((common.ROOT / "crates/scr-runtime/src").rglob("*.rs"))},
                  "lock_sha256": common.digest(common.ROOT / "Cargo.lock"),
                  "driver_sha256": common.digest(Path(__file__).resolve()),
                  "selected_cases": args.case or list(CASES),
                  "samples": args.samples, "warmups": args.warmups, "rounds": args.rounds,
                  "measurements": [], "complete": False}
        try:
            for trial in range(args.rounds):
                cases = list(args.case or CASES)
                if trial % 2:
                    cases.reverse()
                for index, case in enumerate(cases):
                    order = ["reference", "candidate"]
                    if (trial + index) % 2:
                        order.reverse()
                    pair = {}
                    for name in order:
                        result = subprocess.run([str(workers[name]), case, str(CASES[case]), str(args.samples), str(args.warmups)],
                                                capture_output=True, text=True, check=True, timeout=args.timeout)
                        pair[name] = validate(json.loads(result.stdout), case, args.samples, args.warmups)
                    ratio = pair["candidate"]["summary"]["median_ns"] / pair["reference"]["summary"]["median_ns"]
                    report["measurements"].append({"case": case, "round": trial+1, "order": order, "median_ratio": ratio, **pair})
                    print(f"round {trial+1} {case}: reference={pair['reference']['summary']['median_ns']/1e6:.4f} ms "
                          f"candidate={pair['candidate']['summary']['median_ns']/1e6:.4f} ms ratio={ratio:.4f}", flush=True)
            report["review"] = review(report["measurements"], args.threshold_percent, args.case)
            report["complete"] = True
            print(report["review"]["decision"], flush=True)
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
