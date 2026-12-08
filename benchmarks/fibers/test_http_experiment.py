import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("http_bench", Path(__file__).with_name("world") / "http_bench.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)


class HttpExperimentProtocol(unittest.TestCase):
    def row(self):
        return {"protocol": "native_http_experiment_v1", "mode": "fiber", "workload": "http",
                "concurrency": 4, "delay_ms": 5, "fault": "ok", "requests": 32,
                "runtime_bytes": 896, "client_execution_threads": 1, "reserved_stack_bytes": 4 * 1_048_576,
                "poll_us": 200, "elapsed_ns": 1_000_000, "setup_ns": 1000,
                "latencies_ns": [1000] * 32, "error": None, "owned": 32, "borrowed": 0,
                "suspensions": 32, "transfers": 256}

    def test_nonblocking_accounting(self):
        driver.validate(self.row(), "fiber", "http", 4, 5, "ok")

    def test_lost_results_and_unexpected_path_rejected(self):
        for key, value in (("latencies_ns", [1000] * 31), ("owned", 0), ("transfers", 0),
                           ("error", "failure"), ("reserved_stack_bytes", 0)):
            row = self.row()
            row[key] = value
            with self.assertRaises(ValueError):
                driver.validate(row, "fiber", "http", 4, 5, "ok")

    def test_fault_requires_typed_error(self):
        row = self.row()
        row["fault"] = "truncated"
        with self.assertRaises(ValueError):
            driver.validate(row, "fiber", "http", 4, 5, "truncated")
        row["error"] = "BenchHttpError: unexpected HTTP length or body"
        driver.validate(row, "fiber", "http", 4, 5, "truncated")

    def test_cancellation_requires_active_fibers_and_explicit_interrupt(self):
        row = self.row()
        row.update(fault="cancel", error="execution interrupted", interruption_requested=True,
                   owned=4, suspensions=4, latencies_ns=[])
        driver.validate(row, "fiber", "http", 4, 5, "cancel")
        for key, value in (("owned", 0), ("interruption_requested", False), ("suspensions", 0)):
            invalid = dict(row)
            invalid[key] = value
            with self.assertRaises(ValueError):
                driver.validate(invalid, "fiber", "http", 4, 5, "cancel")
