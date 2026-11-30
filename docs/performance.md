# Performance

<!-- BEGIN LANGUAGE BENCHMARKS -->
| Benchmark | Work size | PHP (ms) | Python (ms) | Scripta (ms) |
| --- | --- | ---: | ---: | ---: |
| Numeric loop | 1,000,000 iterations | 47.936 | 105.257 | 33.076 |
| Recursive Fibonacci | fib(28), no memoization | 61.803 | 95.589 | 58.386 |
| List pipeline | 2,000 items × 200 passes | 57.141 | 65.533 | 34.240 |
| String concatenation | 100,000 × 8-byte appends | 837.835 | 39.305 | 24.381 |
| Dictionary operations | 256 keys; 40,960 updates; 128 copy-removals | 36.124 | 43.311 | 14.867 |
| Class dispatch | 200,000 method calls | 40.679 | 74.780 | 30.303 |
| Regex match | 20,000 matches attempted | 35.071 | 62.721 | 16.343 |
| JSON roundtrip | 20,000 encode/decode pairs | 49.512 | 148.029 | 49.632 |
| Function calls | 200,000 calls | 39.104 | 50.391 | 18.027 |
| File processing | 20,000 lines; 260,000 bytes | 36.396 | 71.637 | 23.013 |
| CSV → JSON | 10,000 quoted UTF-8 records | 46.380 | 93.682 | 37.456 |
| SQLite transaction | 10,000 inserts + aggregate query (in-memory) | 45.112 | 60.009 | 21.464 |
| Startup | Empty script | 33.450 | 29.771 | 6.440 |
<!-- END LANGUAGE BENCHMARKS -->

Refreshed on 2026-11-30 at revision `942a1a1` on native macOS ARM64,
using Rust 1.99.1 and an optimized release build with default SQLite support.
The standard table above and all 62 extended CLI cases below use 15 measured
fresh processes after 3 warmups per workload/runtime, with seeded shuffled
language order. Values are medians; startup is included and never subtracted.
PHP uses `-n` with CLI OPcache, PHP JIT and PCRE JIT disabled; Python uses `-I`.
The accepted one-minute host load ranged from 1.49 to 3.03 on 8 logical CPUs;
the limit was 6.0 before and after every measured invocation.
There were 0 CLI and 0 host load interruptions. Interrupted whole-workload
attempts are preserved and excluded; individual samples are never selected by timing.
Builds, tests and profiler captures did not overlap measurement.
Installed runtime versions, executable/source/fixture hashes, ordering and raw observations
are retained in ignored `.temp/php-comparison-refresh-20261130/` evidence.
These workload/API comparisons establish neither an overall language ranking nor
Linux/Windows release support. Fixture contracts are unchanged.
See the [CLI methodology](../benchmarks/comparison/README.md) and
[host/API methodology](../benchmarks/README.md#extended-performance-tests).

## Remaining representative PHP gaps

Priority is ranked by extra elapsed milliseconds over PHP at the stated work size.
Only gaps above 5% enter this triage list; this cutoff is not a statistical
equivalence test. Actual application workload frequency can change priorities.
Duplicate standard-sized collection cases and 16 component isolation probes
are excluded from this ranking. Probes remain in the complete matrix and in a
separate diagnostic list below; they cannot justify an optimization alone.

| Workload | Work size | PHP ms | Python ms | Scripta ms | Scripta / PHP | Scripta / Python | Extra ms over PHP |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `branch_method_1m` | 1,000,000 calls | 77.872 | 293.000 | 183.096 | 2.35× | 0.62× | +105.225 |
| `method_local_1m` | 1,000,000 calls | 72.074 | 232.984 | 142.330 | 1.97× | 0.61× | +70.256 |
| `counter_1m` | 1,000,000 calls | 70.306 | 256.462 | 133.481 | 1.90× | 0.52× | +63.174 |
| `dictionary_wide` | 2,560 keys; 409,600 updates; 1,280 copy-removals | 71.049 | 174.764 | 127.260 | 1.79× | 0.73× | +56.212 |
| `method_getter` | 1,000,000 calls | 61.133 | 170.064 | 107.186 | 1.75× | 0.63× | +46.053 |
| `branch_while` | 200,000 calls | 42.005 | 88.345 | 69.222 | 1.65× | 0.78× | +27.217 |
| `string_return` | 100,000 calls + length checks | 37.918 | 55.275 | 64.731 | 1.71× | 1.17× | +26.812 |
| `method_local_while` | 200,000 calls | 41.175 | 75.582 | 65.120 | 1.58× | 0.86× | +23.945 |
| `dictionary_updates` | 256 keys; 409,600 updates; 128 copy-removals | 58.280 | 165.412 | 81.666 | 1.40× | 0.49× | +23.387 |
| `untyped_counter` | 200,000 calls | 40.370 | 74.855 | 63.041 | 1.56× | 0.84× | +22.671 |

### Original large collection gaps

| Workload | Work size | PHP ms | Python ms | Scripta ms | Scripta / PHP | Scripta / Python | Extra ms over PHP |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `pipeline_passes` | 2,000 items × 2,000 passes | 254.724 | 361.511 | 272.891 | 1.07× | 0.75× | +18.167 |
| `pipeline_wide` | 20,000 items × 200 passes | 260.485 | 353.143 | 271.825 | 1.04× | 0.77× | +11.340 |
| `dictionary_updates` | 256 keys; 409,600 updates; 128 copy-removals | 58.280 | 165.412 | 81.666 | 1.40× | 0.49× | +23.387 |
| `dictionary_wide` | 2,560 keys; 409,600 updates; 1,280 copy-removals | 71.049 | 174.764 | 127.260 | 1.79× | 0.73× | +56.212 |

### Representative cases behind Python

| Workload | Work size | PHP ms | Python ms | Scripta ms | Scripta / PHP | Scripta / Python | Extra ms over PHP |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `string_return` | 100,000 calls + length checks | 37.918 | 55.275 | 64.731 | 1.71× | 1.17× | +26.812 |
| `record_return` | 50,000 calls + record reads | 36.819 | 40.585 | 47.000 | 1.28× | 1.16× | +10.181 |

## Complete extended CLI comparison

These 62 retained method/record and collection workloads use whole-process CLI
milliseconds, matching the standard suite metric. Small rows can be dominated
by startup. The retained CLI fixture corpus and fixed-output catalog are frozen
alongside the raw evidence in `.temp/php-comparison-refresh-20261130/`. No
slice-specific experiments were added.

| Workload | Work size | PHP ms | Python ms | Scripta ms | Scripta / PHP | Scripta / Python | Extra ms over PHP |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `counter_1m` | 1,000,000 calls | 70.306 | 256.462 | 133.481 | 1.90× | 0.52× | +63.174 |
| `short_batches` | 2,000 batches × 64 calls | 37.935 | 58.337 | 48.433 | 1.28× | 0.83× | +10.497 |
| `while_counter` | 200,000 calls | 41.646 | 84.781 | 63.547 | 1.53× | 0.75× | +21.901 |
| `untyped_counter` | 200,000 calls | 40.370 | 74.855 | 63.041 | 1.56× | 0.84× | +22.671 |
| `scalar_getter` | 200,000 calls | 39.005 | 58.879 | 26.771 | 0.69× | 0.45× | -12.233 |
| `parameterized` | 200,000 calls | 41.748 | 79.136 | 41.746 | 1.00× | 0.53× | -0.002 |
| `two_methods` | 100,000 next/read pairs | 38.874 | 64.185 | 28.053 | 0.72× | 0.44× | -10.821 |
| `method_local` | 200,000 calls | 41.026 | 70.059 | 33.321 | 0.81× | 0.48× | -7.705 |
| `nested_method` | 100,000 outer + 100,000 inner calls | 38.708 | 57.679 | 46.481 | 1.20× | 0.81× | +7.774 |
| `branching_method` | 200,000 calls | 41.766 | 82.101 | 41.079 | 0.98× | 0.50× | -0.686 |
| `bound_callable` | 200,000 calls | 41.173 | 69.673 | 57.104 | 1.39× | 0.82× | +15.931 |
| `polymorphic_list` | 128 objects × 1,000 passes | 39.283 | 58.468 | 53.872 | 1.37× | 0.92× | +14.588 |
| `construction` | 20,000 constructions + 20,000 calls | 34.963 | 38.114 | 27.318 | 0.78× | 0.72× | -7.645 |
| `string_return` | 100,000 calls + length checks | 37.918 | 55.275 | 64.731 | 1.71× | 1.17× | +26.812 |
| `record_return` | 50,000 calls + record reads | 36.819 | 40.585 | 47.000 | 1.28× | 1.16× | +10.181 |
| `wide_getter` | 256 fields; 20,000 calls | 33.858 | 33.295 | 8.673 | 0.26× | 0.26× | -25.185 |
| `function_local_loop` | 200,000 calls | 40.764 | 67.693 | 30.516 | 0.75× | 0.45× | -10.248 |
| `bound_callback_map` | 20,000 values | 36.099 | 37.342 | 13.012 | 0.36× | 0.35× | -23.087 |
| `record_batch` | 10,000 records | 36.038 | 36.930 | 20.573 | 0.57× | 0.56× | -15.465 |
| `method_local_while` | 200,000 calls | 41.175 | 75.582 | 65.120 | 1.58× | 0.86× | +23.945 |
| `method_local_bound` | 200,000 calls | 41.469 | 65.074 | 59.568 | 1.44× | 0.92× | +18.098 |
| `method_local_callback` | 20,000 values | 35.430 | 36.623 | 12.959 | 0.37× | 0.35× | -22.472 |
| `method_local_wide` | 256 fields; 20,000 calls | 33.880 | 33.204 | 8.752 | 0.26× | 0.26× | -25.127 |
| `branch_while` | 200,000 calls | 42.005 | 88.345 | 69.222 | 1.65× | 0.78× | +27.217 |
| `branch_bound` | 200,000 calls | 42.227 | 77.011 | 64.657 | 1.53× | 0.84× | +22.430 |
| `branch_locals` | 200,000 calls | 41.916 | 75.219 | 40.933 | 0.98× | 0.54× | -0.983 |
| `branch_callback` | 20,000 values | 34.845 | 36.000 | 13.519 | 0.39× | 0.38× | -21.326 |
| `elseif_chain` | 200,000 calls | 46.302 | 89.525 | 50.074 | 1.08× | 0.56× | +3.772 |
| `nested_read` | 100,000 iterations × two reads | 37.406 | 40.279 | 27.587 | 0.74× | 0.68× | -9.818 |
| `nested_write` | 100,000 updates | 35.330 | 36.824 | 33.376 | 0.94× | 0.91× | -1.954 |
| `dynamic_write` | 100,000 updates | 34.541 | 36.761 | 12.094 | 0.35× | 0.33× | -22.447 |
| `json_nested` | 20,000 encode/decode pairs | 49.630 | 147.687 | 49.768 | 1.00× | 0.34× | +0.138 |
| `nested_mixed` | 100,000 iterations × two reads | 37.777 | 41.641 | 27.927 | 0.74× | 0.67× | -9.850 |
| `nested_records` | 10,000 records × 20 passes | 42.341 | 51.821 | 47.107 | 1.11× | 0.91× | +4.766 |
| `method_arithmetic` | 200,000 calls | 48.019 | 88.630 | 54.097 | 1.13× | 0.61× | +6.078 |
| `method_getter` | 1,000,000 calls | 61.133 | 170.064 | 107.186 | 1.75× | 0.63× | +46.053 |
| `method_local_1m` | 1,000,000 calls | 72.074 | 232.984 | 142.330 | 1.97× | 0.61× | +70.256 |
| `branch_method_1m` | 1,000,000 calls | 77.872 | 293.000 | 183.096 | 2.35× | 0.62× | +105.225 |
| `local_short_batches` | 2,000 batches × 64 calls | 38.254 | 55.256 | 50.948 | 1.33× | 0.92× | +12.694 |
| `branch_threshold_batches` | 2,000 batches × 128 calls | 44.530 | 96.490 | 51.878 | 1.17× | 0.54× | +7.349 |
| `pipeline_standard` | 2,000 items × 200 passes | 55.040 | 62.017 | 33.000 | 0.60× | 0.53× | -22.040 |
| `pipeline_passes` | 2,000 items × 2,000 passes | 254.724 | 361.511 | 272.891 | 1.07× | 0.75× | +18.167 |
| `pipeline_wide` | 20,000 items × 200 passes | 260.485 | 353.143 | 271.825 | 1.04× | 0.77× | +11.340 |
| `dictionary_standard` | 256 keys; 40,960 updates; 128 copy-removals | 35.843 | 42.378 | 14.734 | 0.41× | 0.35× | -21.109 |
| `dictionary_updates` | 256 keys; 409,600 updates; 128 copy-removals | 58.280 | 165.412 | 81.666 | 1.40× | 0.49× | +23.387 |
| `dictionary_wide` | 2,560 keys; 409,600 updates; 1,280 copy-removals | 71.049 | 174.764 | 127.260 | 1.79× | 0.73× | +56.212 |
| `variable_map_read` | 400,000 reads; 2 UTF-8 string keys | 40.419 | 58.946 | 20.096 | 0.50× | 0.34× | -20.324 |
| `variable_list_read` | 400,000 reads; 256 list elements | 38.668 | 58.688 | 81.142 | 2.10× | 1.38× | +42.474 |
| `variable_map_assign` | 400,000 assignments; 2 UTF-8 string keys | 40.789 | 49.814 | 87.196 | 2.14× | 1.75× | +46.407 |
| `variable_map_update` | 400,000 compound updates; 2 UTF-8 string keys | 40.157 | 56.987 | 29.325 | 0.73× | 0.51× | -10.833 |
| `variable_list_update` | 400,000 compound updates; 256 list elements | 37.973 | 56.110 | 82.595 | 2.18× | 1.47× | +44.623 |
| `integer_str` | 400,000 conversions | 42.647 | 81.418 | 95.713 | 2.24× | 1.18× | +53.066 |
| `integer_key_build` | 400,000 prefixed-key constructions | 47.428 | 99.399 | 114.720 | 2.42× | 1.15× | +67.292 |
| `scalar_map_string_256` | 400,000 updates; 256 string keys | 39.312 | 65.941 | 28.836 | 0.73× | 0.44× | -10.476 |
| `scalar_map_string_2560` | 400,000 updates; 2,560 string keys | 39.414 | 62.615 | 33.523 | 0.85× | 0.54× | -5.890 |
| `scalar_map_int_256` | 400,000 updates; 256 int keys | 38.488 | 61.987 | 38.488 | 1.00× | 0.62× | -0.000 |
| `scalar_map_int_2560` | 400,000 updates; 2,560 int keys | 37.765 | 58.967 | 40.110 | 1.06× | 0.68× | +2.346 |
| `map_remove_only` | 2,560 entries; 1,280 independent copy-removals | 45.438 | 40.602 | 47.653 | 1.05× | 1.17× | +2.215 |
| `map_remove_mixed` | 2,560 entries; 1,280 independent copy-removals | 45.488 | 40.922 | 60.872 | 1.34× | 1.49× | +15.384 |
| `map_remove_nested` | 2,560 entries; 1,280 independent copy-removals | 45.246 | 40.426 | 60.914 | 1.35× | 1.51× | +15.668 |
| `map_remove_middle` | 2,560 entries; 1,280 independent copy-removals | 46.832 | 42.945 | 64.405 | 1.38× | 1.50× | +17.573 |
| `map_remove_near_tail` | 2,560 entries; 1,280 independent copy-removals | 45.467 | 40.505 | 62.165 | 1.37× | 1.53× | +16.698 |

### Component probes with PHP gaps

These isolate conversion, indexing or copy-removal costs. They support diagnosis;
improvements here require confirmation in a representative workload before retention.

| Workload | Work size | PHP ms | Python ms | Scripta ms | Scripta / PHP | Scripta / Python | Extra ms over PHP |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `integer_key_build` | 400,000 prefixed-key constructions | 47.428 | 99.399 | 114.720 | 2.42× | 1.15× | +67.292 |
| `integer_str` | 400,000 conversions | 42.647 | 81.418 | 95.713 | 2.24× | 1.18× | +53.066 |
| `variable_map_assign` | 400,000 assignments; 2 UTF-8 string keys | 40.789 | 49.814 | 87.196 | 2.14× | 1.75× | +46.407 |
| `variable_list_update` | 400,000 compound updates; 256 list elements | 37.973 | 56.110 | 82.595 | 2.18× | 1.47× | +44.623 |
| `variable_list_read` | 400,000 reads; 256 list elements | 38.668 | 58.688 | 81.142 | 2.10× | 1.38× | +42.474 |
| `map_remove_middle` | 2,560 entries; 1,280 independent copy-removals | 46.832 | 42.945 | 64.405 | 1.38× | 1.50× | +17.573 |
| `map_remove_near_tail` | 2,560 entries; 1,280 independent copy-removals | 45.467 | 40.505 | 62.165 | 1.37× | 1.53× | +16.698 |
| `map_remove_nested` | 2,560 entries; 1,280 independent copy-removals | 45.246 | 40.426 | 60.914 | 1.35× | 1.51× | +15.668 |
| `map_remove_mixed` | 2,560 entries; 1,280 independent copy-removals | 45.488 | 40.922 | 60.872 | 1.34× | 1.49× | +15.384 |
| `scalar_map_int_2560` | 400,000 updates; 2,560 int keys | 37.765 | 58.967 | 40.110 | 1.06× | 0.68× | +2.346 |

## Complete extended host/API comparison

Five measured processes after one warmup per runtime, three execution batches
per process, 20,000 numeric iterations where applicable. Each non-startup row
is the median of the five per-process mean batch times. Worker monotonic timers
include work and in-worker checks but exclude launch, parsing/imports and report
encoding. Startup alone is whole-process time per launch. These numbers must
not be mixed with the CLI ranking or treated as startup-subtracted CLI results.

| Workload | Units per batch | PHP ms | Python ms | Scripta ms | Scripta / PHP | Scripta / Python |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `startup` | 1 launches | 37.701 | 32.398 | 7.132 | 0.19× | 0.22× |
| `numeric_float` | 20,000 iterations | 0.394 | 1.932 | 0.897 | 2.28× | 0.46× |
| `numeric_nested` | 20,000 inner iterations | 0.276 | 0.967 | 0.586 | 2.13× | 0.61× |
| `numeric_bounds` | 18,333 iterations | 0.310 | 1.397 | 0.758 | 2.45× | 0.54× |
| `numeric_calls` | 20,000 calls | 0.677 | 1.905 | 1.405 | 2.08× | 0.74× |
| `files` | 512 lines | 0.234 | 0.464 | 0.612 | 2.61× | 1.32× |
| `csv_json` | 256 rows | 0.306 | 0.526 | 0.838 | 2.74× | 1.59× |
| `subprocess` | 3 children | 84.960 | 88.507 | 96.174 | 1.13× | 1.09× |
| `http_stream` | 65,536 bytes | 0.892 | 2.348 | 0.958 | 1.07× | 0.41× |
| `sqlite` | 256 inserted rows | 0.388 | 0.891 | 0.506 | 1.30× | 0.57× |

The largest host/API gap by absolute batch time is subprocess launching:
96.174 ms versus PHP's 84.960 ms (+11.215 ms, 1.13×). Next are numeric calls
(+0.728 ms, 2.08×) and CSV → JSON (+0.532 ms, 2.74×). The remaining positive
host/API gaps are each below 0.51 ms per batch. Prioritize by absolute execution
time as well as ratio: these sub-millisecond gaps differ in scale from the
multi-pass CLI workloads. Scripta is also behind Python for host file processing,
CSV → JSON and subprocess launching; the complete values appear above.
HTTP uses only a controlled localhost fixture; no public services are contacted.
