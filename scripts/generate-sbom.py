#!/usr/bin/env python3
"""Generate a deterministic CycloneDX JSON SBOM from Cargo.lock.

The project deliberately avoids adding a release-time Rust tool just for this
file. Workspace packages and registry packages are both represented; registry
packages receive a `pkg:cargo` purl.
"""

from __future__ import annotations

import json
import sys
import tomllib
from pathlib import Path


def package_purl(package: dict) -> str | None:
    source = package.get("source")
    if not source:
        return None
    name = package["name"]
    version = package["version"]
    return f"pkg:cargo/{name}@{version}"


def main() -> int:
    root = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(".")
    output = Path(sys.argv[2]) if len(sys.argv) > 2 else Path("sbom.json")
    lock_path = root / "Cargo.lock"
    with lock_path.open("rb") as handle:
        lock = tomllib.load(handle)

    components = []
    for package in sorted(lock.get("package", []), key=lambda item: (item["name"], item["version"])):
        component = {
            "type": "library",
            "bom-ref": f"cargo:{package['name']}@{package['version']}",
            "name": package["name"],
            "version": package["version"],
            "scope": "required",
        }
        purl = package_purl(package)
        if purl:
            component["purl"] = purl
        if checksum := package.get("checksum"):
            component["hashes"] = [{"alg": "SHA-256", "content": checksum}]
        components.append(component)

    sbom = {
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "serialNumber": "urn:uuid:00000000-0000-0000-0000-000000000000",
        "version": 1,
        "metadata": {
            "component": {
                "type": "application",
                "bom-ref": "genea",
                "name": "genea",
            },
            "tools": [
                {
                    "vendor": "genea",
                    "name": "scripts/generate-sbom.py",
                }
            ],
        },
        "components": components,
    }
    output.write_text(json.dumps(sbom, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    print(f"SBOM written to {output} ({len(components)} components)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
