"""Cleanup boundaries using disposable repositories; never clean the real workspace."""
from contextlib import redirect_stderr, redirect_stdout
import io
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import clean_local


class CleanupTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name).resolve()
        self.git('init', '-q')

    def git(self, *args):
        return subprocess.run(['git', '-C', str(self.root), *args], check=True,
                              capture_output=True)

    def write(self, name, content=b'fixture\n'):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        return path

    def run_cleanup(self, *args):
        output = io.StringIO()
        with patch.object(clean_local, 'ROOT', self.root), redirect_stdout(output), redirect_stderr(output):
            status = clean_local.main(list(args))
        return status, output.getvalue()

    def link_directory(self, link, target):
        try:
            link.symlink_to(target, target_is_directory=True)
        except OSError as error:
            if getattr(error, 'winerror', None) != 1314:
                raise
            subprocess.run(
                ['powershell.exe', '-NoProfile', '-NonInteractive', '-Command',
                 '$ErrorActionPreference = "Stop"; '
                 'New-Item -ItemType Junction -Path $env:SCRIPTA_TEST_LINK '
                 '-Target $env:SCRIPTA_TEST_TARGET | Out-Null'],
                env={**os.environ, 'SCRIPTA_TEST_LINK': str(link),
                     'SCRIPTA_TEST_TARGET': str(target)},
                check=True, capture_output=True,
            )

    def test_preview_and_apply_preserve_project_and_optional_records(self):
        for newline in (b'\n', b'\r\n'):
            with self.subTest(newline=newline):
                source = self.write('crates/example/src/lib.rs', b'// source' + newline)
                manifest = self.write('Cargo.toml', b'[workspace]' + newline)
                self.git('add', 'crates', 'Cargo.toml')
                preserved = [source, manifest]
                preserved.append(self.write('.temp/experiment.py', b'# retained work' + newline))
                for name in ('Cargo.lock', 'rust-toolchain.toml', 'docs/notes.md',
                             'examples/new.scripta', '.env', '.scripta/packages/local.txt',
                             'dist/validation.json', 'benchmarks/results/local.json',
                             'benchmarks/evidence/receipt.json', 'benchmarks/comparison/work.py'):
                    preserved.append(self.write(name))
                snapshots = {path: path.read_bytes() for path in preserved}
                artifact = self.write('target/debug/scripta', b'build output')
                cache = self.write('scripts/__pycache__/helper.pyc')
                status, output = self.run_cleanup()
                self.assertEqual(status, 0, output)
                self.assertIn('Preview only', output)
                self.assertTrue(artifact.exists())
                self.assertTrue(cache.exists())
                status, output = self.run_cleanup('--apply')
                self.assertEqual(status, 0, output)
                self.assertFalse(artifact.exists())
                self.assertFalse(cache.exists())
                self.assertEqual({path: path.read_bytes() for path in preserved}, snapshots)
                self.assertTrue((self.root / '.git').is_dir())

    def test_optional_outputs_require_flags_and_apply_is_repeatable(self):
        dist = self.write('dist/validation.json')
        results = self.write('benchmarks/results/local.json')
        temp = self.write('.temp/benchmark/evidence.json')
        status, output = self.run_cleanup('--dist', '--benchmark-results', '--temp')
        self.assertEqual(status, 0, output)
        self.assertIn('8.0 B  .temp', output)
        self.assertIn('Preview only', output)
        self.assertTrue(dist.exists())
        self.assertTrue(results.exists())
        self.assertTrue(temp.exists())
        self.assertEqual(self.run_cleanup('--dist', '--apply')[0], 0)
        self.assertFalse(dist.exists())
        self.assertTrue(results.exists())
        self.assertTrue(temp.exists())
        status, output = self.run_cleanup('--temp', '--apply')
        self.assertEqual(status, 0, output)
        self.assertFalse(temp.exists())
        self.assertTrue(results.exists())
        for _ in range(2):
            status, output = self.run_cleanup('--benchmark-results', '--temp', '--apply')
            self.assertEqual(status, 0, output)
        self.assertFalse(results.exists())

    def test_tracked_or_staged_candidates_stop_all_removal(self):
        for name in ('target/keep.txt', 'dist/keep.txt', 'scripts/__pycache__/keep.pyc',
                     'benchmarks/results/keep.json', '.temp/keep.py'):
            with self.subTest(name=name):
                protected = self.write(name)
                self.git('add', '-f', name)
                artifact = self.write('target/debug/output')
                status, output = self.run_cleanup('--apply', '--dist', '--benchmark-results', '--temp')
                self.assertEqual(status, 1, output)
                self.assertIn('tracked', output)
                self.assertTrue(protected.exists())
                self.assertTrue(artifact.exists())
                self.git('rm', '--cached', '-f', name)

    def test_missing_tracked_file_still_protects_candidate(self):
        for name in ('target/deleted.txt', '.temp/deleted.txt'):
            with self.subTest(name=name):
                path = self.write(name)
                self.git('add', '-f', name)
                path.unlink()
                artifact = self.write('target/debug/output')
                status, output = self.run_cleanup('--apply', '--temp')
                self.assertEqual(status, 1, output)
                self.assertTrue(artifact.exists())
                self.git('rm', '--cached', '-f', name)

    def test_symlink_candidates_and_descendants_are_rejected(self):
        # Use another disposable directory to verify the outside destination survives.
        with tempfile.TemporaryDirectory() as directory:
            outside = Path(directory)
            sentinel = outside / 'keep.txt'
            sentinel.write_bytes(b'keep')
            for name in ('target', 'target/nested', '.temp', '.temp/nested'):
                with self.subTest(name=name):
                    link = self.root / name
                    link.parent.mkdir(parents=True, exist_ok=True)
                    self.link_directory(link, outside)
                    status, output = self.run_cleanup('--apply', '--temp')
                    self.assertEqual(status, 1, output)
                    self.assertEqual(sentinel.read_bytes(), b'keep')
                    self.assertTrue(link.samefile(outside))
                    if link.is_symlink():
                        link.unlink()
                    else:
                        link.rmdir()

    def test_symlink_cache_parent_is_not_traversed(self):
        cache = self.write('external/__pycache__/keep.pyc')
        self.link_directory(self.root / 'scripts', self.root / 'external')
        status, output = self.run_cleanup('--apply')
        self.assertEqual(status, 0, output)
        self.assertTrue(cache.exists())

    def test_nested_git_metadata_is_preserved(self):
        for name in ('target/vendor/.git/config', 'target/worktree/.git',
                     '.temp/vendor/.git/config', '.temp/worktree/.git'):
            with self.subTest(name=name):
                protected = self.write(name)
                artifact = self.write('target/debug/output')
                status, output = self.run_cleanup('--apply', '--temp')
                self.assertEqual(status, 1, output)
                self.assertIn('Git metadata', output)
                self.assertTrue(protected.exists())
                self.assertTrue(artifact.exists())
                protected.unlink()
                if protected.name != '.git':
                    protected.parent.rmdir()

    def test_unexpected_file_at_directory_path_is_preserved(self):
        path = self.write('target')
        status, output = self.run_cleanup('--apply')
        self.assertEqual(status, 1, output)
        self.assertEqual(path.read_bytes(), b'fixture\n')

    def test_git_failure_prevents_removal(self):
        artifact = self.write('target/debug/output')
        with patch.object(clean_local, 'git_tracked', side_effect=FileNotFoundError('git unavailable')):
            status, output = self.run_cleanup('--apply')
        self.assertEqual(status, 1, output)
        self.assertTrue(artifact.exists())

    def test_repository_root_is_required(self):
        child = self.root / 'child'
        child.mkdir()
        with self.assertRaisesRegex(ValueError, 'repository root'):
            clean_local.git_tracked(child)

    def test_escaping_paths_are_rejected(self):
        for path in (Path('..'), self.root, Path('.')):
            with self.subTest(path=path), self.assertRaises(ValueError):
                clean_local.inspect(self.root, path, [])

    def test_deletion_failure_is_reported(self):
        artifact = self.write('target/debug/output')
        with patch.object(clean_local.shutil, 'rmtree', side_effect=PermissionError('denied')):
            status, output = self.run_cleanup('--apply')
        self.assertEqual(status, 1, output)
        self.assertIn('Cleanup stopped', output)
        self.assertTrue(artifact.exists())


if __name__ == '__main__':
    unittest.main()
