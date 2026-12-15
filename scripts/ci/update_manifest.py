"""Describe the signed downloads for a specific Bomcad desktop release."""

import argparse
import base64
import json
import re
from pathlib import Path


def manifest(tag, assets):
    if not re.fullmatch(r"v\d+\.\d+\.\d+", tag):
        raise ValueError("Expected a release tag")
    version = tag[1:]
    platforms = {}
    for target, name in [
        ("darwin-aarch64", "Bomcad.app.tar.gz"),
        ("windows-x86_64-nsis", "Bomcad-windows-setup.exe"),
        ("windows-x86_64-msi", "Bomcad-windows.msi"),
    ]:
        if not (assets / name).stat().st_size:
            raise ValueError(f"Empty update package: {name}")
        signature = (assets / (name + ".sig")).read_text().strip()
        comment = base64.b64decode(signature, validate=True).decode().splitlines()[2]
        if not comment.startswith("trusted comment:") or f"version:{version}" not in comment.split("\t"):
            raise ValueError(f"{name} was not signed for {tag}")
        platforms[target] = {
            "url": f"https://github.com/derekbreden/bomcad/releases/download/{tag}/{name}",
            "signature": signature,
        }
    platforms["windows-x86_64"] = platforms["windows-x86_64-nsis"]
    return {"version": version, "platforms": platforms}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument("assets", type=Path)
    args = parser.parse_args()
    data = manifest(args.tag, args.assets)
    (args.assets / "latest.json").write_text(json.dumps(data, indent=2) + "\n")
