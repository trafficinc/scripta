<?php
class Counter {
    public int $value = 0;
    function one(int $n): int { $this->value += $n; return $this->value; }
    function two(int $n): int { $this->value += $n * 2; return $this->value; }
}
function work(int $n): array {
    $counter = new Counter();
    $total = 0;
    $names = ["one", "two"];
    for ($i = 0; $i < $n; $i += 1) { $method = $names[$i % 2]; $total += $counter->$method(1); }
    return [$counter->value, $total];
}
$n = (int)$argv[1];
$batches = (int)$argv[2];
$times = [];
$checksums = [];
for ($batch = 0; $batch < $batches; $batch += 1) {
    $started = (hrtime(true) / 1000000.0);
    $checksums[] = work($n);
    $times[] = (hrtime(true) / 1000000.0) - $started;
}
echo json_encode(["elapsed_ms" => $times, "checksums" => $checksums]) . "\n";
