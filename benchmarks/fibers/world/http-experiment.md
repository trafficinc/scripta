# Local HTTP fiber experiment

This isolated experiment compares the current private fiber prototype with
synchronous Scripta invocation. It does not add a production HTTP API, scheduler,
event loop, timer API, dependency or CLI feature. The existing 5% execution and
10 µs stack-setup review gates remain unchanged. Throughput evidence here does
not replace the tiny-task acceptance report.

`native_http.rs` runs identical script functions and validates every returned
result. `http_bench.py` supplies a loopback-only HTTP/1.1 fixture with controlled
0, 5 and 20 ms response delays. Each workload completes 32 requests, testing
concurrency limits of 1, 4, 8 and 16. Three modes separate the mechanisms:

- `sync`: ordinary invocation with blocking sockets, one request at a time.
- `fiber_blocking`: actual fiber handles with blocking sockets, one request at a
  time regardless of the configured admission capacity.
- `fiber`: actual owned fibers with nonblocking reads/writes. A reentrant native
  adapter suspends on WouldBlock, and an explicit parent driver resumes pending
  tasks after a 200 µs polling sleep. There is one Scripta execution thread and
  no client I/O worker pool. The process also has its waiting main thread.

This is a polling demonstration, not an OS readiness reactor. The local Python
server uses threads to permit overlapping responses; its memory/CPU is excluded
from client process measurements. No public endpoint or simulated client-side
I/O delay is used. The HTTP path uses the real owned/suspending fiber path, while
the CPU workload may use the prototype's proven inline path. Exact ownership,
suspension and world-transfer counts are checked.

Connections to the local server are established before workload timing in every
mode. Setup timing includes runtime initialization, prepared stack allocation
for fiber modes, all 32 connections and fixture/native registration. Workload
elapsed time includes task admission/invocation, request writing/reading, result
validation, closing handles and execution cleanup. Setup-plus-work timing is
also reported. Neither measure includes launching the process or starting the
server; separate `time -l` process timing includes process startup.

Latency percentiles measure active request start through completion, including
its fiber lifecycle. They exclude time queued behind the configured concurrency
limit. Throughput uses all 32 requests divided by total workload elapsed time.
CPU work uses the same sum of 0 through 9,999 for all modes, with exact results
checked. Fibers do not parallelize CPU execution in this experiment.

The launcher rotates mode order across three rounds and reverses case order in
alternate rounds. All raw runs and the warmup runs are retained. Native macOS
`/usr/bin/time -l` records peak client RSS in bytes, including startup/setup and
all stacks touched during the process lifetime. Reserved fiber-stack bytes are
reported separately: 1 MiB times concurrency, which is not equivalent to RSS.
The 2 MiB execution-thread stack is common to every mode. CPU process timing has
coarse resolution for short workloads. No builds/tests/sampling run concurrently
with recorded performance runs.

Before timing, debug and optimized correctness runs exercise normal/fragmented
responses, exact 16,384-byte responses, plus-one response-limit failures, bad
bodies, truncation and request timeouts in all three modes, CPU results, and
interruption with four suspended HTTP tasks. Errors are explicit; runtime
assertions verify root-only admission, no parked cursors and scope reclamation
after success, failure and interruption. Connections live on fiber stacks with
no RefCell borrow across suspension and are dropped on unwind.

Prepare a new copied ordinary-layout package with `prepare_native.py`, then run
repository-appropriate native tests and build its optimized worker. Freeze that
worker and its source receipt before measuring. On macOS, with output paths that
do not exist:

```sh
python3 -B benchmarks/fibers/world/http_bench.py --worker WORKER --output NEW_SMOKE.json --smoke
python3 -B benchmarks/fibers/world/http_bench.py --worker WORKER --output NEW_BENCHMARK.json --rounds 3
```

Loopback sockets and native memory counters may require sandbox approval. The
launcher preserves worker hashes and raw responses/counts; previous failed
correctness attempts remain separate. Reports belong in local `target/` outputs.
This experiment does not validate TLS, cURL integration, DNS/connect overlap,
databases, cancellation of production resources, production hosting, scaling
beyond 16 tasks or another operating system.


## Observed results

On native macOS 27.0.1 ARM64 with Rust 1.99.1, three rotated rounds complete all
32 requests with 20 ms configured server delay as follows. Times are medians of
workload elapsed time; speedups are medians of round-paired ratios.

| Concurrency | Synchronous ms | Blocking fibers ms | Nonblocking fibers ms | Speedup |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 775.95 | 770.98 | 744.08 | 1.04x |
| 4 | 762.39 | 761.76 | 186.93 | 4.06x |
| 8 | 766.95 | 776.76 | 97.22 | 7.94x |
| 16 | 769.37 | 769.46 | 48.73 | 15.75x |

At concurrency 16, setup-plus-work speedup is 13.68x. The fixture observes exactly
16 overlapping requests in each delayed fiber round, versus one for both
blocking modes. Median client peak RSS is 3.72 MiB versus 2.72 MiB synchronous;
16 MiB reserved stack address space is separate from RSS. Active-request p50/p95
is 22.42/25.67 ms for fibers versus 24.40/26.20 ms synchronous. Scheduling/timer
coalescing adds latency beyond the configured delay; the concurrency-one result
does not establish that fibers make the server's individual responses faster.

At 5 ms configured delay/concurrency 16, workload speedup is 13.51x, or 9.41x
including setup. With zero configured delay/concurrency one, polling is about
2.76x slower by median paired ratio (8.72 ms versus 3.16 ms workload medians).
Higher-concurrency zero-delay throughput differences are small/noisy and active
request latency can worsen. CPU work shows no consistent speedup; paired median
overhead is roughly 0.1–1.5% across capacities, with a retained 1.586x speedup
outlier in one concurrency-one CPU round. Three short diagnostic rounds do not
establish a precise CPU overhead bound or clear the original tiny-task gate.

Debug and dist each pass 516 runtime tests, three binary smoke tests and two
doctests. All-target/all-feature Clippy, Rust 1.85 and feature-disabled checks,
formatting and 60 Python tests pass. Both debug and optimized workers pass all
25 end-to-end correctness cases. Native-filtered locked metadata passes;
unfiltered offline metadata could not fetch uncached Windows-only dependencies.
Production/core source and root lockfile remain unchanged. Production workspace
checks and CLI rebuilding were not repeated. Native macOS 15 baseline, Linux
and Windows remain pending. Nothing was committed or published.

Raw runs, failed correctness attempts, validation commands, prepared-source
receipts, preserved worker and review are retained in local
`target/fiber-http-experiment/`. The 5% execution threshold and its previous
failed result are unchanged. The evidence supports the usefulness of I/O overlap
through the prototype; it does not establish production readiness.
