import copy
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("fiber_probe_run", Path(__file__).with_name("run.py"))
probe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(probe)


class ReportTests(unittest.TestCase):
    def test_threshold_is_review_only_and_exact_bound_is_allowed(self):
        rows = [{"case": case, "median_ratio": 1.05} for case in probe.REVIEW_CASES]
        self.assertEqual(probe.review(rows, 5)["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        rows[1]["median_ratio"] = 1.051
        report = probe.review(rows, 5)
        self.assertEqual(report["decision"], "STOP_FOR_REVIEW")
        self.assertFalse(report["production_integration_authorized"])
        self.assertTrue(report["round_variability_requires_review"])
        with self.assertRaises(ValueError):
            probe.review(rows[:1], 5)

    def test_a_noisy_round_is_reported_even_when_the_median_is_below_threshold(self):
        rows = [{"case": case, "median_ratio": ratio}
                for case in probe.REVIEW_CASES for ratio in (1.01, 1.02, 1.12)]
        report = probe.review(rows, 5)
        self.assertEqual(report["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        self.assertTrue(report["round_variability_requires_review"])

    def test_startup_is_a_gate_even_when_longer_execution_cases_are_below_threshold(self):
        rows = [{"case": case, "median_ratio": 1.01} for case in probe.REVIEW_CASES]
        rows[0]["median_ratio"] = 1.18
        report = probe.review(rows, 5)
        self.assertEqual(report["decision"], "STOP_FOR_REVIEW")
        self.assertTrue(report["cases"][0]["over_threshold"])

    def test_worker_identity_samples_and_positive_timings_are_required(self):
        row = {"case": "calls", "iterations": probe.CASES["calls"], "samples": 2,
               "warmups": 1, "debug_assertions": False, "synchronous_review_case": True,
               "direct_ns": [100, 200], "fiber_ns": [110, 220]}
        parsed = probe.validate_timing(copy.deepcopy(row), "calls", 2, 1)
        self.assertAlmostEqual(parsed["median_ratio"], 1.1)
        for changes in [{"case": "arithmetic"}, {"debug_assertions": True},
                        {"direct_ns": [100]}, {"fiber_ns": [0, 2]},
                        {"iterations": 1}, {"synchronous_review_case": False}]:
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                probe.validate_timing({**row, **changes}, "calls", 2, 1)

    def test_p95_uses_nearest_rank(self):
        self.assertEqual(probe.summary(list(range(1, 22)))["p95_ns"], 20)

    def test_source_hashing_preserves_lf_and_crlf_byte_identity(self):
        # Reports hash source bytes; neither newline form may be normalized.
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.py"
            path.write_bytes(b"print('x')\n")
            lf = probe.digest(path)
            path.write_bytes(b"print('x')\r\n")
            self.assertNotEqual(lf, probe.digest(path))

    def test_assessment_preserves_lf_crlf_evidence_and_refuses_overwrite(self):
        import json
        import subprocess
        import sys
        import tempfile
        for newline in ("\n", "\r\n"):
            with self.subTest(newline=newline), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / "evidence.json"
                output = Path(directory) / "review.json"
                rows = [{"case": case, "iterations": probe.CASES[case], "samples": 1,
                         "warmups": 1, "debug_assertions": False,
                         "synchronous_review_case": case in probe.EXECUTION_CASES,
                         "direct_ns": [100], "fiber_ns": [110]}
                        for case in probe.REVIEW_CASES]
                report = {"complete": True, "samples": 1, "warmups": 1, "measurements": rows}
                original = json.dumps(report, indent=2).replace("\n", newline).encode()
                path.write_bytes(original)
                command = [sys.executable, "-B", str(Path(probe.__file__)), "--assess", str(path), "--output", str(output)]
                result = subprocess.run(command, capture_output=True, text=True, timeout=10)
                self.assertEqual(result.returncode, 0, result.stderr)
                saved = output.read_bytes()
                self.assertEqual(json.loads(saved)["review"]["decision"], "STOP_FOR_REVIEW")
                self.assertNotEqual(subprocess.run(command, capture_output=True, timeout=10).returncode, 0)
                self.assertEqual(output.read_bytes(), saved)
                self.assertEqual(path.read_bytes(), original)


if __name__ == "__main__":
    unittest.main()
