#!/usr/bin/env python3
"""Pair direct, synchronous-wrapper and prepared-coroutine work; time yields separately."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
CASES = ("startup", "arithmetic", "calls", "closures", "classes", "exceptions", "output", "output_hints")
YIELDS = {"yield_one": 1, "yield_many": 100}
GROUPS = {"parked8": 8, "parked64": 64, "cancel64": 64}
BORROWED = ("startup", "arithmetic", "output", "output_hints")
TEST = "environment::handoff_probe::deferred_probe::benchmark::measure"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def validate(row, mode, case):
    iterations = GROUPS[case] if mode == "group" else 8 if mode == "setup" else 2000 if case == "startup" else 5
    yields = 1 if mode == "group" else YIELDS.get(case, 0)
    transfers = (4*iterations-1)*56 if mode == "group" else 2 * yields * iterations * 56 if mode in ("coroutine", "parent_coroutine", "loan_coroutine") else 0
    if mode == "active_coroutine":
        transfers = (4 + 2*yields) * iterations * 56
    if mode == "select_coroutine":
        transfers = 0 if case in BORROWED else 4*(yields+1)*iterations*56
    eager = iterations * 56 if mode == "eager" else 0
    if (row["protocol"] != "deferred_world_v1" or row["mode"] != mode or row["case"] != case
            or row["iterations"] != iterations or row["yields_per_task"] != yields
            or row["transfers"] != transfers or row["eager_handoffs"] != eager
            or len(row["observations_ns"]) != 51
            or any(type(n) is not int or n <= 0 for n in row["observations_ns"])):
        raise ValueError("measurement identity, transfer count or observations are invalid")
    samples = sorted(row["observations_ns"])
    row["median_ns_per_task"] = statistics.median(samples) / iterations
    row["p95_ns_per_task"] = samples[int(0.95 * (len(samples)-1))] / iterations
    if mode == "group":
        if (row["peak_live_scopes"] != 2*iterations+1 or row["final_live_scopes"] != 1
                or any(len(row[key]) != 51 or any(type(n) is not int or n <= 0 for n in row[key])
                       for key in ("resume_ns", "collect_ns"))):
            raise ValueError("invalid group roots or observations")
        row["median_resume_ns_per_task"] = statistics.median(row["resume_ns"]) / iterations
        row["median_collect_ns"] = statistics.median(row["collect_ns"])
    return row


def measure(worker, mode, case):
    env = dict(os.environ, SCRIPTA_WORLD_MODE=mode, SCRIPTA_WORLD_CASE=case,
               SCRIPTA_WORLD_PROFILE_SECONDS="0")
    result = subprocess.run([str(worker), TEST, "--exact", "--ignored", "--nocapture"],
                            env=env, check=True, capture_output=True, text=True, timeout=120)
    markers = [line[len("WORLD_BENCH "):] for line in result.stdout.splitlines() if line.startswith("WORLD_BENCH ")]
    if len(markers) != 1:
        raise ValueError("missing or repeated worker result")
    return validate(json.loads(markers[0]), mode, case)


def review(measurements, setup, modes=("wrapper", "coroutine")):
    cases = []
    for case in CASES:
        for mode in modes:
            ratios = [r[mode]["median_ns_per_task"] / r["direct"]["median_ns_per_task"]
                      for r in measurements if r["case"] == case]
            if not ratios:
                raise ValueError("missing synchronous gate case")
            cases.append({"case": case, "mode": mode, "round_ratios": ratios,
                          "median_ratio": statistics.median(ratios),
                          "over_threshold": statistics.median(ratios) > 1.05,
                          "any_round_over_threshold": any(r > 1.05 for r in ratios)})
    setup_ns = statistics.median(row["median_ns_per_task"] for row in setup)
    return {"execution_threshold_percent": 5, "stack_setup_budget_us": 10,
            "setup_median_ns_per_stack": setup_ns, "cases": cases,
            "decision": "STOP_FOR_REVIEW" if setup_ns > 10_000 or any(r["over_threshold"] for r in cases)
            else "WITHIN_PROVISIONAL_THRESHOLD"}


def compare_reference(measurements, modes=("direct", "wrapper", "coroutine")):
    rows = []
    for case in CASES:
        pairs = [r for r in measurements if r["case"] == case]
        if not pairs:
            raise ValueError("missing reference gate case")
        row = {"case": case}
        for mode in modes:
            row[mode+"_to_reference_direct"] = statistics.median(
                r[mode]["median_ns_per_task"] / r["reference_direct"]["median_ns_per_task"] for r in pairs)
        row["coroutine_to_reference_coroutine"] = statistics.median(
            r["coroutine"]["median_ns_per_task"] / r["reference_coroutine"]["median_ns_per_task"] for r in pairs)
        row["over_threshold"] = any(row[mode+"_to_reference_direct"] > 1.05 for mode in modes)
        rows.append(row)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path, help="new report, never overwritten")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--reference", type=Path, help="preserved worker with identical script fixtures")
    parser.add_argument("--reference-report", type=Path, help="report/build receipt containing reference worker SHA256")
    parser.add_argument("--prepared", type=Path, default=ROOT / "target/fiber-world", help="prepared isolated package directory")
    parser.add_argument("--parent", action="store_true", help="measure checked fibers adopting an existing host output policy")
    parser.add_argument("--active", action="store_true", help="measure the complete boundary from an active script caller")
    parser.add_argument("--loan", action="store_true", help="measure a scoped caller reborrow; reference uses the preserved eager active boundary")
    parser.add_argument("--select", action="store_true", help="measure proof-selected borrowing and owned persistent handles")
    args = parser.parse_args()
    if sum((args.parent, args.active, args.loan, args.select)) > 1:
        parser.error("select one of idle parent, active parent or caller loan measurements")
    scoped = args.parent or args.active or args.loan or args.select
    if not args.worker.is_file() or not 1 <= args.rounds <= 100:
        parser.error("build the optimized worker; rounds must be 1..100")
    reference = args.reference.resolve() if args.reference else None
    reference_receipt = None
    if reference:
        if not reference.is_file() or not args.reference_report:
            parser.error("reference requires its executable and --reference-report")
        reference_receipt = json.loads(args.reference_report.read_text())
        if digest(reference) != reference_receipt["worker"]["sha256"]:
            raise ValueError("reference executable differs from its recorded build")
    copied = args.prepared.resolve()
    receipt = json.loads((copied / "prepared.json").read_text())
    source = Path(receipt["source"])
    probe = Path(receipt.get("probe_dir", HERE))
    for path, hashes in receipt["files"].items():
        if (digest(source / Path(path).relative_to("src")) != hashes["source_sha256"]
                or digest(copied / path) != hashes["copy_sha256"]):
            raise ValueError("runtime copy differs from its preparation receipt")
    worker = args.worker.resolve()
    with args.output.open("x", encoding="utf-8") as output:
        report = {"schema": 1, "stage": "selected_persistent_handles" if args.select else "active_parent_scoped_loan" if args.loan else "active_parent_boundary" if args.active else "adopted_parent_output" if args.parent else "deferred_shared_world_coroutines",
                  "utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(), "machine": platform.machine(),
                  "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
                  "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip(),
                  "worker": {"path": str(worker), "sha256": digest(worker)},
                  "reference": reference_receipt,
                  "reference_modes": ["active_direct", "active_coroutine"] if args.loan else ["loan_direct", "loan_coroutine"] if args.select else ["direct", "coroutine"],
                  "prepared_runtime": receipt,
                  "probe_sources": {p.name: digest(p) for p in probe.iterdir() if p.is_file()
                                    and (p.suffix in (".rs", ".py", ".in") or p.name == "Cargo.lock")},
                  "driver_sha256": digest(Path(__file__).resolve()),
                  "limits": ["copied real evaluator, cfg(test) layout; no production integration",
                             "one current-thread world, max 64 admitted tasks and 16384 tracing roots",
                             "synchronous gate is one prepared task; queued completion handoffs need scheduler benchmarks",
                             "prepared stacks; allocation/priming measured separately, no scheduler or I/O",
                             "selected mode includes handle create/start/resume/release, proof guard and ownership; bounded proof and stack pool preparation are outside timing; script-visible event/handle envelopes are not timed" if args.select else
                             "loan mode includes admission, caller isolation/restoration, stack lifecycle and policy finalization; world transfer occurs only at suspension" if args.loan else
                             "active mode includes scope entry/exit, parent parking/restoration, admission, frame ancestry and checked child invocation" if args.active else
                             "parent mode adopts a prepared host scope/output; scope entry and prior prefix write are outside task timing" if args.parent else "ordinary isolated output path"],
                  "rounds": args.rounds, "measurements": [], "setup": [], "groups": [], "complete": False}
        try:
            for trial in range(args.rounds):
                cases = list(CASES) + list(YIELDS)
                if trial % 2:
                    cases.reverse()
                for index, case in enumerate(cases):
                    modes = (["select_direct", "select_coroutine"] if args.select else
                             ["loan_direct", "loan_coroutine"] if args.loan else
                             ["active_direct", "active_coroutine"] if args.active else
                             ["parent_direct", "parent_coroutine"] if args.parent else
                             ["direct", "coroutine"] if case in YIELDS else ["direct", "wrapper", "coroutine", "eager"])
                    if reference:
                        modes += ["reference_direct", "reference_coroutine"]
                    offset = (trial+index) % len(modes)
                    modes = modes[offset:] + modes[:offset]
                    if (trial+index) % 2:
                        modes.reverse()
                    pair = {mode.removeprefix("parent_").removeprefix("active_").removeprefix("loan_").removeprefix("select_"): measure(reference if mode.startswith("reference_") else worker,
                                          ("active_" + mode.removeprefix("reference_")) if args.loan and mode.startswith("reference_") else ("loan_"+mode.removeprefix("reference_")) if args.select and mode.startswith("reference_") else mode.removeprefix("reference_"), case) for mode in modes}
                    row = {"round": trial+1, "case": case, "order": modes, **pair}
                    ratio = pair["coroutine"]["median_ns_per_task"] / pair["direct"]["median_ns_per_task"]
                    if case in YIELDS:
                        row["extra_ns_per_yield"] = (pair["coroutine"]["median_ns_per_task"]-pair["direct"]["median_ns_per_task"]) / YIELDS[case]
                    report["measurements"].append(row)
                    print(f"round {trial+1} {case}: coroutine {(ratio-1)*100:+.2f}%", flush=True)
                report["setup"].append(measure(worker, "setup", "setup"))
                for case in (() if scoped else GROUPS):
                    report["groups"].append({"round": trial+1, **measure(worker, "group", case)})
            report["review"] = review(report["measurements"], report["setup"], ("coroutine",) if scoped else ("wrapper", "coroutine"))
            if reference:
                report["reference_review"] = compare_reference(report["measurements"], ("direct", "coroutine") if scoped else ("direct", "wrapper", "coroutine"))
                if any(row["over_threshold"] for row in report["reference_review"]):
                    report["review"]["decision"] = "STOP_FOR_REVIEW"
            report["complete"] = True
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")
    print(report["review"]["decision"])


if __name__ == "__main__":
    main()
