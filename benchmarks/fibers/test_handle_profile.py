import importlib.util
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).with_name("world")
sys.path.insert(0, str(HERE))
SPEC = importlib.util.spec_from_file_location("handle_profile_driver", HERE / "profile.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)
sys.path.pop(0)


class HandleProfileReports(unittest.TestCase):
    def row(self):
        return {"protocol": "handle_profile_v1", "phase": "full", "iterations": 8192,
                "transfers": 0, "admitted": 1, "observations_ns": [819200] * 51}

    def test_requires_exact_identity_and_accounting(self):
        self.assertEqual(driver.validate(self.row(), "full")["median_ns_per_operation"], 100)
        for key, value in (("iterations", 8191), ("admitted", 2), ("transfers", 1),
                           ("observations_ns", [1] * 50), ("phase", "direct")):
            row = self.row()
            row[key] = value
            with self.assertRaises(ValueError):
                driver.validate(row, "full")

    def test_summary_uses_paired_round_differences(self):
        rounds = [{"measurements": {phase: {"median_ns_per_operation": n + i}
                                    for i, phase in enumerate(driver.PHASES)}} for n in (10, 20, 100)]
        summary = driver.summarize_handles(rounds)
        self.assertEqual(summary["paired_difference_ns"]["full_minus_direct"], 3)
        self.assertEqual(summary["median_ns_per_operation"]["noop"], 20)

    def test_missing_component_cannot_establish_a_profile(self):
        with self.assertRaises(KeyError):
            driver.summarize_handles([{"measurements": {}}])
