#!/usr/bin/env python3
"""JSON scaling and native samples, separate from unchanged CLI acceptance controls."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import statistics
import subprocess
import sys
import time

COUNTS = (128, 1024, 4096)
SIZES = (32, 4096, 65536)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def source(count):
    return '''function task($input) {
    $row = Json::decode($input);
    return $row["answer"];
}
$input = File::read(Cli::option("input"));
$total = 0;
for ($n = 0; $n < COUNT; $n += 1) {
    if (Cli::has("fiber")) {
        $fiber = Fiber::create(task);
        $event = Fiber::start($fiber, [$input]);
        $total += $event[1];
        Fiber::close($fiber);
    } else {
        $total += task($input);
    }
}
echo str($total) . "\\n";
'''.replace('COUNT', str(count))


def payload(size):
    base = '{"answer":42,"padding":""}'
    if size < len(base):
        raise ValueError("payload too small")
    return base.replace('"padding":""', '"padding":"' + 'x' * (size - len(base)) + '"').encode()


def environment():
    env = os.environ.copy()
    for key in ("SCR_MAX_STEPS", "SCR_MAX_VALUE_BYTES", "SCR_MAX_SCOPES", "SCR_MAX_SOURCE_BYTES", "SCR_MAX_OUTPUT_BYTES"):
        env.pop(key, None)
    return env


def command(worker, config, script, data, fiber):
    args = [str(worker), f"--config={config}", "run", "--experimental-fibers", str(script), f"--input={data}"]
    if fiber:
        args.append("--fiber")
    return args


def validate(run, count):
    if run.returncode or run.stderr or run.stdout != f"{42 * count}\n":
        raise ValueError(f"unexpected JSON result: {run.returncode}, {run.stdout!r}, {run.stderr!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--reference", type=Path, help="interleave a preserved pre-change worker")
    parser.add_argument("--rounds", type=int, default=7)
    parser.add_argument("--sample", choices=("direct", "fiber"))
    args = parser.parse_args()
    if args.rounds < 3:
        parser.error("at least three rounds")
    if args.sample and args.reference:
        parser.error("reference comparisons require timing mode")
    worker, output = args.worker.resolve(), args.output.resolve()
    reference = args.reference.resolve() if args.reference else None
    output.mkdir(parents=True, exist_ok=False)
    config = output / "scripta.ini"
    config.write_text("[scripta]\nschema_version=1\n")
    report = {"protocol": "fiber_json_profile_v1", "worker": str(worker), "worker_sha256": digest(worker),
              "driver_sha256": digest(Path(__file__)), "complete": False, "rounds": [], "warmups": [],
              "decision": "DIAGNOSTIC_NO_GATE_PROMOTION", "sample": args.sample,
              "clock": "perf_counter_ns around subprocess.run",
              "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
              "compiler": subprocess.check_output(["rustc", "-vV"], text=True),
              "native_platform": platform.platform() + " " + platform.machine()}
    if reference:
        report.update(reference=str(reference), reference_sha256=digest(reference))
    def save():
        (output / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    save()
    if args.sample:
        if sys.platform != "darwin":
            parser.error("sampling requires native macOS")
        # A long hold must outlast sampling even when the inline path is fast.
        # These holds are diagnostics, never acceptance timings.
        count = 4_000_000
        script, data = output / "hold.scripta", output / "input.json"
        script.write_text(source(count))
        data.write_bytes(payload(32))
        run_args = command(worker, config, script, data, args.sample == "fiber")
        report.update(command=run_args, count=count, payload_bytes=32)
        try:
            with subprocess.Popen(run_args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=environment()) as child:
                try:
                    time.sleep(0.15)
                    sample_args = ["/usr/bin/sample", str(child.pid), "3", "1", "-mayDie", "-file", str(output / "sample.txt")]
                    sampled = subprocess.run(sample_args, capture_output=True, text=True, timeout=30)
                    report.update(sample_command=sample_args, sample_exit=sampled.returncode,
                                  sample_stdout=sampled.stdout, sample_stderr=sampled.stderr)
                    if sampled.returncode:
                        raise RuntimeError("native sampling failed; see sample_stderr")
                    if child.poll() is not None:
                        raise RuntimeError("worker exited before sampling finished; increase the hold")
                    stdout, stderr = child.communicate(timeout=90)
                    validate(subprocess.CompletedProcess(run_args, child.returncode, stdout, stderr), count)
                    report.update(worker_stdout=stdout, worker_stderr=stderr, worker_exit=child.returncode,
                                  sample_sha256=digest(output / "sample.txt"))
                finally:
                    if child.poll() is None:
                        child.kill()
                        child.communicate()
        finally:
            save()
    else:
        scripts, inputs = {}, {}
        for count in COUNTS:
            scripts[count] = output / f"tasks-{count}.scripta"
            scripts[count].write_text(source(count))
        for size in SIZES:
            inputs[size] = output / f"bytes-{size}.json"
            inputs[size].write_bytes(payload(size))
        report["source_hashes"] = {str(p): digest(p) for p in [*scripts.values(), *inputs.values()]}
        cases = [(count, size) for count in COUNTS for size in SIZES]
        for index in range(-2, args.rounds):
            for count, size in (cases if index % 2 == 0 else list(reversed(cases))):
                modes = [("direct", worker, False), ("fiber", worker, True)]
                if reference:
                    modes += [("before_direct", reference, False), ("before_fiber", reference, True)]
                shift = (index + count.bit_length() + size.bit_length()) % len(modes)
                modes = modes[shift:] + modes[:shift]
                order = [name for name, _, _ in modes]
                values = {}
                for name, binary, fiber in modes:
                    run_args = command(binary, config, scripts[count], inputs[size], fiber)
                    start = time.perf_counter_ns()
                    run = subprocess.run(run_args, capture_output=True, text=True, env=environment(), timeout=60)
                    elapsed = time.perf_counter_ns() - start
                    validate(run, count)
                    values[name] = {"elapsed_ns": elapsed, "command": run_args, "stdout": run.stdout}
                row = {"round": index, "tasks": count, "payload_bytes": size, "order": order, "values": values}
                report["warmups" if index < 0 else "rounds"].append(row)
                save()
            print("completed round", index, flush=True)
        report["summary"] = []
        for count, size in cases:
            rows = [r["values"] for r in report["rounds"] if r["tasks"] == count and r["payload_bytes"] == size]
            ratios = [r["fiber"]["elapsed_ns"] / r["direct"]["elapsed_ns"] for r in rows]
            report["summary"].append({"tasks": count, "payload_bytes": size,
                "median_ms": {m: statistics.median(r[m]["elapsed_ns"] for r in rows) / 1e6 for m in ("direct", "fiber")},
                "round_ratios": ratios, "median_ratio": statistics.median(ratios),
                "median_added_ns_per_task": statistics.median((r["fiber"]["elapsed_ns"] - r["direct"]["elapsed_ns"]) / count for r in rows)})
            if reference:
                report["summary"][-1].update(
                    before_median_ratio=statistics.median(r["before_fiber"]["elapsed_ns"] / r["before_direct"]["elapsed_ns"] for r in rows),
                    after_before_fiber_ratio=statistics.median(r["fiber"]["elapsed_ns"] / r["before_fiber"]["elapsed_ns"] for r in rows),
                    after_before_direct_ratio=statistics.median(r["direct"]["elapsed_ns"] / r["before_direct"]["elapsed_ns"] for r in rows))
        for path, value in report["source_hashes"].items():
            if digest(Path(path)) != value:
                raise ValueError("fixture changed during profiling")
    if digest(worker) != report["worker_sha256"]:
        raise ValueError("worker changed")
    if reference and digest(reference) != report["reference_sha256"]:
        raise ValueError("reference worker changed")
    report["complete"] = True
    save()


if __name__ == "__main__":
    main()
