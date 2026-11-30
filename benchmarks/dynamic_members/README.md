# Dynamic member dispatch comparison

This separate suite compares 200,000 calls to a mutating counter method per batch:

- `direct`: a literal `one(1)` member call.
- `fixed`: look up `"one"` through a string variable on every call.
- `alternating`: select `"one"` or `"two"` from a two-element list every iteration,
  then look up and call that name at the same source location. The methods add one
  or twice their integer argument to the counter and return its new value.

PHP and Scripta use `$counter->$method(1)` for dynamic calls. Python uses
`getattr(counter, method)(1)` on every iteration; it does not pre-bind the method.
Each worker checksums both final state and accumulated return values. The driver
independently validates every batch, including warmups. These are dispatch-plus-work
benchmarks, not lookup-only measurements or an overall language ranking. The
standard comparison fixtures and published tables are unaffected.

## Measured comparison

Two independent runs on native macOS ARM64, each using the sampling protocol
below, produced these medians of the two run medians. Units are milliseconds per
200,000 calls; these execution timings include the loop and method body.

| Dispatch | PHP | Python | Scripta |
| --- | ---: | ---: | ---: |
| Direct | 7.92 | 39.30 | 26.63 |
| Fixed dynamic name | 11.62 | 48.31 | 67.05 |
| Alternating dynamic names | 15.37 | 55.12 | 113.88 |

The preserved pre-change Scripta binary measured 26.66 ms on the identical direct
fixture; paired differences were -0.6% and +0.4%, within sample variation. That does not establish a
direct-call performance change. Dynamic dispatch remains slower than both
references here: about 5.8 times PHP for fixed names and 7.4 times PHP for
alternating names. Compared with Python the gaps are about 1.4 and 2.1 times.
All checksums passed, and observed one-minute load stayed below 6 on eight logical
CPUs. PHP/Python were also measured before implementation. Runtime versions,
source/binary hashes, compiler, individual batches and failed attempts belong in
the local JSON evidence; this table is not a release-platform certification.

## Reproduce

From the workspace root, measure PHP and Python before implementing or building
a candidate:

```sh
python3 benchmarks/dynamic_members/run.py --output benchmarks/dynamic_members/evidence/references.json
```

Then build an optimized native Scripta using the pinned toolchain and the same
profile as a preserved pre-change binary. On Apple Silicon:

```sh
MACOSX_DEPLOYMENT_TARGET=15.0 cargo build -p scr-cli --bin scripta --release --locked --offline --target aarch64-apple-darwin
python3 benchmarks/dynamic_members/run.py --scripta target/aarch64-apple-darwin/release/scripta --baseline /path/to/preserved-scripta --output benchmarks/dynamic_members/evidence/candidate.json
```

The optional baseline runs the identical direct fixture only; it is not expected
to parse dynamic member syntax. Verify its revision and binary hash before use.
On other platforms choose their native target and executable path. No timings
establish release support for another platform.

Defaults are two warmup processes and seven measured processes per mode/runtime,
with three fresh-counter batches per process. Runtime order is shuffled using a
recorded seed. Results summarize the median of each process's three batch times,
then take the median across processes. Raw batches, process wall times, round
order, load observations, binary versions/hashes, revision, compiler, OS and source
hashes are saved. Whole-process launch/parsing time is recorded separately, never
subtracted. Execution times include counter construction, iteration, lookup,
method work and checksum assembly, and exclude final JSON encoding.

PHP uses `-n` with CLI OPcache, PHP JIT and PCRE JIT disabled. Python uses `-I`.
Inherited `SCR_*` options are removed. Builds/tests must finish before measurement;
the driver rejects runs when the one-minute load exceeds 75% of logical CPUs
before or after a worker, where load averages are available. Choose a new output
path for every attempt; failed reports are preserved too. Windows does not expose
this Unix load control, so its timing conditions require separate review.

Validate the checksum formulas, failure checks and available worker outputs:

```sh
SCRIPTA_DYNAMIC_BINARY=target/aarch64-apple-darwin/release/scripta python3 -m unittest discover -s benchmarks/dynamic_members -p 'test_*.py'
```
