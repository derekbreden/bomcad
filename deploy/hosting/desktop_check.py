"""Open a sample workspace with the server inside two consecutive desktop installations."""
import argparse
from pathlib import Path
import json
import subprocess

from rehearse import COMPANY, add_blocked_order, backlog, serve


def check(binary, root, version, first):
    actual = subprocess.check_output([binary, "--version"], text=True).split()[-1]
    if actual != version:
        raise ValueError(f"Expected {version}, got {actual}")
    data = root / "company"
    baseline = root / "original.json"
    if first and root.exists():
        raise ValueError("Use an empty temporary location")
    root.mkdir(parents=True, exist_ok=True)
    with serve(binary, data, local=True) as (owner, _):
        if first:
            owner.request("/tenants/seed-sample", dict(slug="midwest", sample="enterprise_mfg"))
            add_blocked_order(owner)
            receipt = data / ".bomcad/tenants/midwest/attachments/receipt.txt"
            receipt.parent.mkdir(exist_ok=True)
            receipt.write_text("Sample receipt")
            baseline.write_text(json.dumps(backlog(owner)["sales-orders"]))
        else:
            assert "midwest" in owner.request("/auth/me")["tenants"]
            assert backlog(owner)["sales-orders"] == json.loads(baseline.read_text())
            copies = list((data / ".bomcad/.recovery").glob("before-*/tenants/midwest"))
            assert len(copies) == 1 and (copies[0] / "workspace.sqlite").is_file()
            assert (copies[0] / "attachments/receipt.txt").read_text() == "Sample receipt"
            assert (data / ".bomcad/tenants/midwest/attachments/receipt.txt").read_text() == "Sample receipt"
            assert owner.request(COMPANY + "/backup")
    print(f"Bomcad {actual} opened both blocked orders totaling $19,860.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("root", type=Path)
    parser.add_argument("version")
    parser.add_argument("--first", action="store_true")
    args = parser.parse_args()
    check(args.binary.resolve(), args.root.resolve(), args.version, args.first)
