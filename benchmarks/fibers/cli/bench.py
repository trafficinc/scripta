#!/usr/bin/env python3
"""Fresh-process CLI timings, including startup, parsing, fiber setup and teardown."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import time

HERE = Path(__file__).resolve().parent
MODES = ("default_sync", "enabled_sync", "scoped_sync", "fiber")
EXPECTED = {"startup": "42\n", "cpu": "1599840000\n", "json": "5376\n", "file": "524288\n"}


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def command(mode, baseline, candidate, config, source, fixture):
    if mode not in MODES:
        raise ValueError("unknown benchmark mode")
    args = [str(baseline if mode == "default_sync" else candidate), f"--config={config}", "run"]
    if mode in ("scoped_sync", "fiber"):
        args.append("--experimental-fibers")
    args.extend([str(source), f"--input={fixture}"])
    if mode == "fiber":
        args.append("--fiber")
    return args


def validate(run, case):
    if run.returncode != 0 or run.stdout != EXPECTED[case] or run.stderr:
        raise ValueError(f"unexpected {case} result: {run.returncode}, {run.stdout!r}, {run.stderr!r}")


def measure(args, case, environment):
    start = time.perf_counter_ns()
    run = subprocess.run(args, capture_output=True, text=True, env=environment, timeout=30)
    elapsed = time.perf_counter_ns() - start
    validate(run, case)
    return {"elapsed_ns": elapsed, "command": args, "stdout": run.stdout,
            "stderr": run.stderr, "exit_code": run.returncode}


def summarize(rounds):
    result = {}
    for case in EXPECTED:
        group = [r["values"] for r in rounds if r["case"] == case]
        comparisons = {}
        for a, b in (("enabled_sync", "default_sync"), ("scoped_sync", "enabled_sync"),
                     ("fiber", "scoped_sync"), ("fiber", "default_sync")):
            ratios = [r[a]["elapsed_ns"] / r[b]["elapsed_ns"] for r in group]
            comparisons[a + "_to_" + b] = {"median_ratio": statistics.median(ratios), "round_ratios": ratios}
        result[case] = {"median_ms": {m: statistics.median(r[m]["elapsed_ns"] for r in group) / 1e6 for m in MODES},
                        "comparisons": comparisons}
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True, help="new directory")
    parser.add_argument("--rounds", type=int, default=7)
    args = parser.parse_args()
    if args.rounds < 3:
        parser.error("at least three rotated rounds required")
    baseline, candidate, output = args.baseline.resolve(), args.candidate.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    config = output / "scripta.ini"
    config.write_text("[scripta]\nschema_version=1\n")
    fixture = output / "input.bin"
    fixture.write_bytes(bytes(range(256)) * 32)
    sources = {case: HERE / "workloads" / (case + ".scripta") for case in EXPECTED}
    report = {"protocol": "fiber_cli_process_v1", "decision": "DIAGNOSTIC_NO_GATE_PROMOTION", "complete": False,
              "binary_hashes": {str(p): digest(p) for p in (baseline, candidate)},
              "source_hashes": {str(p): digest(p) for p in sources.values()},
              "warmups": [], "rounds": [], "clock": "perf_counter_ns around subprocess.run",
              "includes": "process startup/config/package preflight/stdlib/parse/fiber setup/execution/cleanup/process exit"}
    environment = os.environ.copy()
    # Keep ceilings deterministic rather than inheriting optional user limits.
    for name in ("SCR_MAX_STEPS", "SCR_MAX_VALUE_BYTES", "SCR_MAX_SCOPES", "SCR_MAX_SOURCE_BYTES", "SCR_MAX_OUTPUT_BYTES"):
        environment.pop(name, None)
    def save():
        (output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    save()
    for index in range(-2, args.rounds):
        cases = list(EXPECTED)
        if index % 2:
            cases.reverse()
        for case in cases:
            offset = index % len(MODES)
            order = MODES[offset:] + MODES[:offset]
            row = {"round": index, "case": case, "order": order, "values": {}}
            for mode in order:
                row["values"][mode] = measure(command(mode, baseline, candidate, config, sources[case], fixture), case, environment)
            report["warmups" if index < 0 else "rounds"].append(row)
            save()
        print("completed round", index, flush=True)
    for path, value in report["binary_hashes"].items():
        if digest(Path(path)) != value:
            raise ValueError("binary changed during timing")
    for path, value in report["source_hashes"].items():
        if digest(Path(path)) != value:
            raise ValueError("source changed during timing")
    report["summary"] = summarize(report["rounds"])
    report["complete"] = True
    save()
    print(json.dumps(report["summary"], indent=2))


if __name__ == "__main__":
    main()
