import importlib.util
from pathlib import Path
import subprocess
import unittest

SPEC = importlib.util.spec_from_file_location("cli_bench", Path(__file__).with_name("cli") / "bench.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)


class CliProcessBenchmark(unittest.TestCase):
    def test_flags_are_before_script_and_workload_flags_after(self):
        for mode in driver.MODES:
            args = driver.command(mode, "baseline", "candidate", "config", "source", "fixture")
            self.assertEqual(args[0], "baseline" if mode == "default_sync" else "candidate")
            if mode in ("scoped_sync", "fiber"):
                self.assertLess(args.index("--experimental-fibers"), args.index("source"))
            else:
                self.assertNotIn("--experimental-fibers", args)
            self.assertEqual("--fiber" in args, mode == "fiber")

    def test_nonzero_exit_bad_checksum_or_stderr_are_not_timings(self):
        for code, stdout, stderr in ((1, "42\n", ""), (0, "41\n", ""), (0, "42\n", "warning")):
            with self.assertRaises(ValueError):
                driver.validate(subprocess.CompletedProcess([], code, stdout, stderr), "startup")
        driver.validate(subprocess.CompletedProcess([], 0, "42\n", ""), "startup")
