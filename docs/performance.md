# Performance

<!-- BEGIN LANGUAGE BENCHMARKS -->
| Benchmark | Work size | PHP (ms) | Python (ms) | Scripta (ms) |
| --- | --- | ---: | ---: | ---: |
| Numeric loop | 1,000,000 iterations | 48.008 | 107.490 | 32.997 |
| Recursive Fibonacci | fib(28), no memoization | 61.924 | 96.747 | 58.708 |
| List pipeline | 2,000 items × 200 passes | 55.909 | 63.188 | 54.557 |
| String concatenation | 100,000 × 8-byte appends | 849.085 | 39.776 | 24.271 |
| Dictionary operations | 256 keys; 40,960 updates; 128 copy-removals | 36.454 | 43.712 | 29.241 |
| Class dispatch | 200,000 method calls | 44.209 | 79.943 | 31.497 |
| Regex match | 20,000 matches attempted | 38.349 | 69.596 | 17.523 |
| JSON roundtrip | 20,000 encode/decode pairs | 53.104 | 156.141 | 51.745 |
| Function calls | 200,000 calls | 41.703 | 53.101 | 18.552 |
| File processing | 20,000 lines; 260,000 bytes | 38.372 | 76.864 | 23.617 |
| CSV → JSON | 10,000 quoted UTF-8 records | 48.734 | 100.849 | 38.961 |
| SQLite transaction | 10,000 inserts + aggregate query (in-memory) | 47.759 | 64.292 | 21.946 |
| Startup | Empty script | 35.425 | 32.370 | 6.847 |
<!-- END LANGUAGE BENCHMARKS -->

The table uses one complete local run at baseline revision `3fc5222`, with
15 samples after 3 warmups per workload/runtime. Times include process startup; lower is better. See the
[methodology](../benchmarks/comparison/README.md) for reproduction commands.
Raw samples, binary identities, compiler, and host details are retained locally
in ignored benchmark JSON files.
These are workload/API comparisons, not an overall language ranking or native
validation of other platforms.

A subsequent scalar-comprehension optimization uses an eight-slot operand stack
for expressions of at most eight instructions. A separate four-round comparison
reduces the large many-pass pipeline from 485.2 to 448.3 ms (7.6%) and the wide
pipeline from 486.6 to 445.7 ms (8.4%), leaving gaps of 1.73× and 1.70× against
PHP. Update-heavy and wide dictionaries change +1.5% and +1.0%; their roughly
3.9× PHP gaps remain open. These targeted measurements use immutable executable
aliases of equal length, crossed variant assignments, three warmups and seven
samples per round. They are separate from the baseline table above. All 75 CLI
workloads verify outputs; two initially noisy method controls show no slowdown
in independent four-round confirmations with 31 samples per round. Two campaigns
cover 33 callback shapes. Evidence is local to macOS ARM64; no other-platform
performance claim is made. Further slice-specific work remains deferred.


