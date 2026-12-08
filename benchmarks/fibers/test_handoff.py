import importlib.util
import json
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("handoff_probe_driver", Path(__file__).with_name("handoff.py"))
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)


class HandoffMeasurements(unittest.TestCase):
    def row(self):
        return {"protocol": "handoff_probe_v1", "mode": "handoff", "case": "startup",
                "iterations": 2000, "runtime_bytes": 1200, "observations_ns": [4000] * 51}

    def read(self, payload):
        with patch.object(driver.subprocess, "run", return_value=SimpleNamespace(stdout=payload)):
            return driver.measurement(Path("/unused/worker"), "handoff", "startup")

    def test_lf_and_crlf_worker_output(self):
        for newline in [b"\n", b"\r\n"]:
            payload = newline.join([b"running 1 test", b"HANDOFF_BENCH " + json.dumps(self.row()).encode(), b"test result: ok", b""])
            self.assertEqual(self.read(payload.decode())["median_ns_per_task"], 2)

    def test_missing_or_repeated_marker_cannot_pass(self):
        marker = driver.MARKER + json.dumps(self.row()) + "\n"
        for payload in ["test result: ok\n", marker + marker]:
            with self.assertRaises(ValueError):
                self.read(payload)

    def test_mismatched_identity_or_invalid_samples_cannot_pass(self):
        for field, value in [("protocol", "old"), ("mode", "direct"), ("case", "calls"),
                             ("iterations", 1), ("runtime_bytes", 0), ("observations_ns", []),
                             ("observations_ns", [0] * 51), ("observations_ns", [True] * 51)]:
            row = self.row()
            row[field] = value
            with self.subTest(field=field, value=value), self.assertRaises(ValueError):
                self.read(driver.MARKER + json.dumps(row))

    def test_slowed_direct_control_cannot_hide_reference_regression(self):
        rows = [{"case": case, "direct": {"median_ns_per_task": 110},
                 "handoff": {"median_ns_per_task": 112},
                 "reference_direct": {"median_ns_per_task": 100},
                 "reference_handoff": {"median_ns_per_task": 120}}
                for case in driver.CASES]
        self.assertLess(112 / 110, 1.05)
        for row in driver.reference_review(rows):
            self.assertTrue(row["over_threshold"])
            self.assertAlmostEqual(row["candidate_handoff_to_reference_direct"], 1.12)


if __name__ == "__main__":
    unittest.main()
