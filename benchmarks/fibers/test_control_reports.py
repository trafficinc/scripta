import importlib.util
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).with_name("world")
sys.path.insert(0, str(HERE))
SPEC = importlib.util.spec_from_file_location("public_control", HERE / "control.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)
sys.path.pop(0)


class PublicControlReports(unittest.TestCase):
    def row(self):
        f = driver.FIXTURES["startup"]
        return {"protocol": "public_control_v1", "case": "startup", "placement": "thread",
                "source": f["source"], "expected": 61, "iterations": 2000, "yields_per_task": 0,
                "emitted_bytes": 0, "runtime_bytes": 800, "runtime_alignment": 8,
                "observations_ns": [2000000] * 51}

    def test_fixtures_match_actual_benchmark_for_lf_and_crlf(self):
        source = (HERE / "benchmark.rs").read_bytes()
        for data in (source, source.replace(b"\n", b"\r\n")):
            self.assertEqual(driver.extract_fixtures(data), driver.FIXTURES)

    def test_partial_fixture_table_is_rejected(self):
        source = (HERE / "benchmark.rs").read_bytes().replace(b'"startup" => ("return 42;", 42, 0),', b'')
        with self.assertRaises(ValueError):
            driver.extract_fixtures(source)

    def test_identity_result_and_output_are_checked(self):
        self.assertEqual(driver.validate(self.row(), "startup", "thread")["median_ns_per_task"], 1000)
        for key, value in (("source", "return 42;"), ("expected", 42), ("placement", "main"),
                           ("emitted_bytes", 1), ("observations_ns", [1] * 50), ("iterations", 1)):
            row = self.row()
            row[key] = value
            with self.assertRaises(ValueError):
                driver.validate(row, "startup", "thread")

    def test_comparisons_preserve_all_rounds(self):
        names = ["public_thread_a", "public_thread_b", "public_main", "candidate_direct",
                 "candidate_select_direct", "candidate_select_coroutine", "reference_direct", "reference_loan_direct"]
        rows = [{"case": "startup", "measurements": {name: {"median_ns_per_task": 100 if name == "public_thread_a" else n}
                                                     for name in names}} for n in (104, 107, 103)]
        c = driver.comparisons(rows)[0]["comparisons"]["public_thread_b_to_public_thread_a"]
        self.assertEqual(c["round_ratios"], [1.04, 1.07, 1.03])
        self.assertEqual(c["median_ratio"], 1.04)
        self.assertTrue(c["any_round_above_5_percent"])
