#!/usr/bin/env python3
"""Compare lazy synchronous execution, fresh stacks, cold pools and warm stack reuse."""
import argparse
from datetime import datetime, timezone
import importlib.util
import json
from pathlib import Path
import platform
import statistics
import subprocess

SPEC = importlib.util.spec_from_file_location("fiber_probe_common", Path(__file__).with_name("run.py"))
common = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(common)
MODES = ("direct", "lazy", "fresh", "first", "pooled")
PREPARED_MODES = ("prepared", "preparation", "prepared_total")
CASES = {case: count for case, count in common.CASES.items() if not case.startswith("raw_")}


def validate(row, case, samples, warmups, preallocate=False, ready=False):
    if (row["protocol"] != ("stack_pool_v4" if ready else "stack_pool_v3" if preallocate else "stack_pool_v2") or row["case"] != case
            or row["iterations"] != CASES[case] or row["debug_assertions"] is not False
            or row["samples"] != samples or row["warmups"] != warmups
            or row["max_cached"] != 8 or row["stack_bytes"] != 1024 * 1024):
        raise ValueError("unexpected stack-pool worker identity or configuration")
    if ready and row.get("prepared_admission") != "cached_only":
        raise ValueError("prepared task path permits stack allocation")
    if row["lazy_pool"] != {"live": 0, "cached": 0, "allocations": 0, "reuses": 0}:
        raise ValueError("synchronous execution allocated a fiber stack")
    if row["warm_pool"] != {"live": 0, "cached": 1, "allocations": 1, "reuses": samples + warmups}:
        raise ValueError("warm pool did not reuse exactly one stack")
    modes = MODES + PREPARED_MODES if preallocate else MODES
    if set(row["observations_ns"]) != set(modes):
        raise ValueError("incomplete timing modes")
    row["summary"] = {}
    for mode in modes:
        observations = row["observations_ns"][mode]
        if len(observations) != samples:
            raise ValueError("incomplete timing samples")
        row["summary"][mode] = common.summary(observations)
    if preallocate:
        for preparation, execution, total in zip(*(row["observations_ns"][mode] for mode in ("preparation", "prepared", "prepared_total"))):
            if preparation + execution != total:
                raise ValueError("prepared totals omit or misattribute setup cost")
    for mode in modes:
        row["summary"][mode]["ratio_to_direct"] = (
            row["summary"][mode]["median_ns"] / row["summary"]["direct"]["median_ns"])
    return row


def review(rows, threshold, preallocate=False, setup_budget_us=None, setup_rows=None):
    modes = {}
    for mode in MODES[1:] + (("prepared", "prepared_total") if preallocate else ()):
        cases = []
        for case in common.REVIEW_CASES:
            ratios = [row["summary"][mode]["ratio_to_direct"] for row in rows if row["case"] == case]
            if not ratios:
                raise ValueError("missing synchronous review case")
            median = statistics.median(ratios)
            cases.append({"case": case, "round_ratios": ratios, "median_ratio": median,
                          "over_threshold": median > 1 + threshold / 100,
                          "any_round_over_threshold": any(r > 1 + threshold / 100 for r in ratios)})
        modes[mode] = {"cases": cases,
                       "decision": ("STOP_FOR_REVIEW" if any(c["over_threshold"] for c in cases)
                                    else "WITHIN_PROVISIONAL_THRESHOLD"),
                       "round_variability_requires_review": any(c["any_round_over_threshold"] for c in cases)}
    # First-fiber allocation is a gate, even if the pool's steady-state is faster.
    gate_modes = ("lazy", "first", "pooled") + (("prepared", "prepared_total") if preallocate else ())
    setup_cases = []
    if setup_budget_us is not None:
        if not preallocate:
            raise ValueError("separate setup budget requires the preallocation experiment")
        if not 0 < setup_budget_us <= 1000000 or any(row.get("prepared_admission") != "cached_only" for row in rows):
            raise ValueError("separate setup review requires a valid budget and cached-only task measurements")
        gate_modes = ("lazy", "pooled", "prepared")
        for case in CASES:
            values = [row["summary"]["preparation"]["median_ns"] / 1000
                      for row in rows if row["case"] == case]
            if not values:
                raise ValueError("missing in-workload setup measurements")
            setup_cases.append({"case": case, "count": 1, "round_us_per_stack": values,
                                "median_us_per_stack": statistics.median(values)})
        for count in (1, 8):
            values = [row["summary"]["median_ns"] / 1000 / count
                      for row in setup_rows or [] if row["count"] == count]
            if not values:
                raise ValueError("missing one/eight-stack setup measurements")
            setup_cases.append({"case": "setup_only", "count": count, "round_us_per_stack": values,
                                "median_us_per_stack": statistics.median(values)})
        for case in setup_cases:
            case["over_budget"] = case["median_us_per_stack"] > setup_budget_us
    return {"threshold_percent": threshold, "modes": modes,
            "policy": "separate_setup_budget" if setup_budget_us is not None else "inclusive_first_task",
            "gated_task_modes": list(gate_modes),
            "setup_budget_us_per_stack": setup_budget_us, "setup_cases": setup_cases,
            "decision": ("STOP_FOR_REVIEW" if any(modes[m]["decision"] == "STOP_FOR_REVIEW" for m in gate_modes)
                          or any(c["over_budget"] for c in setup_cases)
                         else "WITHIN_PROVISIONAL_THRESHOLD"),
            "production_integration_authorized": False}


def validate_setup(row, count, samples, warmups):
    if (row["protocol"] != "stack_setup_v4" or row["count"] != count
            or row["samples"] != samples or row["warmups"] != warmups
            or row["debug_assertions"] is not False or row["stack_bytes"] != 1024 * 1024
            or len(row["observations_ns"]) != samples):
        raise ValueError("invalid standalone setup measurements")
    row["summary"] = common.summary(row["observations_ns"])
    return row


def validate_memory(row):
    case, count = row["case"], row["count"]
    points = row["checkpoints"]
    expected_names = ["before", "prepared", "retained", "cached", "dropped"] if case in ("prepared", "ready") else ["before", "retained", "cached", "dropped"]
    if [p["checkpoint"] for p in points] != expected_names:
        raise ValueError("incomplete pool memory checkpoints")
    for point in points:
        if point["max_live"] != count or point["max_cached"] != min(8, count):
            raise ValueError("unexpected memory pool bounds")
        if point["pool"]["live"] + point["pool"]["cached"] > count:
            raise ValueError("pool exceeded its total stack ceiling")
    if case == "lazy":
        if any(p["pool"] != {"live": 0, "cached": 0, "allocations": 0, "reuses": 0} for p in points):
            raise ValueError("lazy memory control allocated a stack")
    elif case in ("pooled", "prepared", "ready"):
        if case == "ready" and count != 8:
            raise ValueError("ready-phase memory must use the fixed eight-stack pool")
        primed = min(8, count) if case in ("prepared", "ready") else 0
        expected = [(0, 0, 0, 0)]
        if case in ("prepared", "ready"):
            expected.append((0, primed, primed, 0))
        expected += [(count, 0, count, primed), (0, min(8, count), count, primed), (0, 0, count, primed)]
        for point, (live, cached, allocations, reuses) in zip(points, expected):
            if point["pool"] != {"live": live, "cached": cached, "allocations": allocations, "reuses": reuses}:
                raise ValueError("pooled memory trial violated cache/admission/cleanup bounds")
    else:
        raise ValueError("unexpected pool memory case")
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="new JSON file, never overwritten")
    parser.add_argument("--samples", type=common.positive, default=51)
    parser.add_argument("--warmups", type=common.positive, default=5)
    parser.add_argument("--rounds", type=common.positive, default=5)
    parser.add_argument("--memory-counts", type=common.positive, nargs="+", default=[64, 256])
    parser.add_argument("--skip-memory", action="store_true")
    parser.add_argument("--preallocate", action="store_true", help="also measure explicit preparation and its inclusive first-task cost")
    parser.add_argument("--setup-budget-us", type=float, help="explicit median setup budget per stack; task path then requires cached-only admission")
    parser.add_argument("--threshold-percent", type=float, default=5.0)
    parser.add_argument("--timeout", type=common.positive, default=120)
    args = parser.parse_args()
    if (args.samples > 1000 or args.warmups > 100 or args.rounds > 100
            or any(n > 4096 for n in args.memory_counts) or not 0 <= args.threshold_percent <= 100):
        parser.error("invalid benchmark bounds or threshold")
    ready = args.setup_budget_us is not None
    if ready and (not args.preallocate or not 0 < args.setup_budget_us <= 1000000):
        parser.error("separate setup budget requires --preallocate and a positive finite budget")
    worker = args.worker.resolve()
    if not worker.is_file():
        parser.error("build the release worker first")
    with args.output.open("x", encoding="utf-8") as output:
        report = {"schema_version": 4 if ready else 3 if args.preallocate else 2, "stage": "ready_stack_pool_probe" if ready else "preallocated_stack_pool_probe" if args.preallocate else "bounded_stack_pool_probe",
                  "utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(),
                  "machine": platform.machine(), "worker": str(worker), "worker_sha256": common.digest(worker),
                  "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=common.ROOT, text=True).strip(),
                  "working_tree": subprocess.check_output(["git", "status", "--short"], cwd=common.ROOT, text=True),
                  "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
                  "production_workspace_lock_sha256": common.digest(common.ROOT / "Cargo.lock"),
                  "source_sha256": {str(p.relative_to(common.ROOT)): common.digest(p)
                                    for p in sorted(Path(__file__).resolve().parent.rglob("*"))
                                    if p.is_file() and p.suffix in (".rs", ".py", ".toml", ".lock")},
                  "samples": args.samples, "warmups": args.warmups, "rounds": args.rounds,
                  "rss_method": {"Darwin": "ps_rss", "Linux": "proc_status"}.get(platform.system(), "unavailable"),
                  "measurements": [], "setup_measurements": [], "memory": [], "complete": False}
        try:
            for trial in range(args.rounds):
                cases = list(CASES)
                if trial % 2:
                    cases.reverse()
                for case in cases:
                    result = subprocess.run([str(worker), "ready_timing" if ready else "preallocation_timing" if args.preallocate else "pool_timing", case, str(CASES[case]),
                                             str(args.samples), str(args.warmups), "v4" if ready else "v3" if args.preallocate else "v2"],
                                            capture_output=True, text=True, check=True, timeout=args.timeout)
                    row = validate(json.loads(result.stdout), case, args.samples, args.warmups, args.preallocate, ready)
                    row["round"] = trial + 1
                    report["measurements"].append(row)
                    printed_modes = MODES[1:] + (("prepared", "prepared_total") if args.preallocate else ())
                    modes = " ".join(f"{m}={row['summary'][m]['ratio_to_direct']:.4f}" for m in printed_modes)
                    print(f"round {trial+1} {case}: direct={row['summary']['direct']['median_ns']/1000:.2f} us {modes}", flush=True)
            if ready:
                for trial in range(args.rounds):
                    for count in ([1, 8] if trial % 2 == 0 else [8, 1]):
                        result = subprocess.run([str(worker), "preallocation_setup", str(count),
                                                 str(args.samples), str(args.warmups), "v4"],
                                                capture_output=True, text=True, check=True, timeout=args.timeout)
                        row = validate_setup(json.loads(result.stdout), count, args.samples, args.warmups)
                        row["round"] = trial + 1
                        report["setup_measurements"].append(row)
                        print(f"round {trial+1} setup count={count}: {row['summary']['median_ns']/1000/count:.3f} us/stack", flush=True)
            report["review"] = review(report["measurements"], args.threshold_percent, args.preallocate,
                                      args.setup_budget_us, report["setup_measurements"])
            if not args.skip_memory:
                for count in args.memory_counts:
                    for case in ("runtime", "script"):
                        report["memory"].append(common.memory(worker, case, count, args.timeout))
                    for case in ("lazy", "pooled"):
                        row = common.memory(worker, case, count, args.timeout,
                                            subcommand="pool_memory", protocol="v2",
                                            stages=[("before", 0), ("retained", count), ("cached", 0), ("dropped", 0)])
                        report["memory"].append(validate_memory(row))
                        print(f"memory {case} count={count}: peak checkpoint growth={row['growth_bytes']} bytes", flush=True)
                    if args.preallocate:
                        row = common.memory(worker, "prepared", count, args.timeout,
                                            subcommand="preallocation_memory", protocol="v3",
                                            stages=[("before", 0), ("prepared", 0), ("retained", count), ("cached", 0), ("dropped", 0)])
                        report["memory"].append(validate_memory(row))
                        print(f"memory prepared count={count}: growth={row['growth_bytes']} bytes", flush=True)
                if ready:
                    row = common.memory(worker, "ready", 8, args.timeout,
                                        subcommand="ready_memory", protocol="v4",
                                        stages=[("before", 0), ("prepared", 0), ("retained", 8), ("cached", 0), ("dropped", 0)])
                    report["memory"].append(validate_memory(row))
            report["complete"] = True
            print(report["review"]["decision"], flush=True)
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
