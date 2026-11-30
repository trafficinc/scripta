# Performance

<!-- BEGIN LANGUAGE BENCHMARKS -->
| Benchmark | Work size | PHP (ms) | Python (ms) | Scripta (ms) |
| --- | --- | ---: | ---: | ---: |
| Numeric loop | 1,000,000 iterations | 49.441 | 114.002 | 34.376 |
| Recursive Fibonacci | fib(28), no memoization | 63.059 | 98.249 | 59.182 |
| List pipeline | 2,000 items × 200 passes | 54.385 | 62.543 | 32.828 |
| String concatenation | 100,000 × 8-byte appends | 872.165 | 42.493 | 25.309 |
| Dictionary operations | 256 keys; 40,960 updates; 128 copy-removals | 35.575 | 43.594 | 15.078 |
| Class dispatch | 200,000 method calls | 40.801 | 76.519 | 42.597 |
| Regex match | 20,000 matches attempted | 36.207 | 69.866 | 17.396 |
| JSON roundtrip | 20,000 encode/decode pairs | 49.066 | 147.573 | 49.946 |
| Function calls | 200,000 calls | 40.230 | 53.957 | 18.904 |
| File processing | 20,000 lines; 260,000 bytes | 37.654 | 78.755 | 24.355 |
| CSV → JSON | 10,000 quoted UTF-8 records | 46.404 | 95.436 | 38.384 |
| SQLite transaction | 10,000 inserts + aggregate query (in-memory) | 44.656 | 61.208 | 21.377 |
| Startup | Empty script | 32.544 | 29.820 | 6.332 |
<!-- END LANGUAGE BENCHMARKS -->

The table uses a complete local working-tree run based on revision `fe9e31f`,
with four matched rounds of seven samples after three warmups per workload/runtime.
Values are medians of round medians and include process startup; lower is better. See the
[methodology](../benchmarks/comparison/README.md) for reproduction commands.
Raw samples, binary identities, compiler, and host details are retained locally
in ignored benchmark JSON files.
These are workload/API comparisons, not an overall language ranking or native
validation of other platforms.




