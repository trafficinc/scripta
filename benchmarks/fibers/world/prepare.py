#!/usr/bin/env python3
"""Copy the real runtime into an isolated test package with one private test hook."""
import argparse
import hashlib
import json
from pathlib import Path
import shutil

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OUTPUT = ROOT / "target/fiber-world"


def append_hook(source, path):
    # Preserve every original byte, including LF/CRLF, and choose the same ending
    # for the injected lines. JSON quoting also escapes quotes/backslashes for Rust.
    newline = b"\r\n" if b"\r\n" in source else b"\n"
    hook = f'#[cfg(test)]\n#[path = {json.dumps(str(path), ensure_ascii=False)}]\nmod deferred_probe;\n'
    return source + newline + hook.encode().replace(b"\n", newline)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=OUTPUT, help="new directory directly under target")
    parser.add_argument("--probe-dir", type=Path, default=HERE, help="experimental sources or a preserved snapshot")
    parser.add_argument("--runtime-source", type=Path, default=ROOT / "crates/scr-runtime/src")
    args = parser.parse_args()
    output, probe, runtime_source = args.output.resolve(), args.probe_dir.resolve(), args.runtime_source.resolve()
    if output.parent != ROOT / "target" or not (probe / "deferred.rs").is_file() or not (runtime_source / "lib.rs").is_file():
        parser.error("use a new directory directly under target and existing probe/runtime sources")
    # Never overwrite an unrecognized directory or a previous measurement's sources.
    output.mkdir(parents=True, exist_ok=False)
    receipt = {"schema": 1, "source": str(runtime_source), "probe_dir": str(probe), "files": {}}
    for source in sorted(runtime_source.rglob("*.rs")):
        relative = Path("src") / source.relative_to(runtime_source)
        data = source.read_bytes()
        copied = data
        if relative.as_posix() == "src/environment/handoff_probe.rs":
            copied = append_hook(data, probe / "deferred.rs")
        target = output / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(copied)
        receipt["files"][str(relative)] = {"source_sha256": digest(data), "copy_sha256": digest(copied)}
    manifest = (probe / "Cargo.toml.in").read_text().replace("@ROOT@", ROOT.as_posix())
    (output / "Cargo.toml").write_text(manifest)
    if (probe / "Cargo.lock").is_file():
        shutil.copyfile(probe / "Cargo.lock", output / "Cargo.lock")
    (output / "prepared.json").write_text(json.dumps(receipt, indent=2) + "\n")
    print(output / "Cargo.toml")


if __name__ == "__main__":
    main()
