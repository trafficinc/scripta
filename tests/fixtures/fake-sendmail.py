#!/usr/bin/env python3
"""Controlled test-only transport. Records locally; never contacts a mail service."""
import json
import os
from pathlib import Path
import sys
import time

root = Path.cwd()
(root / "mail-pid").write_text(str(os.getpid()), encoding="ascii")
(root / "mail-arguments.json").write_text(json.dumps(sys.argv[1:]), encoding="utf-8")
mode = (root / "mail-mode").read_text(encoding="ascii") if (root / "mail-mode").exists() else "ok"
if mode == "wait":
    time.sleep(10)
if mode == "output":
    sys.stderr.buffer.write(b"PRIVATE_TRANSPORT_RESPONSE" * 8192)
    sys.stderr.flush()
(root / "message.eml").write_bytes(sys.stdin.buffer.read())
if mode == "reject":
    print("PRIVATE_TRANSPORT_RESPONSE", file=sys.stderr)
    sys.exit(75)
