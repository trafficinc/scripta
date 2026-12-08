import importlib.util
from pathlib import Path
import sys
import unittest

HERE = Path(__file__).with_name("world")
sys.path.insert(0, str(HERE))
SPEC = importlib.util.spec_from_file_location("native_prepare", HERE / "prepare_native.py")
driver = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(driver)
sys.path.pop(0)


class OrdinaryLayoutPreparation(unittest.TestCase):
    def test_only_probe_module_is_enabled_without_test_layout(self):
        for nl in (b"\n", b"\r\n"):
            source = nl.join([b"// unchanged", b"#[cfg(test)]", b"mod handoff_probe;",
                              b"#[cfg(test)]", b"mod other_tests;", b""])
            result = driver.environment_hook(source)
            self.assertIn(b'#[cfg(any(test, feature = "fiber-probe"))]', result)
            self.assertTrue(result.endswith(nl.join([b"#[cfg(test)]", b"mod other_tests;", b""])))
            self.assertTrue(result.startswith(b"// unchanged"+nl))
            self.assertEqual(result.count(b"\r\n"), result.count(b"\n") if nl == b"\r\n" else 0)

    def test_ambiguous_module_hook_is_rejected(self):
        with self.assertRaises(ValueError):
            driver.environment_hook(b"#[cfg(test)]\nmod handoff_probe;\n"*2)

    def test_append_preserves_original_bytes_and_endings(self):
        for original in (b"// root\nfn original() {}\n", b"// root\r\nfn original() {}\r\n"):
            result = driver.append(original, '#[cfg(feature = "fiber-probe")]\nfn entry() {}\n')
            self.assertTrue(result.startswith(original))
            if b"\r\n" in original:
                self.assertNotIn(b"\n", result.replace(b"\r\n", b""))

    def test_core_modules_are_enabled_but_test_benchmark_stays_guarded(self):
        for nl in (b"\n", b"\r\n"):
            source = nl.join(b'#[cfg(test)]\n#[path = "'+name+b'.rs"]\nmod '+name+b';'
                              for name in (b"benchmark", b"lifecycle", b"parent", b"select"))
            # Convert the literal LF fixture before passing it to the transformer.
            source = source.replace(b"\r\n", b"\n").replace(b"\n", nl)
            result = driver.probe_copy(source, "deferred.rs")
            self.assertIn(b'#[cfg(test)]'+nl+b'#[path = "benchmark.rs"]', result)
            self.assertEqual(result.count(b'cfg(any(test, feature = "fiber-probe"))'), 3)

    def test_lifecycle_assertions_stay_in_test_builds(self):
        data = b'#[path = "persistent_tests.rs"]\nmod tests;\n#[path = "handle_profile.rs"]\nmod handle_profile;\n'
        result = driver.probe_copy(data, "persistent.rs")
        self.assertEqual(result.count(b"#[cfg(test)]"), 2)
        self.assertIn(data.splitlines()[0], result)

    def test_legacy_inspection_constructor_keeps_its_assertions(self):
        data = (b'use crate::{NativeFunction, NativeSignature, NativeType, RuntimeOptions};\n'
                b'use std::{cell::Cell};\nimpl Handoff {\n    fn new(parked: &Runtime) { assert!(parked.variables.is_empty()); }\n}\n'
                b'fn register_handoff(runtime: &mut Runtime, enabled: bool) { }\n'
                b'fn other() { use std::{hint::black_box}; }\n')
        for nl in (b"\n", b"\r\n"):
            result = driver.legacy_copy(data.replace(b"\n", nl))
            self.assertIn(b"assert!(parked.variables.is_empty());", result)
            self.assertIn(b"    #[cfg(test)]"+nl+b"    fn new", result)
            self.assertIn(b"fn other() { use std::{hint::black_box}; }", result)

    def test_lifecycle_profiler_is_confined_to_feature_copy_with_both_endings(self):
        for nl in (b"\n", b"\r\n"):
            source = b"// original" + nl
            result = driver.probe_copy(source, "persistent.rs")
            self.assertTrue(result.startswith(source))
            self.assertIn(b'#[cfg(feature = "fiber-probe")]' + nl, result)
            self.assertIn(b'#[path = "native_lifecycle.rs"]' + nl, result)
            if nl == b"\r\n":
                self.assertNotIn(b"\n", result.replace(b"\r\n", b""))
