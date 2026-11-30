"""Check evidence parsing and static-CRT rejection without native toolchains."""
import os
import contextlib
import io
import json
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from validate_native import ROOT, TEST_PHASES, Validation, digest, test_counts, windows_imports


class EvidenceTests(unittest.TestCase):
    def phase(self, root, name):
        validation = Validation('x86_64-pc-windows-msvc', root / name, name)
        validation.record.update(compiler='rustc fixture\nhost: x86_64-pc-windows-msvc\n',
                                 source_revision='a' * 40, source_date_epoch='1234567890')
        def completed(command, **options):
            if command[:2] == ['cargo', 'test']:
                options['stdout'].write('test result: ok. 12 passed; 0 failed; 1 ignored;\n')
            return subprocess.CompletedProcess(command, 0)
        with contextlib.redirect_stdout(io.StringIO()), patch.object(validation, 'setup'), \
                patch.object(validation, 'package') as package, \
                patch('validate_native.subprocess.run', side_effect=completed):
            validation.execute()
            self.assertEqual(package.call_count, int(name == 'full'))
        validation.save()
        return validation

    def reports(self, root):
        for phase in TEST_PHASES:
            validation = self.phase(root, phase)
            # Setup is separate from phase orchestration in this fixture.
            for name, command, text in [
                ('toolchain', ['rustup', 'toolchain', 'install', 'fixture'], ''),
                ('compiler', ['rustc', '--version', '--verbose'], validation.record['compiler']),
                ('revision', ['git', 'rev-parse', 'HEAD'], validation.record['source_revision']),
                ('epoch', ['git', 'show', '-s', '--format=%ct', 'HEAD'], validation.record['source_date_epoch']),
            ]:
                log = validation.logs / (name + '.log')
                log.write_text(json.dumps(command) + '\n' + text + '\n', encoding='utf-8')
                validation.record['steps'].append({'name': name, 'command': command, 'exit_code': 0,
                                                    'log': 'logs/' + name + '.log'})
            validation.save()

    def packager(self, root):
        validation = Validation('x86_64-pc-windows-msvc', root, 'package')
        validation.record.update(compiler='rustc fixture\nhost: x86_64-pc-windows-msvc\n',
                                 source_revision='a' * 40, source_date_epoch='1234567890')
        return validation

    def test_parallel_phases_partition_all_existing_checks_and_never_package(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            full = self.phase(root, 'full')
            phases = [self.phase(root, name) for name in TEST_PHASES]
            tests = [test for phase in phases for test in phase.record['tests']]
            self.assertEqual(len(tests), 6)
            self.assertEqual(set(tests), set(full.record['tests']))
            self.assertEqual(set(tests), {
                'tests-debug-default', 'tests-debug-all-features', 'tests-debug-minimal',
                'tests-dist-default', 'tests-dist-all-features', 'tests-dist-minimal'})
            steps = [step['name'] for phase in phases for step in phase.record['steps']]
            for required in ('format', 'validation-script-tests', 'clippy', *tests):
                self.assertEqual(steps.count(required), 1)
            self.assertEqual(set(steps), {step['name'] for step in full.record['steps']})
            for phase in phases:
                self.assertEqual(phase.record['status'], 'passed')
                self.assertFalse(phase.record['packages'])
                for step in phase.record['steps']:
                    if step['name'].startswith('tests-'):
                        self.assertEqual(step['command'][-3:], ['--locked', '--target', phase.target])
                        self.assertEqual('--profile' in step['command'], phase.phase != 'debug')
                    self.assertGreaterEqual(step['elapsed_seconds'], 0)

    def test_package_requires_all_matching_reports_and_keeps_exact_logs(self):
        for newline in (b'\n', b'\r\n'):
            with self.subTest(newline=newline), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                self.reports(root / 'inputs')
                for path in (root / 'inputs').glob('*/validation.json'):
                    record = json.loads(path.read_bytes())
                    if newline == b'\r\n':
                        for step in record['steps']:
                            step['log'] = step['log'].replace('/', '\\')
                    path.write_bytes((json.dumps(record, indent=2) + '\n').encode().replace(b'\n', newline))
                    for log in (path.parent / 'logs').glob('*.log'):
                        log.write_bytes(log.read_text(encoding='utf-8').encode('utf-8').replace(b'\n', newline))
                validation = self.packager(root / 'output')
                with patch.object(validation, 'setup'), patch.object(validation, 'package') as package:
                    validation.execute(root / 'inputs')
                package.assert_called_once_with()
                self.assertEqual(validation.record['status'], 'passed')
                self.assertEqual(len(validation.record['tests']), 6)
                for phase in TEST_PHASES:
                    copied = root / 'output/test-phases' / phase
                    original = root / 'inputs' / phase
                    self.assertEqual((copied / 'validation.json').read_bytes(), (original / 'validation.json').read_bytes())
                    self.assertEqual(validation.record['test_phases'][phase]['sha256'], digest(copied / 'validation.json'))
                    for log in (original / 'logs').glob('*.log'):
                        self.assertEqual(log.read_bytes(), (copied / 'logs' / log.name).read_bytes())

    def test_incomplete_failed_mismatched_or_tampered_reports_block_packaging(self):
        reasons = ('missing', 'duplicate', 'failed', 'target', 'compiler', 'source_revision',
                   'source_date_epoch', 'tests', 'counts', 'invalid-count', 'step', 'command',
                   'log', 'path', 'failed-log', 'clippy', 'format', 'script-tests', 'identity-log')
        for reason in reasons:
            with self.subTest(reason=reason), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                inputs = root / 'inputs'
                self.reports(inputs)
                phase = 'debug' if reason in ('clippy', 'format', 'script-tests') else 'dist-default'
                path = inputs / phase / 'validation.json'
                record = json.loads(path.read_bytes())
                step_name = {'clippy': 'clippy', 'format': 'format', 'script-tests': 'validation-script-tests',
                             'identity-log': 'compiler'}.get(reason, 'tests-' + ('debug' if phase == 'debug' else 'dist') + '-default')
                step = next(s for s in record['steps'] if s['name'] == step_name)
                log = path.parent / step['log']
                if reason == 'missing':
                    shutil.rmtree(inputs / 'dist-all-features')
                elif reason == 'duplicate':
                    shutil.copytree(inputs / 'debug', inputs / 'duplicate')
                elif reason == 'failed':
                    record['status'] = 'failed'
                elif reason in ('target', 'compiler', 'source_revision', 'source_date_epoch'):
                    record[reason] = 'different'
                elif reason == 'tests':
                    record['tests'].pop('tests-dist-minimal')
                elif reason == 'counts':
                    record['tests']['tests-dist-default']['passed'] += 1
                elif reason == 'invalid-count':
                    record['tests']['tests-dist-default']['ignored'] = True
                elif reason == 'step':
                    step['exit_code'] = 1
                elif reason == 'command':
                    step['command'].remove('--locked')
                    text = log.read_text()
                    log.write_text(json.dumps(step['command']) + '\n' + text.partition('\n')[2])
                elif reason == 'log':
                    log.unlink()
                elif reason == 'path':
                    step['log'] = '../outside.log'
                elif reason == 'failed-log':
                    log.write_text(log.read_text().replace('ok. 12 passed; 0 failed', 'FAILED. 11 passed; 1 failed'))
                elif reason in ('clippy', 'format', 'script-tests'):
                    step['command'].pop()
                    text = log.read_text()
                    log.write_text(json.dumps(step['command']) + '\n' + text.partition('\n')[2])
                elif reason == 'identity-log':
                    log.write_text(json.dumps(step['command']) + '\nwrong compiler\n')
                path.write_text(json.dumps(record), encoding='utf-8')
                validation = self.packager(root / 'output')
                with patch.object(validation, 'setup'), patch.object(validation, 'package') as package:
                    with self.assertRaises((RuntimeError, ValueError)):
                        validation.execute(inputs)
                    package.assert_not_called()

    def test_separate_package_keeps_dependency_archive_smoke_and_repack_checks(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            validation = self.packager(root / 'evidence')
            binary = root / 'target' / validation.target / 'dist/scripta.exe'
            binary.parent.mkdir(parents=True)
            binary.write_bytes(b'fixture binary')
            commands = []
            def completed(label, command):
                commands.append((label, command))
                if label == 'workspace-version':
                    return '0.2.2'
                if label == 'version-standard':
                    return 'extensions: sqlite\ncommit: ' + 'a' * 40 + '\n'
                if label in ('package-standard', 'repack-standard'):
                    destination = Path(command[command.index('--out-dir') + 1])
                    destination.mkdir(exist_ok=True)
                    (destination / ('scripta-0.2.2-' + validation.target + '.zip')).write_bytes(b'fixture archive')
                return ''
            with patch('validate_native.ROOT', root), patch.object(validation, 'cargo') as cargo, \
                    patch.object(validation, 'run', side_effect=completed), \
                    patch.object(validation, 'dependencies', return_value=['KERNEL32.dll']) as dependencies:
                validation.package()
            dependencies.assert_called_once_with('standard', binary)
            self.assertEqual(cargo.call_args_list[-1].args,
                             ('build-standard', ['build', '-p', 'scr-cli', '--profile', 'dist']))
            self.assertEqual([name for name, _ in commands], [
                'workspace-version', 'version-standard', 'package-standard', 'verify-standard',
                'smoke-standard', 'checksums-standard', 'verify-checksums-standard', 'repack-standard'])
            package = validation.record['packages']['standard']
            self.assertEqual(package['binary_sha256'], digest(binary))
            self.assertEqual(package['extensions'], ['sqlite'])
            self.assertEqual(package['identical_input_repack'], 'passed')
            self.assertEqual(package['offline_package_smoke'], 'passed')

    def test_counts_accept_complete_success_and_reject_failed_or_missing_results(self):
        self.assertEqual(test_counts('test result: ok. 12 passed; 0 failed; 0 ignored;\ntest result: ok. 2 passed; 0 failed; 0 ignored;'), {'passed': 14, 'failed': 0, 'ignored': 0})
        for text in ['', 'test result: FAILED. 1 passed; 1 failed; 0 ignored;']:
            with self.assertRaises(RuntimeError):
                test_counts(text)

    def test_static_crt_audit_rejects_dynamic_runtime_dlls(self):
        self.assertEqual(windows_imports('    KERNEL32.dll\n    bcrypt.dll\n'), ['bcrypt.dll', 'KERNEL32.dll'])
        for name in ['VCRUNTIME140.dll', 'MSVCP140.dll', 'ucrtbase.dll', 'api-ms-win-crt-runtime-l1-1-0.dll', 'libcrypto-3.dll', 'sqlite3.dll']:
            with self.assertRaises(RuntimeError):
                windows_imports('    KERNEL32.dll\n    ' + name + '\n')
        with self.assertRaises(RuntimeError):
            windows_imports('no dependency evidence')

    def test_ignored_fixtures_are_recorded_without_blocking_builds(self):
        for newline in (b'\n', b'\r\n'):
            with self.subTest(newline=newline):
                results = newline.join([
                    b'test tls_connection ... ignored, requires disposable verified-TLS MySQL fixture',
                    b'test result: ok. 0 passed; 0 failed; 1 ignored;',
                    b'test invocation::InvocationArgument - compile fail ... ok',
                    b'test result: ok. 1 passed; 0 failed; 0 ignored;',
                    b'',
                ]).decode('ascii')
                self.assertEqual(test_counts(results), {'passed': 1, 'failed': 0, 'ignored': 1})
                with self.assertRaises(RuntimeError):
                    test_counts(results + 'test result: FAILED. 0 passed; 1 failed; 0 ignored;')

    def test_evidence_parsers_accept_lf_and_crlf_without_hiding_failures(self):
        for newline in (b'\n', b'\r\n'):
            with self.subTest(newline=newline):
                results = newline.join([
                    b'running 2 tests',
                    b'test result: ok. 2 passed; 0 failed; 0 ignored;',
                    b'test result: ok. 3 passed; 0 failed; 0 ignored;',
                    b'',
                ]).decode('ascii')
                self.assertEqual(test_counts(results), {'passed': 5, 'failed': 0, 'ignored': 0})
                for row in (b'test result: FAILED. 0 passed; 1 failed; 0 ignored;',
                            b'test result: ok. 0 passed; 1 failed; 1 ignored;'):
                    with self.assertRaises(RuntimeError):
                        test_counts(results + row.decode('ascii') + newline.decode('ascii'))
                imports = newline.join([b'    KERNEL32.dll', b'    bcrypt.dll', b'']).decode('ascii')
                self.assertEqual(windows_imports(imports), ['bcrypt.dll', 'KERNEL32.dll'])
                with self.assertRaises(RuntimeError):
                    windows_imports(imports + '    VCRUNTIME140.dll' + newline.decode('ascii'))

    def test_windows_style_checkout_keeps_scripts_lf_and_snapshots_byte_exact(self):
        fixtures = {
            'examples/report.scripta': b'<?scripta\necho "ok";\n',
            'playground/report.scta': b'<?scripta\necho "ok";\n',
            'examples/legacy.scr': b'<?scr\necho "ok";\n',
            'examples/watch/message.inc': b'<?scripta\n$message = "watch";\n',
            'crates/scr-cli/tests/snapshots/formatter/newlines.input.scripta': b'<?scr\r\necho "first\r\nsecond";\n',
            'crates/scr-cli/tests/snapshots/formatter/newlines.expected.scripta': b'<?scr\necho "first\r\nsecond";\n',
            'benchmarks/fixtures/newlines.scripta': b'<?scripta\r\necho "ok";\n',
            'scripts/release_fixture.py': b'print("release")\n',
            'Cargo.lock': b'version = 4\n',
            'Cargo.toml': b'[workspace.package]\nversion = "0.1.0"\n',
            'crates/scr-cli/src/release_fixture.rs': b'fn main() {}\n',
            '.github/workflows/release-fixture.yml': b'name: fixture\n',
            'docs/release-fixture.md': b'# Release fixture\n',
            'docs/assets/release-fixture.svg': b'<svg/>\n',
            'LICENSE': b'fixture license\n',
            'release-notices/newlines.txt': b'upstream\r\nlicense\n',
        }
        environment = {**os.environ, 'GIT_CONFIG_NOSYSTEM': '1', 'GIT_CONFIG_GLOBAL': os.devnull}
        with tempfile.TemporaryDirectory() as directory:
            checkout = Path(directory) / 'source'
            checkout.mkdir()
            (checkout / '.gitattributes').write_bytes((ROOT / '.gitattributes').read_bytes())
            for name, data in fixtures.items():
                path = checkout / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(data)
            def git(*arguments):
                subprocess.run(['git', '-C', str(checkout), '-c', 'core.autocrlf=true', *arguments],
                               env=environment, check=True, capture_output=True)
            git('init', '--quiet')
            git('add', '.')
            output = Path(directory) / 'export'
            git('checkout-index', '--all', '--prefix=' + output.as_posix() + '/')
            for name, expected in fixtures.items():
                self.assertEqual((output / name).read_bytes(), expected, name)

    def test_host_mismatch_stops_before_tests_and_packaging(self):
        with tempfile.TemporaryDirectory() as directory:
            validation = Validation('x86_64-pc-windows-msvc', Path(directory))
            with patch.object(validation, 'run', side_effect=['', 'host: aarch64-apple-darwin\n']) as run:
                with self.assertRaisesRegex(RuntimeError, 'host differs'):
                    validation.execute()
                self.assertEqual(run.call_count, 2)

    def test_mac_release_builds_keep_the_declared_deployment_target(self):
        with tempfile.TemporaryDirectory() as directory:
            with patch.dict(os.environ, {'MACOSX_DEPLOYMENT_TARGET': '99.0'}):
                validation = Validation('aarch64-apple-darwin', Path(directory))
            self.assertEqual(validation.environment['MACOSX_DEPLOYMENT_TARGET'], '15.0')

    def test_failed_command_is_saved_with_log_and_nonzero_status(self):
        with tempfile.TemporaryDirectory() as directory:
            validation = Validation('aarch64-apple-darwin', Path(directory))
            with self.assertRaises(RuntimeError):
                validation.run('failure', ['__missing_validation_executable__'])
            self.assertTrue((Path(directory) / 'logs/failure.log').exists())
            self.assertEqual(validation.record['steps'][-1]['exit_code'], None)
            self.assertIn('error', validation.record['steps'][-1])


if __name__ == '__main__':
    unittest.main()
