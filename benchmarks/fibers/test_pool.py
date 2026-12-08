import copy
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("fiber_pool_driver", Path(__file__).with_name("pool.py"))
pool = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(pool)


def timing(case="startup", samples=2, warmups=1):
    return {"protocol": "stack_pool_v2", "case": case, "iterations": pool.CASES[case],
            "samples": samples, "warmups": warmups, "debug_assertions": False,
            "max_cached": 8, "stack_bytes": 1024 * 1024,
            "lazy_pool": {"live": 0, "cached": 0, "allocations": 0, "reuses": 0},
            "warm_pool": {"live": 0, "cached": 1, "allocations": 1, "reuses": samples + warmups},
            "observations_ns": {mode: [100, 200] for mode in pool.MODES}}


class PoolReportTests(unittest.TestCase):
    def test_separate_budget_requires_ready_admission_batch_evidence_and_both_limits(self):
        rows = []
        for case in pool.CASES:
            row = timing(case)
            row["protocol"] = "stack_pool_v4"
            row["prepared_admission"] = "cached_only"
            row["observations_ns"]["first"] = [120, 240]
            row["observations_ns"].update({"prepared": [105, 210], "preparation": [10000, 10000],
                                           "prepared_total": [10105, 10210]})
            rows.append(pool.validate(row, case, 2, 1, preallocate=True, ready=True))
        setup_rows = []
        for count in (1, 8):
            row = {"protocol": "stack_setup_v4", "count": count, "samples": 2, "warmups": 1,
                   "debug_assertions": False, "stack_bytes": 1024 * 1024,
                   "observations_ns": [10000 * count, 10000 * count]}
            setup_rows.append(pool.validate_setup(row, count, 2, 1))
        report = pool.review(rows, 5, True, 10, setup_rows)
        self.assertEqual(report["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        self.assertEqual(report["modes"]["first"]["decision"], "STOP_FOR_REVIEW")
        self.assertEqual(report["modes"]["prepared_total"]["decision"], "STOP_FOR_REVIEW")
        self.assertFalse(report["production_integration_authorized"])
        bad_setup = copy.deepcopy(setup_rows)
        bad_setup[1]["summary"]["median_ns"] += 8
        self.assertEqual(pool.review(rows, 5, True, 10, bad_setup)["decision"], "STOP_FOR_REVIEW")
        bad_tasks = copy.deepcopy(rows)
        bad_tasks[0]["summary"]["prepared"]["ratio_to_direct"] = 1.051
        self.assertEqual(pool.review(bad_tasks, 5, True, 10, setup_rows)["decision"], "STOP_FOR_REVIEW")
        with self.assertRaises(ValueError):
            pool.review(rows, 5, True, 10, setup_rows[:1])
        unsafe_rows = copy.deepcopy(rows)
        unsafe_rows[0]["prepared_admission"] = "allows_allocation"
        with self.assertRaises(ValueError):
            pool.review(unsafe_rows, 5, True, 10, setup_rows)

    def test_memory_growth_uses_live_checkpoint_after_explicit_preparation(self):
        points = [{"checkpoint": name, "rss_bytes": rss}
                  for name, rss in [("before", 1000), ("prepared", 1100),
                                    ("retained", 5000), ("cached", 2000), ("dropped", 1500)]]
        row = pool.common.summarize_memory("prepared", 4, points)
        self.assertEqual(row["growth_bytes"], 4000)
        self.assertEqual(row["growth_bytes_per_item"], 1000)
        self.assertEqual(row["prepared_growth_bytes"], 100)
        self.assertEqual(row["cached_growth_bytes"], 1000)
        self.assertEqual(row["after_drop_growth_bytes"], 500)
        legacy = [p for p in points if p["checkpoint"] not in ("prepared", "cached")]
        self.assertEqual(pool.common.summarize_memory("script", 4, legacy)["growth_bytes"], 4000)
        unavailable = [{**p, "rss_bytes": None} for p in points]
        self.assertIsNone(pool.common.summarize_memory("prepared", 4, unavailable)["growth_bytes"])
        with self.assertRaises(ValueError):
            pool.common.summarize_memory("prepared", 4, points + [points[0]])

    def test_prepared_first_task_cannot_hide_total_preparation_cost(self):
        rows = []
        for case in pool.common.REVIEW_CASES:
            row = timing(case)
            row["protocol"] = "stack_pool_v3"
            row["observations_ns"].update({"prepared": [100, 200], "preparation": [20, 40], "prepared_total": [120, 240]})
            rows.append(pool.validate(row, case, 2, 1, preallocate=True))
        report = pool.review(rows, 5, preallocate=True)
        self.assertEqual(report["modes"]["prepared"]["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        self.assertEqual(report["modes"]["prepared_total"]["decision"], "STOP_FOR_REVIEW")
        self.assertEqual(report["decision"], "STOP_FOR_REVIEW")
        bad = copy.deepcopy(rows[0])
        bad["observations_ns"]["prepared_total"] = [100, 200]
        with self.assertRaises(ValueError):
            pool.validate(bad, bad["case"], 2, 1, preallocate=True)

    def test_preallocation_memory_counts_include_reserved_and_spillover_stacks(self):
        expected = [("before", 0, 0, 0, 0), ("prepared", 0, 8, 8, 0),
                    ("retained", 64, 0, 64, 8), ("cached", 0, 8, 64, 8), ("dropped", 0, 0, 64, 8)]
        points = [{"checkpoint": name, "max_live": 64, "max_cached": 8,
                   "pool": {"live": live, "cached": cached, "allocations": allocated, "reuses": reuses}}
                  for name, live, cached, allocated, reuses in expected]
        row = {"case": "prepared", "count": 64, "checkpoints": points}
        pool.validate_memory(row)
        for index, field, value in [(1, "cached", 9), (2, "reuses", 64), (2, "allocations", 8), (4, "cached", 8)]:
            bad = copy.deepcopy(row)
            bad["checkpoints"][index]["pool"][field] = value
            with self.assertRaises(ValueError):
                pool.validate_memory(bad)

    def test_warm_results_do_not_hide_first_stack_allocation(self):
        rows = []
        for case in pool.common.REVIEW_CASES:
            row = timing(case)
            if case == "startup":
                row["observations_ns"]["first"] = [120, 240]
                row["observations_ns"]["fresh"] = [140, 280]
            rows.append(pool.validate(row, case, 2, 1))
        result = pool.review(rows, 5)
        self.assertEqual(result["modes"]["pooled"]["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        self.assertEqual(result["modes"]["lazy"]["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        self.assertEqual(result["decision"], "STOP_FOR_REVIEW")
        self.assertFalse(result["production_integration_authorized"])

    def test_missing_modes_samples_or_allocation_invariants_invalidate_results(self):
        base = timing()
        corrupt = []
        for field, value in [("protocol", "v1"), ("debug_assertions", True), ("max_cached", 9)]:
            corrupt.append({**copy.deepcopy(base), field: value})
        row = copy.deepcopy(base)
        row["observations_ns"].pop("first")
        corrupt.append(row)
        row = copy.deepcopy(base)
        row["observations_ns"]["pooled"] = [1]
        corrupt.append(row)
        row = copy.deepcopy(base)
        row["lazy_pool"]["allocations"] = 1
        corrupt.append(row)
        row = copy.deepcopy(base)
        row["warm_pool"]["allocations"] = 2
        corrupt.append(row)
        for row in corrupt:
            with self.subTest(row=row), self.assertRaises(ValueError):
                pool.validate(row, "startup", 2, 1)

    def test_cache_and_live_memory_bounds_are_verified(self):
        points = [{"checkpoint": name, "max_live": 64, "max_cached": 8,
                   "pool": {"live": live, "cached": cached, "allocations": allocated, "reuses": 0}}
                  for name, live, cached, allocated in [("before", 0, 0, 0), ("retained", 64, 0, 64),
                                                        ("cached", 0, 8, 64), ("dropped", 0, 0, 64)]]
        row = {"case": "pooled", "count": 64, "checkpoints": points}
        pool.validate_memory(row)
        for index, key, value in [(2, "cached", 9), (1, "live", 65), (3, "cached", 1)]:
            bad = copy.deepcopy(row)
            bad["checkpoints"][index]["pool"][key] = value
            with self.assertRaises(ValueError):
                pool.validate_memory(bad)


if __name__ == "__main__":
    unittest.main()
