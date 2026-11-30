# Performance

<!-- BEGIN LANGUAGE BENCHMARKS -->
| Benchmark | Work size | PHP (ms) | Python (ms) | Scripta (ms) |
| --- | --- | ---: | ---: | ---: |
| Numeric loop | 1,000,000 iterations | 47.199 | 106.683 | 32.281 |
| Recursive Fibonacci | fib(28), no memoization | 61.400 | 95.616 | 56.814 |
| List pipeline | 2,000 items × 200 passes | 56.483 | 66.713 | 34.661 |
| String concatenation | 100,000 × 8-byte appends | 838.768 | 39.667 | 23.736 |
| Dictionary operations | 256 keys; 40,960 updates; 128 copy-removals | 35.460 | 43.037 | 17.551 |
| Class dispatch | 200,000 method calls | 40.331 | 75.109 | 30.155 |
| Regex match | 20,000 matches attempted | 35.575 | 64.761 | 16.699 |
| JSON roundtrip | 20,000 encode/decode pairs | 51.173 | 158.968 | 53.122 |
| Function calls | 200,000 calls | 38.793 | 51.004 | 17.711 |
| File processing | 20,000 lines; 260,000 bytes | 35.726 | 72.038 | 22.625 |
| CSV → JSON | 10,000 quoted UTF-8 records | 46.155 | 94.393 | 37.712 |
| SQLite transaction | 10,000 inserts + aggregate query (in-memory) | 44.810 | 60.716 | 21.143 |
| Startup | Empty script | 32.589 | 30.106 | 6.472 |
<!-- END LANGUAGE BENCHMARKS -->

The table uses a complete local working-tree run based on revision `0f47c58`,
with four matched rounds of seven samples after three warmups per workload/runtime.
Values are medians of round medians and include process startup; lower is better. See the
[methodology](../benchmarks/comparison/README.md) for reproduction commands.
Raw samples, binary identities, compiler, and host details are retained locally
in ignored benchmark JSON files.
These are workload/API comparisons, not an overall language ranking or native
validation of other platforms.




