import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("world_report", Path(__file__).with_name("world") / "run.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)


class WorldReports(unittest.TestCase):
    def test_selected_handles_account_for_each_return_to_parent(self):
        for case,iterations,yields in [("startup",2000,0),("calls",5,0),("yield_one",5,1),("yield_many",5,100)]:
            expected=0 if case in driver.BORROWED else 4*(yields+1)*iterations*56
            row={"protocol":"deferred_world_v1","mode":"select_coroutine","case":case,"iterations":iterations,"yields_per_task":yields,"transfers":expected,"eager_handoffs":0,"observations_ns":[100]*51}
            driver.validate(row,"select_coroutine",case)
            row["transfers"]+=1
            with self.assertRaises(ValueError):driver.validate(row,"select_coroutine",case)

    def test_caller_loan_has_no_transfer_without_suspension(self):
        for case, iterations, yields in [("startup",2000,0),("yield_one",5,1),("yield_many",5,100)]:
            row = {"protocol":"deferred_world_v1","mode":"loan_coroutine","case":case,"iterations":iterations,
                   "yields_per_task":yields,"transfers":2*yields*iterations*56,"eager_handoffs":0,"observations_ns":[100]*51}
            driver.validate(row,"loan_coroutine",case)
            row["transfers"] += 4*iterations*56
            with self.assertRaises(ValueError): driver.validate(row,"loan_coroutine",case)

    def test_active_parent_includes_four_world_transfers_even_without_yield(self):
        row = {"protocol": "deferred_world_v1", "mode": "active_coroutine", "case": "startup", "iterations": 2000,
               "yields_per_task": 0, "transfers": 4*2000*56, "eager_handoffs": 0, "observations_ns": [100] * 51}
        driver.validate(row, "active_coroutine", "startup")
        row["transfers"] = 0
        with self.assertRaises(ValueError):
            driver.validate(row, "active_coroutine", "startup")

    def test_parent_mode_enforces_budget_without_inventing_a_wrapper_measurement(self):
        rows = [{"case": case, "direct": {"median_ns_per_task": 100},
                 "coroutine": {"median_ns_per_task": 104}, "reference_direct": {"median_ns_per_task": 100},
                 "reference_coroutine": {"median_ns_per_task": 103}} for case in driver.CASES]
        self.assertEqual(driver.review(rows, [{"median_ns_per_task": 2000}], ("coroutine",))["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        self.assertFalse(any(row["over_threshold"] for row in driver.compare_reference(rows, ("direct", "coroutine"))))
        rows[0]["coroutine"]["median_ns_per_task"] = 106
        self.assertEqual(driver.review(rows, [{"median_ns_per_task": 2000}], ("coroutine",))["decision"], "STOP_FOR_REVIEW")

    def test_parent_coroutine_transfers_are_checked_for_explicit_yields(self):
        row = {"protocol": "deferred_world_v1", "mode": "parent_coroutine", "case": "yield_one", "iterations": 5,
               "yields_per_task": 1, "transfers": 560, "eager_handoffs": 0, "observations_ns": [100] * 51}
        driver.validate(row, "parent_coroutine", "yield_one")
        row["transfers"] = 0
        with self.assertRaises(ValueError):
            driver.validate(row, "parent_coroutine", "yield_one")

    def test_slower_direct_control_cannot_hide_a_whole_task_regression(self):
        rows = [{"case": case, "direct": {"median_ns_per_task": 110}, "wrapper": {"median_ns_per_task": 111},
                 "coroutine": {"median_ns_per_task": 112}, "reference_direct": {"median_ns_per_task": 100},
                 "reference_coroutine": {"median_ns_per_task": 103}} for case in driver.CASES]
        self.assertLess(112/110,1.05)
        self.assertTrue(all(row["over_threshold"] for row in driver.compare_reference(rows)))

    def test_unexpected_transfer_on_synchronous_coroutine_is_rejected(self):
        row = {"protocol": "deferred_world_v1", "mode": "coroutine", "case": "startup", "iterations": 2000,
               "yields_per_task": 0, "transfers": 1, "eager_handoffs": 0, "observations_ns": [100] * 51}
        with self.assertRaises(ValueError):
            driver.validate(row, "coroutine", "startup")

    def test_fiber_execution_and_setup_budgets_are_independent(self):
        rows = [{"case": case, "direct": {"median_ns_per_task": 100},
                 "wrapper": {"median_ns_per_task": 101}, "coroutine": {"median_ns_per_task": 104}} for case in driver.CASES]
        setup = [{"median_ns_per_task": 10_000}]
        self.assertEqual(driver.review(rows, setup)["decision"], "WITHIN_PROVISIONAL_THRESHOLD")
        setup[0]["median_ns_per_task"] = 10_001
        self.assertEqual(driver.review(rows, setup)["decision"], "STOP_FOR_REVIEW")
        setup[0]["median_ns_per_task"] = 3000
        rows[0]["coroutine"]["median_ns_per_task"] = 106
        self.assertEqual(driver.review(rows, setup)["decision"], "STOP_FOR_REVIEW")

    def test_missing_case_cannot_establish_a_gate_pass(self):
        with self.assertRaises(ValueError):
            driver.review([], [{"median_ns_per_task": 2000}])

    def test_parked_group_must_release_all_activation_scopes(self):
        row = {"protocol": "deferred_world_v1", "mode": "group", "case": "parked8", "iterations": 8,
               "yields_per_task": 1, "transfers": 31*56, "eager_handoffs": 0, "observations_ns": [100] * 51,
               "resume_ns": [100] * 51, "collect_ns": [100] * 51, "peak_live_scopes": 17, "final_live_scopes": 2}
        with self.assertRaises(ValueError):
            driver.validate(row, "group", "parked8")
