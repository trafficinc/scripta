#!/usr/bin/env python3
"""Public fiber suspension timings, followed by isolated cleanup/RSS probes."""
import argparse
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import platform
import queue
import statistics
import subprocess
import sys
import threading

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "benchmarks"))
from memory_soak import current_rss

CONFIGS = [(width, chunk, {0: 256, 100: 64, 10000: 4}[chunk], order, 0)
           for width, order in ((1, "fifo"), (4, "fifo"), (4, "reverse"), (4, "rotate"), (16, "rotate"))
           for chunk in (0, 100, 10000)] + [(16, 0, 256, "rotate", 256)]
STAGES = ["before", "parked", "after_1", "after_32", "after_64", "after_96", "after_128", "dropped"]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def validate_timing(row, config):
    if row.get("protocol") != "public_suspend_v1" or row.get("debug_assertions") is not False:
        raise ValueError("requires a release public suspension worker")
    if tuple(row[k] for k in ("width", "chunk", "cycles", "order", "registry")) != config:
        raise ValueError("wrong timing configuration")
    rows = row["rows"]
    if len(rows) != 18 or {(r["sample"], r["fiber"]) for r in rows} != {(i, f) for i in range(9) for f in (False, True)}:
        raise ValueError("missing/duplicate paired observations")
    if any(type(r[k]) is not int or r[k] < 0 for r in rows for k in ("execution_ns", "setup_ns", "cleanup_ns")):
        raise ValueError("invalid phase duration")
    if any(r["execution_ns"] == 0 or (r["fiber"] and (r["setup_ns"] == 0 or r["cleanup_ns"] == 0)) for r in rows):
        raise ValueError("missing execution or fiber phase duration")
    return [next(r["execution_ns"] for r in rows if r["sample"] == i and r["fiber"]) /
            next(r["execution_ns"] for r in rows if r["sample"] == i and not r["fiber"])
            for i in range(2, 9)]


def validate_memory_point(row, index):
    stage = STAGES[index]
    expected = 0 if stage in ("before", "parked") else (2048 if stage == "dropped" else int(stage.split("_")[1]) * 16)
    if row.get("protocol") != "public_suspend_memory_v1" or row.get("checkpoint") != stage or row.get("drops") != expected:
        raise ValueError("memory checkpoint order/resource cleanup mismatch")


def memory(worker, mode):
    child = subprocess.Popen([str(worker), "suspend", "memory", mode], stdin=subprocess.PIPE,
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    messages = queue.Queue()
    def read():
        try:
            for line in child.stdout:
                messages.put(line)
        finally:
            messages.put(None)
    thread = threading.Thread(target=read, daemon=True)
    thread.start()
    points = []
    try:
        for index in range(len(STAGES)):
            line = messages.get(timeout=60)
            if line is None:
                raise ValueError("memory worker exited early")
            row = json.loads(line)
            validate_memory_point(row, index)
            row["rss_bytes"] = current_rss(child.pid)
            points.append(row)
            child.stdin.write("continue\n")
            child.stdin.flush()
        final = json.loads(messages.get(timeout=60))
        if final != {"protocol": "public_suspend_memory_v1", "complete": True, "groups": 128, "width": 16, "resource_drops": 2048}:
            raise ValueError("incomplete memory resource receipt")
        child.wait(timeout=60)
        stderr = child.stderr.read()
        if child.returncode or stderr or messages.get(timeout=60) is not None:
            raise ValueError(f"memory worker failed: {stderr}")
        return {"mode": mode, "checkpoints": points, "receipt": final, "exit_code": child.returncode}
    finally:
        if child.poll() is None:
            child.kill()
        child.wait()
        thread.join(timeout=5)
        child.stdout.close()
        child.stderr.close()
        child.stdin.close()


def summarize(rows):
    result = []
    for config in CONFIGS:
        group = [r for r in rows if tuple(r["config"]) == config]
        if not group:
            raise ValueError("missing configuration")
        ratios, added, direct, fiber, starts, finishes = [], [], [], [], [], []
        count = config[0] * config[2]
        for r in group:
            ratios += validate_timing(r["result"], config)
            samples = r["result"]["rows"]
            for i in range(2, 9):
                d = next(s for s in samples if s["sample"] == i and not s["fiber"])
                f = next(s for s in samples if s["sample"] == i and s["fiber"])
                direct.append(d["execution_ns"] / count)
                fiber.append(f["execution_ns"] / count)
                added.append((f["execution_ns"] - d["execution_ns"]) / count)
                starts.append(f["setup_ns"] / config[0])
                finishes.append(f["cleanup_ns"] / config[0])
        ratio = statistics.median(ratios)
        result.append({"config": config, "pairs": len(ratios), "paired_ratios": ratios,
                       "median_ratio": ratio, "over_5_percent": ratio > 1.05,
                       "direct_ns_per_step": statistics.median(direct), "fiber_ns_per_cycle": statistics.median(fiber),
                       "added_ns_per_cycle": statistics.median(added),
                       "create_start_ns_per_fiber": statistics.median(starts),
                       "complete_close_ns_per_fiber": statistics.median(finishes)})
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=7)
    parser.add_argument("--memory-only", action="store_true")
    args = parser.parse_args()
    if args.rounds < 3:
        parser.error("at least three rounds")
    worker, output = args.worker.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    sources = [ROOT / "crates/scr-runtime/examples/fiber_api_bench.rs",
               ROOT / "crates/scr-runtime/examples/fiber_api_bench/suspension.rs", Path(__file__).resolve()]
    report = {"protocol": "public_suspend_report_v1", "complete": False,
              "time_utc": datetime.now(timezone.utc).isoformat(),
              "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
              "compiler": subprocess.check_output(["rustc", "-vV"], text=True), "platform": platform.platform(),
              "worker": str(worker), "worker_sha256": digest(worker),
              "source_hashes": {str(p): digest(p) for p in sources},
              "execution_review_threshold_percent": 5, "stack_setup_budget_ns": 10000,
              "production_integration_authorized": False, "rounds": [], "setup": [], "memory": []}
    def save():
        (output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    save()
    if not args.memory_only:
        for index in range(args.rounds):
            for config in (CONFIGS if index % 2 == 0 else list(reversed(CONFIGS))):
                command = [str(worker), "suspend", "timing", *map(str, config)]
                run = subprocess.run(command, capture_output=True, text=True, timeout=120)
                if run.returncode or run.stderr:
                    raise ValueError(f"timing worker failed: {run.stderr}")
                value = json.loads(run.stdout)
                validate_timing(value, config)
                report["rounds"].append({"round": index, "config": config, "command": command, "result": value})
                save()
            run = subprocess.run([str(worker), "suspend", "setup"], capture_output=True, text=True, check=True, timeout=60)
            if run.stderr:
                raise ValueError(run.stderr)
            row = json.loads(run.stdout)
            if row["protocol"] != "public_suspend_setup_v1" or row["stack_bytes"] != 2097152 or row["warmup_allocations"] != 32:
                raise ValueError("wrong stack setup probe")
            for key in ("raw_stack_ns", "representative_prepared_ns"):
                if len(row[key]) != 144 or any(type(n) is not int or n <= 0 for n in row[key]):
                    raise ValueError("incomplete stack allocation observations")
            report["setup"].append(row)
            save()
            print("completed timing round", index, flush=True)
        report["summary"] = summarize(report["rounds"])
        report["decision"] = "STOP_FOR_REVIEW" if any(r["over_5_percent"] for r in report["summary"]) else "WITHIN_PROVISIONAL_EXECUTION_THRESHOLD"
        report["setup_summary"] = {key: statistics.median(n for r in report["setup"] for n in r[key][32:])
                                   for key in ("raw_stack_ns", "representative_prepared_ns")}
    else:
        for mode in ("complete", "cancel", "teardown", "interrupt"):
            report["memory"].append(memory(worker, mode))
            save()
            print("completed memory", mode, flush=True)
        report["decision"] = "MEMORY_DIAGNOSTIC_NO_GATE_PROMOTION"
    for path, expected in report["source_hashes"].items():
        if digest(Path(path)) != expected:
            raise ValueError("source changed during measurement")
    if digest(worker) != report["worker_sha256"]:
        raise ValueError("worker changed during measurement")
    report["complete"] = True
    save()


if __name__ == "__main__":
    main()
