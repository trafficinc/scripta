# Same-process ordinary-layout diagnostic

This follow-up tests whether process state and batch order explain variability in
the failed ordinary-layout gate. It changes the benchmark harness, not the core
fiber implementation. The existing failed reports and frozen public control stay
intact. Results from this diagnostic cannot automatically promote production
integration or replace the agreed 5% execution / 10 µs setup budgets.

Each paired process prepares one ordinary-layout Runtime, one bounded fiber
session, the existing fixture and one captured native callback. A shared flag
selects ordinary invocation or the complete create/start/release path. Selection
happens before starting each batch timer. Both modes read the same callback flag;
invocation, result checking and fiber bookkeeping remain inside timing.

Within a process, batches alternate A-first and B-first. Five pairs warm up both
modes; the next 51 pairs retain both durations and their order. The three process
configurations are:

| Mode | A | B | Initial warmup order |
| --- | --- | --- | --- |
| paired | Direct | Fiber | A then B |
| paired_reverse | Direct | Fiber | B then A |
| paired_aa | Direct | Direct | A then B |

Post-batch checks run outside the timer and require the parent world, root cursor,
empty caller stack and released child admission. Final checks cover exact output,
borrowed/owned task counts, ownership transfers and scope reclamation. The paired
diagnostic accepts the eight synchronous fixtures; explicit suspension workloads
remain in the existing isolated-mode worker.

The interpreter/session/caches stay warm across both modes. This differs from
separate processes and can change allocator/cache behavior. The callback's dynamic
flag also differs from the previous fixed-mode closure. Those differences are
part of the diagnostic scope, not a production optimization or a cheaper lifecycle.
The direct/direct A/A process and order-specific summaries expose bias instead of
subtracting it from the results.

## Reproduce

Prepare a new copied package using [the ordinary-layout workflow](native-layout.md).
Use the pinned compiler, native target and macOS deployment setting required by
AGENTS.md. Build/test/lint before timing. The generated executable's library must
retain ordinary layout; no production feature or API is enabled.

```sh
target/NEW_COPY/target/TARGET/release/scripta-native-world-probe paired_smoke
python3 -B benchmarks/fibers/world/paired_run.py --worker FROZEN_PAIRED_WORKER --worker-receipt PAIRED_BUILD.json --prepared target/NEW_COPY --control FROZEN_PUBLIC_CONTROL --control-receipt PUBLIC_BUILD.json --output NEW_DIAGNOSTIC.json --rounds 9
```

Windows executables use `.exe`. The smoke mode checks all three configurations
for all eight cases, in ordinary library layout, with both pair orders. Debug/dist
binary tests call the same smoke path. Copied library regression tests continue
to run separately with their existing test instrumentation.

The Python driver validates fixture/worker/source identities, exact pair count
and ordering, task/transfer accounting, output and Runtime size/alignment against
the frozen public control. Case order reverses and process-mode order rotates.
Two external control processes per case provide the same frozen A/A comparison
used previously. Each round also records the existing stack setup measurement.
Do not overlap timing with builds, tests or profilers; output paths must be new.

Reports retain all pairs, per-process median paired ratios, ratios of medians,
A-first/B-first subsets, both initial-order configurations and internal/external
A/A controls. These estimators are reported separately. No favorable subset,
outlier removal or pooled result replaces the historical gate. Public comparisons
still cross process boundaries and retain that source of variability.

## Native observations

On macOS 27.0.1 ARM64 with Rust 1.99.1, nine rounds show tiny-task median paired
overhead of **5.09%** in `paired` and **5.49%** in `paired_reverse`. Ratios of
process medians give 5.08% and 5.54% respectively. Startup A-first/B-first subsets
remain above 5% in both configurations. Internal direct/direct A/A is -0.25%
for startup; all eight internal A/A case medians are within 0.25% of parity.
The other seven real-fiber case medians remain below 3.19% in both configurations.

The external startup comparisons are smaller: fiber versus public control is
1.80% and 2.64%, while paired direct is about 2–3% below that external control.
External comparisons remain separate from the within-process ratios. They cannot
be used to dismiss the relative fiber cost or clear the existing failed gate.
External A/A median differences reach 1.12% across the eight workloads. Stack
setup is 2.41 µs median per stack, inside the unchanged 10 µs budget.

Pairing produces more consistent relative observations, but does not prove the
entire remaining cost is one function or that all run-to-run noise is removed.
For example, calls show some A-first/B-first differences. All pair durations,
orders, process configurations, external controls and setup observations remain
under `target/fiber-paired`; no samples or unfavorable configurations are removed.
Negative ratios do not establish speedups.

The diagnostic supports a small remaining lifecycle cost in the tiny case.
Keep production integration stopped. A next implementation change should target
one measured lifecycle cost and rerun the retained acceptance workflow alongside
this paired diagnostic. Scheduler, timers, event loop and I/O remain deferred;
persistent scaling/retention, stdlib resources, stack safety and other native
platforms are not established here.

Debug/dist validation each passes 513 copied runtime tests, two ordinary-library
binary smoke tests and two doctests. Optimized unpaired and paired smoke modes
pass. Clippy for all targets/features, Rust 1.85 compilation, feature-disabled
library compilation, formatting, locked metadata and 52 Python tests pass.
Production runtime sources and the core prototype algorithm are unchanged;
full production workspace checks and the native CLI build were not repeated.
