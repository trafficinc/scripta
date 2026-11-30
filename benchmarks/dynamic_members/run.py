#!/usr/bin/env python3
"""Checked dynamic-dispatch comparison; optional Scripta and direct-call baseline."""
import argparse
from datetime import datetime, timezone
import importlib.util
import json
import math
import os
from pathlib import Path
import platform
import random
import shutil
import statistics
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parent
REPO = ROOT.parent.parent
MODES = ('direct', 'fixed', 'alternating')
spec = importlib.util.spec_from_file_location('comparison', ROOT.parent / 'comparison/run.py')
comparison = importlib.util.module_from_spec(spec)
spec.loader.exec_module(comparison)


def expected(mode, n):
    if mode != 'alternating':
        return [n, n * (n + 1) // 2]
    pairs, tail = divmod(n, 2)
    return [3 * pairs + tail, 3 * pairs * pairs + pairs + tail * (3 * pairs + 1)]


def validate(payload, mode, iterations, batches, wall_ms):
    times = payload['elapsed_ms']
    if (not isinstance(times, list) or len(times) != batches
            or any(type(t) not in (float, int) or not math.isfinite(t) or t < 0 for t in times)
            or not 0 < sum(times) <= wall_ms + 5):
        raise ValueError('invalid execution timings')
    checksums = payload['checksums']
    if (not isinstance(checksums, list) or len(checksums) != batches
            or any(not isinstance(c, list) or len(c) != 2 or any(type(v) is not int for v in c)
                   or c != expected(mode, iterations) for c in checksums)):
        raise ValueError('invalid dispatch checksum')
    return times


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--scripta')
    parser.add_argument('--baseline', help='Prior Scripta binary, direct calls only')
    parser.add_argument('--php', default='php')
    parser.add_argument('--python', default=sys.executable)
    parser.add_argument('--iterations', type=int, default=200000)
    parser.add_argument('--batches', type=int, default=3)
    parser.add_argument('--samples', type=int, default=7)
    parser.add_argument('--warmups', type=int, default=2)
    parser.add_argument('--seed', type=int, default=20261130)
    parser.add_argument('--max-load', type=float, default=max(1, (os.cpu_count() or 1) * 0.75))
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if (min(args.iterations, args.batches, args.samples) < 1 or args.warmups < 0
            or not math.isfinite(args.max_load) or args.max_load <= 0):
        parser.error('positive counts/load and nonnegative warmups required')
    if args.output.exists():
        parser.error('choose a new evidence filename')
    commands, unavailable = comparison.resolve_commands(args.scripta or '__not_requested__', args.php, args.python)
    if args.scripta is None:
        unavailable.pop('scripta', None)
    if args.baseline:
        path = shutil.which(args.baseline)
        if path is None:
            parser.error('baseline executable not found')
        commands['baseline'] = [path, 'run']
    if unavailable:
        parser.error(str(unavailable))
    report = {
        'status': 'running', 'suite': 'dynamic_members', 'date_utc': datetime.now(timezone.utc).isoformat(),
        'platform': platform.platform(), 'architecture': platform.machine(), 'logical_cpus': os.cpu_count(),
        'revision': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=REPO, text=True).strip(),
        'working_tree': subprocess.check_output(['git', 'status', '--short'], cwd=REPO, text=True),
        'compiler': subprocess.check_output(['rustc', '-vV'], cwd=REPO, text=True).strip(),
        'settings': {k: v for k, v in vars(args).items() if k != 'output'},
        'configuration': 'PHP -n, CLI OPcache/JIT and PCRE JIT off; Python -I; inherited SCR_* removed',
        'metrics': 'Execution: monotonic milliseconds per work() batch, including counter construction and loop/lookup/body/checksum assembly; excludes startup/parsing and final JSON. Whole-process time recorded separately; no startup subtraction.',
        'runtimes': {name: comparison.metadata(cmd) for name, cmd in commands.items()},
        'fixture_sha256': {p.name: comparison.sha(p) for p in sorted((ROOT / 'fixtures').iterdir()) if p.is_file()},
        'driver_sha256': comparison.sha(__file__), 'results': [], 'round_order': [], 'load_observations': [], 'observations': [],
    }
    def check_load():
        load = os.getloadavg()[0] if hasattr(os, 'getloadavg') else None
        report['load_observations'].append(load)
        if load is not None and load > args.max_load:
            raise RuntimeError(f'load {load:.2f} exceeds timing ceiling {args.max_load:.2f}')
    rng = random.Random(args.seed)
    try:
        for mode in MODES:
            selected = [name for name in commands if name != 'baseline' or mode == 'direct']
            observations = {name: [] for name in selected}
            for round_index in range(args.warmups + args.samples):
                order = selected.copy()
                rng.shuffle(order)
                report['round_order'].append([mode, round_index, order])
                for name in order:
                    check_load()
                    extension = {'php': 'php', 'python': 'py', 'scripta': 'scripta', 'baseline': 'scripta'}[name]
                    command = commands[name] + [str(ROOT / 'fixtures' / (mode + '.' + extension)), str(args.iterations), str(args.batches)]
                    start = time.perf_counter_ns()
                    child = subprocess.run(command, capture_output=True, env=comparison.environment(), timeout=120)
                    wall_ms = (time.perf_counter_ns() - start) / 1000000
                    check_load()
                    if child.returncode or child.stderr:
                        raise RuntimeError(f'{name}/{mode} failed: {child.stderr.decode(errors="replace")[:1000]}')
                    times = validate(json.loads(child.stdout), mode, args.iterations, args.batches, wall_ms)
                    report['observations'].append({'mode': mode, 'runtime': name, 'round': round_index,
                                                   'warmup': round_index < args.warmups,
                                                   'execution_ms': times, 'process_ms': wall_ms})
                    if round_index >= args.warmups:
                        observations[name].append({'execution_ms': times, 'process_ms': wall_ms})
            for name, values in observations.items():
                medians = [statistics.median(v['execution_ms']) for v in values]
                result = {'mode': mode, 'runtime': name, 'samples': values,
                          'median_execution_ms': statistics.median(medians),
                          'min_sample_median_ms': min(medians), 'max_sample_median_ms': max(medians)}
                report['results'].append(result)
                print(f'{mode:12} {name:9} {result["median_execution_ms"]:.3f} ms', flush=True)
            # Keep partial observations if a later workload is interrupted.
        report['status'] = 'complete'
    except BaseException as error:
        report.update(status='failed', error=str(error))
        raise
    finally:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        with args.output.open('x', encoding='utf-8') as output:
            json.dump(report, output, indent=2)
            output.write('\n')


if __name__ == '__main__':
    main()
