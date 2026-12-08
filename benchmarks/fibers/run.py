#!/usr/bin/env python3
"""Gate-one fiber experiment: paired timings first, isolated RSS trials afterward."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import math
from pathlib import Path
import platform
import queue
import statistics
import subprocess
import sys
import threading

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "benchmarks"))
from memory_soak import current_rss  # noqa: E402

CASES = {
    "startup": 1,
    "arithmetic": 100000,
    "calls": 10000,
    "collections": 20000,
    "script_suspend": 5000,
    "raw_switch": 200000,
    "raw_create": 1000,
}
EXECUTION_CASES = ("arithmetic", "calls", "collections")
REVIEW_CASES = ("startup", *EXECUTION_CASES)


def positive(value):
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("must be positive")
    return number


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def summary(observations):
    if not observations or any(type(n) is not int or n <= 0 for n in observations):
        raise ValueError("expected positive integer nanosecond observations")
    ordered = sorted(observations)
    return {"median_ns": statistics.median(ordered),
            "p95_ns": ordered[math.ceil(0.95 * len(ordered)) - 1],
            "min_ns": ordered[0], "max_ns": ordered[-1]}


def validate_timing(row, case, samples, warmups):
    if (row["case"] != case or row["iterations"] != CASES[case]
            or row["samples"] != samples or row["warmups"] != warmups
            or row["debug_assertions"] is not False
            or row["synchronous_review_case"] != (case in EXECUTION_CASES)):
        raise ValueError("unexpected timing worker identity or build")
    for mode in ("direct", "fiber"):
        values = row[mode + "_ns"]
        if len(values) != samples:
            raise ValueError("incomplete samples")
        row[mode] = summary(values)
        row[mode]["median_ns_per_iteration"] = row[mode]["median_ns"] / row["iterations"]
    row["median_ratio"] = row["fiber"]["median_ns"] / row["direct"]["median_ns"]
    row["paired_ratios"] = [f / d for d, f in zip(row["direct_ns"], row["fiber_ns"])]
    return row


def review(rows, threshold_percent):
    cases = []
    for case in REVIEW_CASES:
        ratios = [row["median_ratio"] for row in rows if row["case"] == case]
        if not ratios:
            raise ValueError("missing synchronous gate case")
        ratio = statistics.median(ratios)
        cases.append({"case": case, "round_ratios": ratios,
                      "median_ratio": ratio,
                      "any_round_over_threshold": any(r > 1 + threshold_percent / 100 for r in ratios),
                      "over_threshold": ratio > 1 + threshold_percent / 100})
    return {"threshold_percent": threshold_percent, "cases": cases,
            "decision": ("STOP_FOR_REVIEW" if any(c["over_threshold"] for c in cases)
                         else "WITHIN_PROVISIONAL_THRESHOLD"),
            "round_variability_requires_review": any(c["any_round_over_threshold"] for c in cases),
            "production_integration_authorized": False,
            "interpretation": "Timing observations require review, not a CI pass/fail or proof of equivalence."}


def memory(worker, case, count, timeout, subcommand="memory", protocol="v1", stages=None):
    child = subprocess.Popen([str(worker), subcommand, case, str(count), protocol],
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    messages = queue.Queue()

    def read_checkpoints():
        try:
            for line in child.stdout:
                messages.put(line)
        finally:
            messages.put(None)

    reader = threading.Thread(target=read_checkpoints, daemon=True)
    reader.start()
    points = []
    try:
        for checkpoint, expected_count in stages or [("before", 0), ("retained", count), ("dropped", 0)]:
            line = messages.get(timeout=timeout)
            if line is None:
                raise RuntimeError("memory worker exited before checkpoint")
            point = json.loads(line)
            if point["checkpoint"] != checkpoint or point["count"] != expected_count:
                raise RuntimeError("invalid memory checkpoint order/count")
            point["rss_bytes"] = current_rss(child.pid)
            points.append(point)
            child.stdin.write("continue\n")
            child.stdin.flush()
        if child.wait(timeout=timeout) != 0 or messages.get(timeout=timeout) is not None:
            raise RuntimeError("memory worker failed or emitted extra output")
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
        reader.join(timeout=5)
        child.stdout.close()
        child.stdin.close()
    return summarize_memory(case, count, points)


def summarize_memory(case, count, points):
    named = {point["checkpoint"]: point for point in points}
    if count <= 0 or len(named) != len(points) or not {"before", "retained", "dropped"} <= named.keys():
        raise ValueError("invalid memory checkpoint identity or count")
    baseline = named["before"]["rss_bytes"]

    def growth(checkpoint):
        value = named[checkpoint]["rss_bytes"]
        return None if baseline is None or value is None else value - baseline

    retained = growth("retained")
    result = {"case": case, "count": count, "checkpoints": points,
              "growth_bytes": retained,
              "growth_bytes_per_item": None if retained is None else retained / count,
              "after_drop_growth_bytes": growth("dropped")}
    for name in ("prepared", "cached"):
        if name in named:
            result[name + "_growth_bytes"] = growth(name)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    inputs = parser.add_mutually_exclusive_group(required=True)
    inputs.add_argument("--worker", type=Path)
    inputs.add_argument("--assess", type=Path, help="review existing observations without rerunning or altering them")
    parser.add_argument("--output", type=Path, required=True, help="new JSON file; never overwritten")
    parser.add_argument("--samples", type=positive, default=21)
    parser.add_argument("--warmups", type=positive, default=3)
    parser.add_argument("--rounds", type=positive, default=3)
    parser.add_argument("--memory-counts", type=positive, nargs="+", default=[64, 256])
    parser.add_argument("--skip-memory", action="store_true")
    parser.add_argument("--threshold-percent", type=float, default=5.0)
    parser.add_argument("--timeout", type=positive, default=120)
    args = parser.parse_args()
    if not (0 <= args.threshold_percent <= 100) or args.samples > 1000 or args.warmups > 100:
        parser.error("invalid threshold or sample/warmup count")
    if args.rounds > 100 or any(n > 4096 for n in args.memory_counts):
        parser.error("too many rounds or retained objects")
    if args.assess:
        original = json.loads(args.assess.read_text(encoding="utf-8"))
        if not original["complete"]:
            parser.error("cannot assess an incomplete run")
        rows = [validate_timing(row, row["case"], original["samples"], original["warmups"])
                for row in original["measurements"]]
        report = {"schema_version": 1, "stage": "review_existing_evidence",
                  "utc": datetime.now(timezone.utc).isoformat(),
                  "input_report": str(args.assess.resolve()), "input_sha256": digest(args.assess),
                  "reviewer_sha256": digest(Path(__file__).resolve()),
                  "review": review(rows, args.threshold_percent),
                  "note": "Original observations are unchanged. Review includes startup as well as longer synchronous workloads."}
        with args.output.open("x", encoding="utf-8") as output:
            json.dump(report, output, indent=2)
            output.write("\n")
        print(report["review"]["decision"])
        return
    worker = args.worker.resolve()
    if not worker.is_file():
        parser.error("build the release worker first")
    with args.output.open("x", encoding="utf-8") as output:
        report = {"schema_version": 1, "stage": "isolated_stackful_probe",
                  "utc": datetime.now(timezone.utc).isoformat(),
                  "platform": platform.platform(), "machine": platform.machine(),
                  "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
                  "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                  "working_tree": subprocess.check_output(["git", "status", "--short"], cwd=ROOT, text=True),
                  "worker": str(worker), "worker_sha256": digest(worker),
                  "source_sha256": {str(p.relative_to(ROOT)): digest(p)
                                    for p in sorted(Path(__file__).resolve().parent.rglob("*"))
                                    if p.is_file() and p.suffix in (".rs", ".py", ".toml", ".lock")},
                  "production_workspace_lock_sha256": digest(ROOT / "Cargo.lock"),
                  "samples": args.samples, "warmups": args.warmups, "rounds": args.rounds,
                  "rss_method": {"Darwin": "ps_rss", "Linux": "proc_status"}.get(platform.system(), "unavailable"),
                  "measurements": [], "memory": [], "complete": False}
        try:
            for round_index in range(args.rounds):
                cases = list(CASES)
                if round_index % 2:
                    cases.reverse()
                for case in cases:
                    result = subprocess.run([str(worker), "timing", case, str(CASES[case]),
                                             str(args.samples), str(args.warmups), "v1"],
                                            check=True, capture_output=True, text=True, timeout=args.timeout)
                    row = validate_timing(json.loads(result.stdout), case, args.samples, args.warmups)
                    row["round"] = round_index + 1
                    report["measurements"].append(row)
                    print(f"round {round_index+1} {case}: direct={row['direct']['median_ns']/1e6:.4f} ms "
                          f"fiber={row['fiber']['median_ns']/1e6:.4f} ms ratio={row['median_ratio']:.4f}", flush=True)
            report["review"] = review(report["measurements"], args.threshold_percent)
            if not args.skip_memory:
                for count in args.memory_counts:
                    for case in ("runtime", "raw", "script"):
                        row = memory(worker, case, count, args.timeout)
                        report["memory"].append(row)
                        print(f"memory {case} count={count}: growth={row['growth_bytes']} bytes", flush=True)
            report["complete"] = True
            print(report["review"]["decision"], flush=True)
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
