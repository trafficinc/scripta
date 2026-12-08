import importlib.util
import json
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location("suspend_probe", Path(__file__).with_name("suspend.py"))
probe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(probe)


class SuspensionProtocol(unittest.TestCase):
    def timing(self):
        config = probe.CONFIGS[0]
        row = {"protocol": "public_suspend_v1", "debug_assertions": False,
               **dict(zip(("width", "chunk", "cycles", "order", "registry"), config)),
               "rows": [{"sample": i, "fiber": f, "execution_ns": 200 if f else 100,
                         "setup_ns": 1, "cleanup_ns": 1} for i in range(9) for f in (False, True)]}
        return config, row

    def test_rejects_debug_workers_incomplete_pairs_and_wrong_cases(self):
        config, row = self.timing()
        self.assertEqual(probe.validate_timing(row, config), [2] * 7)
        for change in ({"debug_assertions": True}, {"width": 63}, {"rows": row["rows"][:-1]}, {"rows": row["rows"][:-1] + [row["rows"][0]]}):
            with self.assertRaises(ValueError):
                probe.validate_timing({**row, **change}, config)

    def test_warmup_outliers_do_not_promote_failed_execution_review(self):
        records = []
        for config in probe.CONFIGS:
            _, row = self.timing()
            row.update(dict(zip(("width", "chunk", "cycles", "order", "registry"), config)))
            for r in row["rows"][:4]:
                r["execution_ns"] = 10000000 if not r["fiber"] else 1
            records.append({"config": config, "result": row})
        for r in probe.summarize(records):
            self.assertEqual(r["median_ratio"], 2)
            self.assertTrue(r["over_5_percent"])
            self.assertEqual(r["pairs"], 7)

    def test_empty_direct_phases_can_round_to_zero_but_execution_cannot(self):
        config, row = self.timing()
        for r in row["rows"]:
            if not r["fiber"]:
                r.update(setup_ns=0, cleanup_ns=0)
        probe.validate_timing(row, config)
        row["rows"][0]["execution_ns"] = 0
        with self.assertRaises(ValueError):
            probe.validate_timing(row, config)

    def test_lf_and_crlf_worker_receipts_preserve_protocol_checks(self):
        config, row = self.timing()
        payload = json.dumps(row).encode("utf-8")
        for ending in (b"\n", b"\r\n"):
            self.assertEqual(probe.validate_timing(json.loads(payload + ending), config), [2] * 7)
            receipt = b'{"protocol":"public_suspend_memory_v1","checkpoint":"before","drops":0}' + ending
            probe.validate_memory_point(json.loads(receipt), 0)

    def test_memory_receipts_require_correct_order_and_exact_resource_drops(self):
        for index, stage in enumerate(probe.STAGES):
            drops = 0 if stage in ("before", "parked") else 2048 if stage == "dropped" else int(stage.split("_")[1]) * 16
            row = {"protocol": "public_suspend_memory_v1", "checkpoint": stage, "drops": drops}
            probe.validate_memory_point(row, index)
            with self.assertRaises(ValueError):
                probe.validate_memory_point({**row, "drops": drops + 1}, index)
        with self.assertRaises(ValueError):
            probe.validate_memory_point({"protocol": "public_suspend_memory_v1", "checkpoint": "dropped", "drops": 2048}, 0)


class SuspensionSamples(unittest.TestCase):
    def test_profiles_cannot_mix_synchronous_and_fiber_work(self):
        spec = importlib.util.spec_from_file_location("suspend_sample", Path(__file__).with_name("suspend_sample.py"))
        sample = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(sample)
        row = {"protocol": "public_suspend_v1", "debug_assertions": False, "width": 4,
               "chunk": 0, "cycles": 1000000, "order": "rotate", "registry": 256,
               "rows": [{"fiber": True}]}
        sample.validate(row, "fiber")
        with self.assertRaises(ValueError):
            sample.validate(row, "direct")
        sample.validate({"protocol": "public_suspend_group_profile_v1", "groups": 12}, "setup")
        with self.assertRaises(ValueError):
            sample.validate({"protocol": "public_suspend_group_profile_v1", "groups": 0}, "setup")
