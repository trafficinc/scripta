import importlib.util
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).with_name("world")
sys.path.insert(0,str(HERE))
SPEC = importlib.util.spec_from_file_location("native_reports",HERE/"native_run.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)
sys.path.pop(0)


class OrdinaryLayoutReports(unittest.TestCase):
    def test_borrowed_and_owned_transfer_counts(self):
        for case in ("startup","calls","yield_one","yield_many"):
            f=driver.FIXTURES[case];total=f["iterations"]*56;borrowed=case in driver.BORROWED
            row={"protocol":"native_world_v1","mode":"fiber","case":case,"source":f["source"],
                 "expected":f["expected"],"iterations":f["iterations"],"yields_per_task":f["yields"],
                 "transfers":0 if borrowed else 4*(f["yields"]+1)*total,"borrowed":total if borrowed else 0,
                 "owned":0 if borrowed else total,"emitted_bytes":0,"observations_ns":[100]*51}
            driver.validate(row,"fiber",case)
            row["transfers"]+=1
            with self.assertRaises(ValueError):driver.validate(row,"fiber",case)

    def rows(self):
        return [{"case":case,"values":{name:{"median_ns_per_task":value} for name,value in
                 (("direct",100),("fiber",104),("public_a",100),("public_b",100))}} for case in driver.CASES]

    def test_same_build_pass_cannot_hide_external_control_failure(self):
        rows=self.rows();rows[0]["values"]["direct"]["median_ns_per_task"]=105
        rows[0]["values"]["fiber"]["median_ns_per_task"]=109
        self.assertEqual(driver.review(rows,[{"median_ns_per_stack":2000}])["decision"],"STOP_FOR_REVIEW")

    def test_setup_and_missing_case_remain_gates(self):
        self.assertEqual(driver.review(self.rows(),[{"median_ns_per_stack":10000}])["decision"],"WITHIN_PROVISIONAL_THRESHOLD")
        self.assertEqual(driver.review(self.rows(),[{"median_ns_per_stack":10001}])["decision"],"STOP_FOR_REVIEW")
        with self.assertRaises(ValueError):driver.review([], [{"median_ns_per_stack":1000}])
