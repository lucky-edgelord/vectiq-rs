#!/usr/bin/env python3
"""Pack a WebAssembly plugin with its manifest.

    python3 tools/pack_plugin.py hello.module.json target/wasm32-wasip2/release/hello.wasm
        writes hello.module.json's wasm.sha256 (and wasm.file), ready for a marketplace next to the .wasm

    python3 tools/pack_plugin.py hello.module.json hello.wasm --embed -o hello-standalone.module.json
        puts the plugin inside the file (wasm.data, base64), so it installs on its own from the dashboard

    python3 tools/pack_plugin.py hello.module.json hello.wasm --marketplace ../vectiq-marketplace/modules
        copies the plugin to <marketplace>/wasm/<id>-<release>.wasm and the manifest to <marketplace>/<id>.module.json

Nothing but the standard library is needed.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import shutil
import sys
from pathlib import Path


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("manifest", type=Path)
    ap.add_argument("wasm", type=Path)
    ap.add_argument("--embed", action="store_true", help="put the plugin inside the manifest (base64)")
    ap.add_argument("--marketplace", type=Path, help="a marketplace's modules/ folder to publish into")
    ap.add_argument("-o", "--out", type=Path, help="where to write the manifest (default: in place)")
    a = ap.parse_args()

    module = json.loads(a.manifest.read_text(encoding="utf-8"))
    data = a.wasm.read_bytes()
    if data[:4] != b"\0asm":
        print(f"{a.wasm} isn't a WebAssembly file", file=sys.stderr)
        return 1
    if len(data) > 8_000_000:
        print(f"{a.wasm} is {len(data) // 1000} KB; plugins are at most 8000 KB", file=sys.stderr)
        return 1
    w = module.setdefault("wasm", {})
    w["sha256"] = hashlib.sha256(data).hexdigest()
    w.pop("data", None)
    out = a.out or a.manifest
    if a.embed:
        w.pop("file", None)
        w["data"] = base64.b64encode(data).decode()
    elif a.marketplace:
        mid, release = module["id"], module.get("release", "1.0.0")
        rel = f"wasm/{mid}-{release}.wasm"
        (a.marketplace / "wasm").mkdir(parents=True, exist_ok=True)
        shutil.copyfile(a.wasm, a.marketplace / rel)
        w["file"] = rel
        out = a.out or a.marketplace / f"{mid}.module.json"
    else:
        w.setdefault("file", a.wasm.name)
    out.write_text(json.dumps(module, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"wrote {out} (plugin {len(data) // 1000} KB, sha256 {w['sha256'][:12]}…)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
