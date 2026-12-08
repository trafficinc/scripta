#!/usr/bin/env python3
"""Local HTTP experiment, with a controlled server and isolated native worker."""
import argparse
from contextlib import contextmanager
import hashlib
import json
import math
from pathlib import Path
import platform
import re
import socketserver
import statistics
import subprocess
import threading
import time

REQUESTS = 32
MODES = ("sync", "fiber_blocking", "fiber")
CONCURRENCIES = (1, 4, 8, 16)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True
    block_on_close = False
    request_queue_size = 128

    def __init__(self):
        self.lock = threading.Lock()
        self.active = self.peak = self.completed = 0
        super().__init__(("127.0.0.1", 0), Handler)

    def reset(self):
        with self.lock:
            if self.active:
                raise ValueError("previous server requests still active")
            self.peak = self.completed = 0

    def snapshot(self):
        with self.lock:
            return {"active": self.active, "peak": self.peak, "completed": self.completed}


class Handler(socketserver.StreamRequestHandler):
    def handle(self):
        self.connection.settimeout(3)
        first = self.rfile.readline(1024)
        if not first:
            return
        method, path, version = first.decode("ascii").strip().split()
        if method != "GET" or version != "HTTP/1.1":
            raise ValueError("invalid fixture request")
        request_id, delay, fault = path.strip("/").split("/")
        request_id, delay = int(request_id), int(delay)
        if not 0 <= request_id < REQUESTS or delay not in (0, 5, 20):
            raise ValueError("invalid fixture request bounds")
        for _ in range(16):
            line = self.rfile.readline(1024)
            if line == b"\r\n":
                break
        else:
            raise ValueError("fixture header ceiling")
        with self.server.lock:
            self.server.active += 1
            self.server.peak = max(self.server.peak, self.server.active)
        try:
            time.sleep(delay / 1000)
            if fault == "timeout":
                time.sleep(0.7)
                return
            body = f"id={request_id}\n".encode()
            if fault == "bad_body":
                body = f"id={request_id + 1}\n".encode()
            headers = f"HTTP/1.1 200 OK\r\nContent-Length: {len(body)}\r\nConnection: close\r\n".encode()
            if fault in ("exact_ceiling", "oversize"):
                target = 16_384 + (fault == "oversize")
                padding = target - len(headers) - len(b"X-Pad: \r\n\r\n") - len(body)
                headers += b"X-Pad: " + b"x" * padding + b"\r\n"
            response = headers + b"\r\n" + body
            if fault == "truncated":
                response = response[:-1]
            if fault == "fragmented":
                split = len(response) // 2
                self.connection.sendall(response[:split])
                time.sleep(0.001)
                self.connection.sendall(response[split:])
            else:
                self.connection.sendall(response)
        except (BrokenPipeError, ConnectionResetError):
            if fault not in ("oversize", "timeout", "cancel"):
                raise
        finally:
            with self.server.lock:
                self.server.active -= 1
                self.server.completed += 1


@contextmanager
def fixture():
    server = Server()
    thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.01}, daemon=True)
    thread.start()
    try:
        yield server
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def validate(row, mode, workload, concurrency, delay, fault):
    expected = {"protocol": "native_http_experiment_v1", "mode": mode, "workload": workload,
                "concurrency": concurrency, "delay_ms": delay, "fault": fault,
                "requests": REQUESTS, "runtime_bytes": 896, "client_execution_threads": 1,
                "reserved_stack_bytes": concurrency * 1_048_576 if mode != "sync" else 0,
                "poll_us": 200}
    if any(row.get(k) != v for k, v in expected.items()):
        raise ValueError("worker configuration/accounting mismatch")
    if any(type(row.get(k)) is not int or row[k] <= 0 for k in ("elapsed_ns", "setup_ns")):
        raise ValueError("invalid timing")
    successful = fault in ("ok", "fragmented", "exact_ceiling")
    if successful:
        if row.get("error") is not None or len(row.get("latencies_ns", [])) != REQUESTS:
            raise ValueError("missing results or unexpected request failure")
        if any(type(n) is not int or n <= 0 for n in row["latencies_ns"]):
            raise ValueError("invalid latency")
        fiber = mode != "sync"
        if row["owned"] != (REQUESTS if fiber and workload == "http" else 0):
            raise ValueError("HTTP task did not use expected fiber path")
        if row["borrowed"] != (REQUESTS if fiber and workload == "cpu" else 0):
            raise ValueError("CPU task did not use expected inline path")
        if row["transfers"] != (4 * (REQUESTS + row["suspensions"]) if fiber and workload == "http" else 0):
            raise ValueError("unexpected transfer count")
    elif fault == "cancel":
        if (row.get("error") != "execution interrupted" or not row.get("interruption_requested")
                or row.get("owned") != concurrency or row.get("suspensions") != concurrency
                or row.get("latencies_ns") != []):
            raise ValueError("expected interruption with active HTTP fibers")
    elif not row.get("error") or "BenchHttpError" not in row["error"]:
        raise ValueError("expected explicit HTTP failure")
    if mode != "fiber" and row["suspensions"] != 0:
        raise ValueError("blocking path unexpectedly suspended")
    return row


def run(worker, server, mode, workload, concurrency, delay=0, fault="ok"):
    server.reset()
    address = f"127.0.0.1:{server.server_address[1]}"
    config = f"{mode},{workload},{concurrency},{delay},{address},{fault}"
    measured = subprocess.run(["/usr/bin/time", "-l", str(worker), "http_experiment", config],
                              capture_output=True, text=True, timeout=15, check=False)
    if measured.returncode:
        raise RuntimeError(f"worker failed ({measured.returncode}):\n{measured.stdout}\n{measured.stderr}")
    lines = measured.stdout.splitlines()
    if len(lines) != 1 or not lines[0].startswith("NATIVE_WORLD_BENCH "):
        raise ValueError("invalid worker output")
    row = validate(json.loads(lines[0].split(" ", 1)[1]), mode, workload, concurrency, delay, fault)
    rss = re.search(r"(\d+)\s+maximum resident set size", measured.stderr)
    cpu = re.search(r"([\d.]+) real\s+([\d.]+) user\s+([\d.]+) sys", measured.stderr)
    if rss is None or cpu is None:
        raise ValueError("missing native time memory/CPU receipt")
    deadline = time.monotonic() + 2
    while server.snapshot()["active"] and time.monotonic() < deadline:
        time.sleep(0.002)
    state = server.snapshot()
    if state["active"]:
        raise ValueError("server requests not cleaned up")
    if fault in ("ok", "fragmented", "exact_ceiling") and workload == "http":
        if state["completed"] != REQUESTS or not 1 <= state["peak"] <= (concurrency if mode == "fiber" else 1):
            raise ValueError("server request count/concurrency mismatch")
    return {"row": row, "max_rss_bytes": int(rss[1]), "process_user_s": float(cpu[2]),
            "process_sys_s": float(cpu[3]), "process_real_s": float(cpu[1]),
            "server": state, "time_stderr": measured.stderr}


def summarize(rounds):
    summaries = []
    for workload, delay in (("http", 0), ("http", 5), ("http", 20), ("cpu", 0)):
        for concurrency in CONCURRENCIES:
            group = [r for r in rounds if r["workload"] == workload and r["delay_ms"] == delay
                     and r["concurrency"] == concurrency]
            medians = {}
            for mode in MODES:
                rows = [r["values"][mode] for r in group]
                elapsed = statistics.median(r["row"]["elapsed_ns"] for r in rows)
                latencies = sorted(n for r in rows for n in r["row"]["latencies_ns"])
                medians[mode] = {"elapsed_ms": elapsed / 1e6, "requests_per_second": REQUESTS * 1e9 / elapsed,
                                 "latency_p50_ms": statistics.median(latencies) / 1e6,
                                 "latency_p95_ms": latencies[math.ceil(len(latencies) * 0.95) - 1] / 1e6,
                                 "peak_rss_mib": statistics.median(r["max_rss_bytes"] for r in rows) / 1_048_576,
                                 "setup_ms": statistics.median(r["row"]["setup_ns"] for r in rows) / 1e6,
                                 "total_setup_work_ms": statistics.median(r["row"]["elapsed_ns"] + r["row"]["setup_ns"] for r in rows) / 1e6,
                                 "server_peak_concurrency": [r["server"]["peak"] for r in rows]}
            speedups = [r["values"]["sync"]["row"]["elapsed_ns"] / r["values"]["fiber"]["row"]["elapsed_ns"] for r in group]
            summaries.append({"workload": workload, "delay_ms": delay, "concurrency": concurrency,
                              "modes": medians, "fiber_speedup_vs_sync": statistics.median(speedups),
                              "round_speedups": speedups})
    return summaries


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    if platform.system() != "Darwin":
        parser.error("memory receipts currently require native macOS time -l")
    if args.rounds < 3:
        parser.error("at least three rotated rounds")
    worker = args.worker.resolve()
    digest = hashlib.sha256(worker.read_bytes()).hexdigest()
    report = {"protocol": "local_http_experiment_v1", "worker": str(worker), "worker_sha256": digest,
              "kind": "correctness_smoke" if args.smoke else "diagnostic_benchmark",
              "complete": False, "rounds": [], "smokes": [],
              "gate": "UNCHANGED_PREVIOUS_FAILURE", "python": platform.python_version(),
              "platform": platform.platform()}
    with args.output.open("x") as output:
        def save():
            output.seek(0)
            json.dump(report, output, indent=2)
            output.write("\n")
            output.truncate()
            output.flush()
        save()
        if args.smoke:
            for mode in MODES:
                for fault in ("ok", "fragmented", "exact_ceiling", "bad_body", "truncated", "oversize", "timeout"):
                    with fixture() as server:
                        row = run(worker, server, mode, "http", 4, 0, fault)
                        report["smokes"].append(row)
                        save()
                    print(mode, fault, "passed", flush=True)
                with fixture() as server:
                    report["smokes"].append(run(worker, server, mode, "cpu", 4))
                    save()
            with fixture() as server:
                report["smokes"].append(run(worker, server, "fiber", "http", 4, 20, "cancel"))
                save()
                print("fiber active-request cancellation passed", flush=True)
        else:
            with fixture() as server:
                # Warm server/client code and validate both paths before recorded rounds.
                for mode in MODES:
                    report["smokes"].append(run(worker, server, mode, "http", 4, 5))
                    save()
                for index in range(args.rounds):
                    cases = [(w, d, c) for w, d in (("http", 0), ("http", 5), ("http", 20), ("cpu", 0))
                             for c in CONCURRENCIES]
                    if index % 2:
                        cases.reverse()
                    for workload, delay, concurrency in cases:
                        modes = MODES[index % 3:] + MODES[:index % 3]
                        values = {}
                        for mode in modes:
                            values[mode] = run(worker, server, mode, workload, concurrency, delay)
                        report["rounds"].append({"round": index, "workload": workload, "delay_ms": delay,
                                                 "concurrency": concurrency, "order": modes, "values": values})
                        save()
                    print("round", index + 1, "complete", flush=True)
            report["summary"] = summarize(report["rounds"])
        if hashlib.sha256(worker.read_bytes()).hexdigest() != digest:
            raise ValueError("worker changed")
        report["complete"] = True
        save()


if __name__ == "__main__":
    main()
