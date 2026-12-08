import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location("world_prepare", Path(__file__).with_name("world") / "prepare.py")
prepare = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(prepare)


class WorldSourceCopy(unittest.TestCase):
    def test_original_bytes_and_line_endings_are_preserved(self):
        for original, newline in [(b"// runtime\nfn x() {}\n", b"\n"),
                                  (b"// runtime\r\nfn x() {}\r\n", b"\r\n")]:
            result = prepare.append_hook(original, Path('/tmp/a "quoted"/probe.rs'))
            self.assertTrue(result.startswith(original))
            extra = result[len(original):]
            self.assertIn(b'#[cfg(test)]', extra)
            self.assertIn(b'\\"quoted\\"', extra)
            if newline == b"\r\n":
                self.assertNotIn(b"\n", extra.replace(b"\r\n", b""))
            else:
                self.assertNotIn(b"\r", extra)
