# Experimental CLI process benchmark

`bench.py` compares fresh processes from two frozen native release builds:
ordinary default features, and default features plus `experimental-fibers`.
Build both from the same source revision/compiler/target and freeze each before
the next build can replace its target-path executable. Follow repository native
validation and MACOSX_DEPLOYMENT_TARGET=15.0 on macOS. No builds/tests may overlap
recorded timing.

Four modes use identical script sources and checked stdout:

| Mode | Binary | Interpreter opt-in | Script uses fibers |
| --- | --- | --- | --- |
| default_sync | Ordinary | No | No |
| enabled_sync | Experimental | No | No |
| scoped_sync | Experimental | Yes | No |
| fiber | Experimental | Yes | Yes |

The startup fixture only echoes a checksum in every mode. Other workloads sum
32 CPU tasks, process 128 small JSON documents, or read a controlled 8 KiB binary
file 64 times. File operations remain blocking; fibers do not make them overlap.
These workloads contain no suspension or async transport. Pure tasks can use the
runtime's proven inline path. The scripts branch on the script argument `--fiber`;
this is separate from the interpreter option before the source path.

The clock surrounds `subprocess.run`, including process creation, machine config,
package preflight, standard-library registration, source loading/parsing, bounded
fiber group/stack setup when opted in, execution, cleanup and process exit. The
ordinary build and opt-in group controls distinguish these costs. Scoped startup
is an aggregate setup/control observation, not a measurement of the per-stack
10 µs budget. Neither fresh processes nor warmup imply a cold OS/filesystem cache.
Small differences can be startup noise; this diagnostic does not promote any
historical failed gate or override the roughly 1 µs public tiny-task surface cost.

Two warmup rounds and seven measured rounds rotate mode order and reverse case
order in alternating rounds. Every duration/result is retained. The report
includes median process milliseconds, all round-paired ratios and median ratios.
It records binary/source hashes and rejects changes during measurement. Controlled
INI settings disable mail and configured libraries; optional execution ceilings
are cleared in child environments. Default capabilities and native policies stay
in force. Memory and cold-disk behavior are not measured by this driver.

Validate fixtures using `fmt --check`, fiber-aware `check` and `run` with the
controlled input, then run with a new output directory:

```sh
python3 -B benchmarks/fibers/cli/bench.py --baseline FROZEN_DEFAULT --candidate FROZEN_EXPERIMENTAL --output NEW_REPORT_DIRECTORY --rounds 7
```

The driver creates its own INI and binary input. All fixtures require no public
endpoint, database server or user files. The file fixture requires the generated
`--input=<file>` argument when run manually. `results.json` distinguishes ordinary
compiled behavior, opted-in setup and actual public fiber calls. No commit,
publish, scheduler, timer or production I/O integration follows from these runs.


## Native macOS ARM64 observation

Seven measured rounds on macOS 27.0.1 ARM64, Rust 1.99.1, native target
`aarch64-apple-darwin` with MACOSX_DEPLOYMENT_TARGET=15.0 produced these process
medians. Both release builds used SQLite defaults; only the experimental build
added the fiber Cargo feature.

| Workload | Default sync ms | Enabled build, sync ms | Opt-in group, sync ms | Fiber calls ms | Fiber/default paired overhead |
| --- | ---: | ---: | ---: | ---: | ---: |
| Startup/checksum only | 5.716 | 5.727 | 6.117 | 6.159 | 6.85% |
| CPU, 32 tasks | 11.497 | 11.956 | 12.070 | 12.120 | 5.98% |
| Small JSON, 128 tasks | 6.190 | 6.029 | 6.411 | 8.358 | 34.01% |
| Local file reads, 64 tasks | 7.026 | 6.888 | 7.368 | 7.486 | 6.94% |

Overheads are medians of round-paired ratios; they are not computed from the
separately displayed process medians. The opted-in startup group adds roughly
0.4 ms to these medians. Enabled builds without the interpreter flag differ by
small amounts in either direction; seven warm-process rounds do not establish
zero overhead or an intrinsic speedup from compiling the feature.

These synchronous workloads show no fiber speedup. Small JSON tasks show a
larger penalty than the CPU/file cases; attribution to dispatch, ownership or
collection requires profiling rather than assuming one cause. There is no
suspension, scheduler or nonblocking adapter here. The earlier separate HTTP
experiment's overlapping-I/O benefit is not a claim about these workloads or
production CLI HTTP/database performance. Historical failed gates stay failed.

Local `target/fiber-cli/process/results.json` retains all 32 warmup and 112 measured
processes, exact stdout and hashes. Validation passed: 1,606 default and 1,636
all-feature native workspace tests, all-target/all-feature Clippy, runtime/CLI
dist checks, Rust 1.85 CLI all-target/all-feature checks, collection checks and
62 Python tests. Examples and fixtures pass fmt/check/run. Preserved `scripta`
and `scr` experimental commands run the lifecycle example; the ordinary binary
rejects the opt-in. Native macOS 15 baseline, Linux and Windows remain pending.
No commits, publishing or release packaging occurred.
