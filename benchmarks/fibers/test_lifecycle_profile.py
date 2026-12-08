import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("lifecycle_profile", Path(__file__).with_name("world") / "lifecycle_profile.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)


class LifecycleProtocol(unittest.TestCase):
    def row(self):
        return {"protocol": "native_lifecycle_profile_v1", "phase": "full",
                "iterations": 8192, "runtime_bytes": 896, "transfers": 0,
                "admitted": 1, "owned": 0, "borrowed": 56 * 8192,
                "observations_ns": [8192] * 51}

    def test_complete_observations(self):
        self.assertEqual(driver.validate(self.row(), "full"), 1)

    def test_incomplete_or_corrupt_observations_rejected(self):
        for observations in ([8192] * 50, [8192] * 50 + [0], [8192] * 50 + [True]):
            row = self.row()
            row["observations_ns"] = observations
            with self.assertRaises(ValueError):
                driver.validate(row, "full")

    def test_wrong_layout_or_unrestored_state_rejected(self):
        for key, value in (("runtime_bytes", 1296), ("admitted", 2), ("transfers", 1),
                           ("borrowed", 0), ("owned", 1), ("phase", "direct")):
            row = self.row()
            row[key] = value
            with self.assertRaises(ValueError):
                driver.validate(row, "full")
