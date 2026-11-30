import json
import sys
import time
class Counter:
    def __init__(self):
        self.value = 0
    def one(self, n):
        self.value += n
        return self.value
    def two(self, n):
        self.value += n * 2
        return self.value
def work(n):
    counter = Counter()
    total = 0
    names = ["one", "two"]
    for i in range(n):
        method = names[i % 2]
        total += getattr(counter, method)(1)
    return [counter.value, total]
n, batches = map(int, sys.argv[1:])
times, checksums = [], []
for batch in range(batches):
    started = time.perf_counter_ns()
    checksums.append(work(n))
    times.append((time.perf_counter_ns() - started) / 1000000.0)
print(json.dumps({"elapsed_ms": times, "checksums": checksums}))
