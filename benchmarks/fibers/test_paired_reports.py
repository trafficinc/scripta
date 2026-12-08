import importlib.util
from pathlib import Path
import sys
import unittest

HERE=Path(__file__).with_name("world")
sys.path.insert(0,str(HERE))
SPEC=importlib.util.spec_from_file_location("paired_reports",HERE/"paired_run.py")
driver=importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)
sys.path.pop(0)


class PairedReports(unittest.TestCase):
    def row(self,mode="paired",case="startup"):
        f=driver.FIXTURES[case];total=0 if mode=="paired_aa" else f["iterations"]*56
        borrowed=case in driver.BORROWED;reverse=mode=="paired_reverse"
        return {"protocol":"native_paired_v1","mode":mode,"case":case,"source":f["source"],
                "expected":f["expected"],"iterations":f["iterations"],"a_kind":"direct",
                "b_kind":"direct" if mode=="paired_aa" else "fiber","initial_first_b":reverse,
                "warmup_pairs":5,"fiber_tasks":total,"borrowed":total if borrowed else 0,
                "owned":0 if borrowed else total,"transfers":0 if borrowed else 4*total,
                "emitted_bytes":1000*2*56*f["iterations"] if case in ("output","output_hints") else 0,
                "pairs":[{"first":"A" if ((i+5)%2==0)^reverse else "B","a_ns":100,"b_ns":104} for i in range(51)]}

    def test_real_fiber_and_aa_counts_and_order(self):
        for mode in driver.MODES:
            for case in ("startup","calls","output"):
                r=driver.validate(self.row(mode,case),mode,case)
                self.assertEqual(r["median_paired_ratio"],1.04)
                self.assertEqual(r["paired_ratios_by_first"],{"A":1.04,"B":1.04})

    def test_changed_order_or_omitted_pairs_are_rejected(self):
        for change in ("order","count","time","transfers"):
            r=self.row()
            if change=="order":r["pairs"][0]["first"]="A"
            if change=="count":r["pairs"].pop()
            if change=="time":r["pairs"][0]["b_ns"]=True
            if change=="transfers":r["transfers"]=1
            with self.assertRaises(ValueError):driver.validate(r,"paired","startup")

    def test_summary_retains_order_specific_results(self):
        rows=[]
        for case in driver.CASES:
            values={mode:driver.validate(self.row(mode,case),mode,case) for mode in driver.MODES}
            for v in values.values():v["paired_ratios_by_first"]={"A":1.01,"B":1.07}
            values.update(public_a={"median_ns_per_task":100},public_b={"median_ns_per_task":103})
            rows.append({"case":case,"values":values})
        summary=driver.summarize(rows)
        self.assertEqual(summary[0]["modes"]["paired"]["by_first"],{"A":1.01,"B":1.07})
        self.assertEqual(summary[0]["external_aa_median_ratio"],1.03)

    def test_missing_case_cannot_establish_a_diagnostic(self):
        with self.assertRaises(ValueError):driver.summarize([])
