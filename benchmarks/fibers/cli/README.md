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

## JSON scaling and native sampling

`json_profile.py` keeps the acceptance driver and its workloads unchanged. It
runs 128, 1,024 and 4,096 tasks against exact 32-byte, 4-KiB and 64-KiB JSON
inputs. Each task decodes its input and reads the `answer` map key. Both direct
and fiber modes use the interpreter opt-in, paying the same group setup; only
the fiber mode creates, starts and closes handles. Input loading and process
startup are included. All stdout checksums must match the task count.

```sh
python3 -B benchmarks/fibers/cli/json_profile.py --worker FROZEN_CANDIDATE --reference FROZEN_PRE_CHANGE --output NEW_SCALE_DIRECTORY --rounds 7
```

The optional reference interleaves four modes on identical sources and inputs,
rotating order and reversing case order between rounds. Two warmup rounds are
excluded from medians. Reports retain raw timings, paired ratios, source/binary
hashes and current checkout/compiler/platform information. Build provenance for
frozen workers must be recorded separately; the current compiler need not be the
one that produced an arbitrary supplied worker. Use native matching builds and
keep builds/tests separate from timing. These process measurements do not isolate
per-stack setup or prove an asynchronous I/O benefit.

On native macOS, `--sample direct` or `--sample fiber` instead captures a three
second `/usr/bin/sample` trace. Sampling may require host permission. A four
million task hold must stay alive throughout sampling; these are diagnostic
stack samples, never comparable timings. The worker must finish with its exact
checksum. Raw traces and sampling commands remain in the selected output
directory. Sampling and timing reports remain separate.

The subsequent native profile found 1,898 of 2,318 main-thread samples inside
`Environments::collect` in the pre-change fiber hold (about 82% inclusive), and
none in the direct hold. The old JSON task's index read forced an owned stack,
whose task completion collects environments. The focused candidate admits
list/map index reads only when both operands pass the existing bounded
non-suspension proof. It retains native binding revalidation and owned-stack
fallback for unknown/suspending operands; collection policy is unchanged.
These samples describe the held workload, not a general GC percentage for Scripta.

The candidate's held fiber run recorded 0 of 2,113 main-thread samples in
collection, with the proven inline invocation visible. Old and new holds have
different task counts and supply attribution, not comparable durations.

Seven measured scaling rounds interleaved the preserved old and new experimental
workers on identical inputs, after two warmup rounds. Selected paired medians:

| Tasks | JSON bytes | Old fiber/scoped-direct | New fiber/scoped-direct | New/old fiber |
| --- | ---: | ---: | ---: | ---: |
| 128 | 32 | 1.267 | 1.030 | 0.815 |
| 4,096 | 32 | 5.747 | 1.339 | 0.240 |
| 4,096 | 4,096 | 4.379 | 1.284 | 0.296 |
| 4,096 | 65,536 | 1.677 | 1.080 | 0.648 |

At 4,096 small-payload tasks, added cost fell to about 1.1 µs/task from roughly
15 µs/task. That fiber workload is 76% faster than the previous fiber build and
still 34% slower than scoped synchronous execution. The full nine-case sweep
retains 252 measured processes and 72 warmups. Apparent fiber speedups in the
128-task larger-payload cells are process noise; these runs establish no
synchronous or asynchronous I/O speedup.

The unchanged seven-round CLI driver observed new fiber/default paired overheads
of 9.81% startup, 8.77% CPU, 6.18% JSON and 2.10% file. The earlier 34.01% JSON
observation is from a separate run; use the interleaved scaling ratios for paired
old/new improvement. One initial direct scaling control was +5.2%. A subsequent
21-round confirmation used the original driver with the old experimental binary
as its baseline, without interpreter opt-in. Ordinary new/old paired changes
were +0.79% startup, +0.08% CPU, +0.98% JSON and -0.52% file. These diagnostics
support no sustained ordinary-path regression above 5%; they do not establish
zero overhead or promote historical gates. All initial observations are retained.

`target/fiber-json-optimization/` contains build hashes, all timing/sample reports,
validation commands/logs and `review.md`. The source revision is
`b4b3733e35522d7b621fb11905d95d293b29cd8d` plus the recorded working-tree change.
Validation passed: 1,606 default and 1,640 all-feature workspace tests, 619 optimized
runtime tests, all-target/all-feature Clippy, Rust 1.85 CLI checks, collection
checks, formatting, 64 Python tests and 53 fixture checks, including LF/CRLF and
both command names. Existing external-fixture ignores remain unchanged. This is
native macOS 27.0.1 ARM64 evidence; native macOS 15, Linux and Windows remain
pending. Fibers remain experimental and default-off. No commits or publication.
