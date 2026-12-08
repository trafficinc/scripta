# Experimental fiber examples

These scripts require a CLI built with `--features experimental-fibers` and an
explicit `run --experimental-fibers <file>` opt-in. The compatible `scr` command
works identically. See [build and usage](../../docs/experimental-fibers.md#command-line-trials).
Ordinary runs do not register fibers even when the build feature is enabled.

- `lifecycle.scripta`: suspend with 7, resume with 35 and return 42.
- `errors.scripta`: propagate ArithmeticError through resume, preserve a failed
  assignment and inspect the failed status.
- `cancellation.scripta`: cancel and close a suspended handle, then reject stale
  resume. Cancellation may bypass script finally; host frames unwind.

For each file, use `fmt --check <file>`, `check --experimental-fibers <file>` and
`run --experimental-fibers <file>`. The examples need no network or external
services. They do not add a scheduler, timers or nonblocking standard-library I/O.
