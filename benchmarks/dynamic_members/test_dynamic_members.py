import importlib.util
import json
import os
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location('dispatch_benchmark', ROOT / 'run.py')
benchmark = importlib.util.module_from_spec(spec)
spec.loader.exec_module(benchmark)


class DynamicBenchmarkTests(unittest.TestCase):
    def test_checksums_match_independent_step_accumulation(self):
        for n in (1, 2, 7, 40):
            for mode in benchmark.MODES:
                value = total = 0
                for i in range(n):
                    value += 1 + (i % 2 if mode == 'alternating' else 0)
                    total += value
                self.assertEqual(benchmark.expected(mode, n), [value, total])

    def test_invalid_times_and_checksums_are_rejected(self):
        valid = {'elapsed_ms': [1.0], 'checksums': [[3, 4]]}
        self.assertEqual(benchmark.validate(valid, 'alternating', 2, 1, 2), [1.0])
        for payload in [
            {'elapsed_ms': [float('nan')], 'checksums': [[3, 4]]},
            {'elapsed_ms': [True], 'checksums': [[3, 4]]},
            {'elapsed_ms': [100.0], 'checksums': [[3, 4]]},
            {'elapsed_ms': [1.0], 'checksums': [[3, 5]]},
            {'elapsed_ms': [1.0], 'checksums': [[3, 4.0]]},
            {'elapsed_ms': [], 'checksums': []},
        ]:
            with self.subTest(payload=payload), self.assertRaises(ValueError):
                benchmark.validate(payload, 'alternating', 2, 1, 2)

    def test_available_reference_workers_and_optional_scripta_have_matching_results(self):
        commands, _ = benchmark.comparison.resolve_commands(
            os.environ.get('SCRIPTA_DYNAMIC_BINARY', '__not_requested__'), 'php', 'python3')
        self.assertIn('python', commands)
        for runtime, command in commands.items():
            extension = {'php': 'php', 'python': 'py', 'scripta': 'scripta'}[runtime]
            for mode in benchmark.MODES:
                child = subprocess.run(command + [str(ROOT / 'fixtures' / (mode + '.' + extension)), '7', '2'],
                                       capture_output=True, env=benchmark.comparison.environment(), timeout=30)
                self.assertEqual(child.returncode, 0, child.stderr)
                payload = json.loads(child.stdout)
                self.assertEqual(payload['checksums'], [benchmark.expected(mode, 7)] * 2)


if __name__ == '__main__':
    unittest.main()
