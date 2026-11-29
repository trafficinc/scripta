# Performance

<!-- BEGIN LANGUAGE BENCHMARKS -->
| Benchmark | Work size | PHP (ms) | Python (ms) | Scripta (ms) |
| --- | --- | ---: | ---: | ---: |
| Numeric loop | 1,000,000 iterations | 47.049 | 105.130 | 32.779 |
| Recursive Fibonacci | fib(28), no memoization | 61.001 | 95.087 | 56.929 |
| List pipeline | 2,000 items × 200 passes | 55.017 | 63.326 | 49.845 |
| String concatenation | 100,000 × 8-byte appends | 836.334 | 39.672 | 23.864 |
| Dictionary operations | 256 keys; 40,960 updates; 128 copy-removals | 34.989 | 42.746 | 17.310 |
| Class dispatch | 200,000 method calls | 41.194 | 76.165 | 30.323 |
| Regex match | 20,000 matches attempted | 37.233 | 68.718 | 17.320 |
| JSON roundtrip | 20,000 encode/decode pairs | 49.680 | 150.329 | 51.653 |
| Function calls | 200,000 calls | 38.471 | 50.522 | 17.746 |
| File processing | 20,000 lines; 260,000 bytes | 35.877 | 71.845 | 22.948 |
| CSV → JSON | 10,000 quoted UTF-8 records | 45.857 | 94.032 | 37.859 |
| SQLite transaction | 10,000 inserts + aggregate query (in-memory) | 44.099 | 59.658 | 20.800 |
| Startup | Empty script | 32.337 | 29.995 | 6.059 |
<!-- END LANGUAGE BENCHMARKS -->

The table uses one complete local run at revision `9849424`, with
15 samples after 3 warmups per workload/runtime. Times include process startup; lower is better. See the
[methodology](../benchmarks/comparison/README.md) for reproduction commands.
Raw samples, binary identities, compiler, and host details are retained locally
in ignored benchmark JSON files.
These are workload/API comparisons, not an overall language ranking or native
validation of other platforms.




