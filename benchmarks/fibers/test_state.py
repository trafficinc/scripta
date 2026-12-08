import copy
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("execution_state_driver", Path(__file__).with_name("state.py"))
state = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(state)


class ExecutionStateReportTests(unittest.TestCase):
    def test_focused_confirmation_cannot_claim_the_full_gate(self):
        rows = [{"case": "startup", "median_ratio": 1.01}]
        report = state.review(rows, 5, ["startup"])
        self.assertFalse(report["all_cases_present"])
        self.assertEqual(report["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        with self.assertRaises(ValueError):
            state.review(rows, 5)

    def test_every_execution_case_is_gated_and_exact_threshold_is_allowed(self):
        rows = [{"case": case, "median_ratio": 1.05} for case in state.CASES]
        self.assertEqual(state.review(rows, 5)["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        rows[-1]["median_ratio"] = 1.051
        self.assertEqual(state.review(rows, 5)["decision"], "STOP_FOR_REVIEW")
        with self.assertRaises(ValueError):
            state.review(rows[:-1], 5)

    def test_raw_observations_build_and_fixture_identity_are_checked(self):
        row = {"protocol": "execution_state_v1", "case": "calls", "iterations": state.CASES["calls"],
               "samples": 2, "warmups": 1, "runtime_bytes": 896, "debug_assertions": False,
               "observations_ns": [100, 200]}
        self.assertEqual(state.validate(copy.deepcopy(row), "calls", 2, 1)["summary"]["median_ns"], 150)
        for updates in [{"protocol": "other"}, {"debug_assertions": True}, {"runtime_bytes": 0},
                        {"observations_ns": [1]}, {"observations_ns": [0, 1]}, {"iterations": 1}]:
            with self.subTest(updates=updates), self.assertRaises(ValueError):
                state.validate({**row, **updates}, "calls", 2, 1)


if __name__ == "__main__":
    unittest.main()
