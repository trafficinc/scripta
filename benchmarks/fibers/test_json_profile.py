import importlib.util
from pathlib import Path
import json
import subprocess
import unittest

SPEC = importlib.util.spec_from_file_location("json_profile", Path(__file__).with_name("cli") / "json_profile.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)


class JsonProfile(unittest.TestCase):
    def test_exact_payload_sizes_and_unambiguous_checksums(self):
        for size in driver.SIZES:
            value = driver.payload(size)
            self.assertEqual(len(value), size)
            self.assertEqual(json.loads(value)["answer"], 42)
        for count in driver.COUNTS:
            self.assertIn(f"$n < {count}", driver.source(count))
            driver.validate(subprocess.CompletedProcess([], 0, f"{42 * count}\n", ""), count)
            with self.assertRaises(ValueError):
                driver.validate(subprocess.CompletedProcess([], 0, "42\n", ""), count)
            for code, stderr in ((1, ""), (0, "warning")):
                with self.assertRaises(ValueError):
                    driver.validate(subprocess.CompletedProcess([], code, f"{42 * count}\n", stderr), count)

    def test_both_modes_pay_group_setup_and_only_fibers_select_task_branch(self):
        for selected in (False, True):
            args = driver.command("worker", "config", "script", "input", selected)
            self.assertLess(args.index("--experimental-fibers"), args.index("script"))
            self.assertEqual("--fiber" in args, selected)
