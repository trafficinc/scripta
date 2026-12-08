#!/usr/bin/env python3
"""Enable the private prototype in a copied ordinary-layout library only."""
import argparse
import json
from pathlib import Path
import re

from prepare import ROOT, HERE, digest


def ending(data):
    return b"\r\n" if b"\r\n" in data else b"\n"


def append(data, text):
    nl = ending(data)
    return data + nl + text.encode().replace(b"\n", nl)


def environment_hook(data):
    nl = ending(data)
    old = b"#[cfg(test)]" + nl + b"mod handoff_probe;"
    if data.count(old) != 1:
        raise ValueError("expected exactly one private ownership probe declaration")
    # This allowance is confined to the copied experimental module: legacy host
    # controllers are intentionally unused by the ordinary-layout benchmark.
    new = nl.join([b'#[cfg(any(test, feature = "fiber-probe"))]',
                   b'#[cfg_attr(not(test), allow(dead_code))]', b'pub(crate) mod handoff_probe;'])
    return data.replace(old, new)


def probe_copy(data, name):
    nl = ending(data)
    if name == "deferred.rs":
        for module in ("lifecycle", "parent", "select"):
            old = nl.join([b"#[cfg(test)]", f'#[path = "{module}.rs"]'.encode()])
            if data.count(old) != 1:
                raise ValueError("expected guarded prototype module")
            data = data.replace(old, b'#[cfg(any(test, feature = "fiber-probe"))]' + nl + old.split(nl, 1)[1])
        data = append(data, '#[cfg(feature = "fiber-probe")]\n#[path = "native_benchmark.rs"]\npub(super) mod native_benchmark;\n')
        data = append(data, '#[cfg(feature = "fiber-probe")]\n#[path = "native_paired.rs"]\npub(super) mod native_paired;\n')
        data = append(data, '#[cfg(feature = "fiber-probe")]\n#[path = "native_cache.rs"]\npub(super) mod native_cache;\n')
        data = append(data, '#[cfg(feature = "fiber-probe")]\n#[path = "native_http.rs"]\npub(super) mod native_http;\n')
    if name in ("lifecycle.rs", "parent.rs", "active.rs", "loan.rs", "select.rs", "persistent.rs"):
        data = re.sub(rb'(?m)^#\[path = "(?:[a-z_]+_tests|handle_profile)\.rs"\]\r?\nmod (?:tests|handle_profile);',
                      lambda m: b"#[cfg(test)]" + nl + m[0], data)
    if name == "persistent.rs":
        data = append(data, '#[cfg(feature = "fiber-probe")]\n#[path = "native_lifecycle.rs"]\npub(in super::super) mod native_lifecycle;\n')
    return data


def legacy_copy(data):
    nl = ending(data)
    # This legacy LIFO constructor uses test-only Bindings inspection; the
    # independent prepared/session path does not call it. Keep its assertions
    # and tests intact when cfg(test) is enabled.
    constructor = b"    fn new(parked: &"
    if data.count(constructor) != 1:
        raise ValueError("expected legacy test constructor")
    data = data.replace(constructor, b"    #[cfg(test)]" + nl + constructor)
    registration = b"fn register_handoff(runtime: &mut Runtime, enabled: bool) {"
    if data.count(registration) != 1:
        raise ValueError("expected legacy test registration")
    data = data.replace(registration, b"#[cfg(test)]" + nl + registration)
    for declaration in (b"use crate::{NativeFunction, NativeSignature, NativeType, RuntimeOptions};", b"use std::{"):
        pattern = rb"(?m)^" + re.escape(declaration)
        if len(re.findall(pattern, data)) != 1:
            raise ValueError("expected legacy test imports")
        data = re.sub(pattern, lambda m: b"#[cfg(test)]" + nl + m[0], data)
    return append(data, '#[cfg(not(test))]\nuse std::cell::Cell;\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    output = args.output.resolve()
    if output.parent != ROOT / "target":
        parser.error("use a new directory directly under target")
    output.mkdir(parents=True, exist_ok=False)
    receipt = {"schema": 1, "kind": "ordinary_layout_fiber_library", "runtime": {}, "probe": {}}
    probe = output / "probe"
    probe.mkdir()
    for source in sorted(HERE.iterdir()):
        if source.suffix not in (".rs", ".json"):
            continue
        data = source.read_bytes()
        copied = probe_copy(data, source.name) if source.suffix == ".rs" else data
        (probe / source.name).write_bytes(copied)
        receipt["probe"][source.name] = {"source_sha256": digest(data), "copy_sha256": digest(copied)}
    for source in sorted((ROOT / "crates/scr-runtime/src").rglob("*.rs")):
        relative = source.relative_to(ROOT / "crates/scr-runtime")
        data = source.read_bytes()
        copied = data
        if relative.as_posix() == "src/environment.rs":
            copied = environment_hook(data)
        elif relative.as_posix() == "src/environment/handoff_probe.rs":
            copied = append(legacy_copy(data), f'#[cfg(any(test, feature = "fiber-probe"))]\n#[path = {json.dumps(str(probe / "deferred.rs"))}]\nmod deferred_probe;\n'
                            '#[cfg(feature = "fiber-probe")]\npub(crate) fn run_native_probe(mode: &str, case: &str) -> String {\n'
                            '    deferred_probe::native_benchmark::run(mode, case)\n}\n')
        elif relative.as_posix() == "src/lib.rs":
            copied = append(data, '#[cfg(feature = "fiber-probe")]\npub fn run_native_fiber_probe(mode: &str, case: &str) -> String {\n'
                            '    environment::handoff_probe::run_native_probe(mode, case)\n}\n')
        target = output / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(copied)
        receipt["runtime"][str(relative)] = {"source_sha256": digest(data), "copy_sha256": digest(copied)}
    manifest = (HERE / "native.Cargo.toml.in").read_text().replace("@ROOT@", ROOT.as_posix())
    (output / "Cargo.toml").write_text(manifest)
    (output / "worker.rs").write_text((HERE / "native_worker.rs").read_text())
    (output / "prepared.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(output / "Cargo.toml")


if __name__ == "__main__":
    main()
